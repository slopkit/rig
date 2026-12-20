//! Inbound ACP over the official SDK transport (`agent-client-protocol-http`).
//!
//! Mounted at `/v1/acp` with our auth middleware. A runtime session id is the
//! ACP `sessionId`: `session/new` creates a runtime session, `session/load`
//! attaches and replays the transcript, `session/prompt` streams updates, and
//! `session/cancel` cancels.
//!
//! The WebSocket handshake also accepts a short-lived, session-scoped token (in
//! addition to the global bearer token / cookie). A token authenticates exactly
//! one session: the connection may `session/load` that session and prompt it,
//! but it may not create a session or reach another one. The token travels in
//! the `Sec-WebSocket-Protocol` handshake (preferred), the URL query (fallback),
//! or the first ACP message (`initialize._meta.sessionToken`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::{
    AgentCapabilities, AgentNotification, CancelNotification, CloseSessionRequest,
    CloseSessionResponse, ExtNotification, InitializeRequest, InitializeResponse,
    ListSessionsRequest, ListSessionsResponse, LoadSessionRequest, LoadSessionResponse, Meta,
    NewSessionRequest, NewSessionResponse, PromptRequest, PromptResponse, SessionCapabilities,
    SessionCloseCapabilities, SessionId, SessionInfo, SessionListCapabilities, SessionNotification,
    SessionUpdate, StopReason,
};
use agent_client_protocol::{
    on_receive_request, Agent, Client, ConnectTo, ConnectionTo, RequestCancellation, Responder,
};
use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};
use rig_runtime_core::acp::{update_turn_id, AcpUpdate};
use rig_runtime_core::harness_runner::HarnessRunResult;
use rig_runtime_core::schemas::WorkdirSpec;
use rig_runtime_core::session::{SessionRecord, SessionSpec, SessionStatus};
use rig_runtime_core::session_context::{read_session_context, redact_secrets};
use rig_runtime_core::session_git;
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::tokens::{scope, TokenStore};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};
use tower::ServiceExt;

use crate::AppState;

/// WebSocket subprotocol carrying a session token: `rig.acp.token.<token>`.
const WS_TOKEN_PROTOCOL_PREFIX: &str = "rig.acp.token.";
/// WebSocket subprotocol that tells the server the token arrives in the first
/// ACP message (`initialize._meta.sessionToken`) instead of the handshake.
const WS_FIRST_MESSAGE_PROTOCOL: &str = "rig.acp.first-message";
/// Key inside ACP `_meta` carrying a session token on the first message.
const META_SESSION_TOKEN: &str = "sessionToken";

/// What a connection is allowed to reach.
#[derive(Debug, Clone)]
pub enum AcpScope {
    /// Global bearer/cookie auth: every session.
    Global,
    /// Auth arrives in the first ACP message; restrict until then.
    FirstMessage,
    /// Session token auth: exactly this session.
    Session(String),
}

impl AcpScope {
    fn is_first_message(&self) -> bool {
        matches!(self, AcpScope::FirstMessage)
    }
}

type SharedScope = Arc<Mutex<AcpScope>>;

/// Build the `/v1/acp` router (no auth layer; the caller wraps it with
/// [`acp_auth`]). Connections that authenticate with the global token use this
/// router's factory and see every session.
pub fn acp_router(
    registry: Arc<SessionRegistry>,
    data_dir: PathBuf,
    tokens: Arc<TokenStore>,
) -> Router {
    build_router(registry, data_dir, tokens, AcpScope::Global)
}

fn build_router(
    registry: Arc<SessionRegistry>,
    data_dir: PathBuf,
    tokens: Arc<TokenStore>,
    scope: AcpScope,
) -> Router {
    let scope = Arc::new(Mutex::new(scope));
    let server = AcpHttpServer::new(move || {
        build_agent(
            registry.clone(),
            data_dir.clone(),
            tokens.clone(),
            scope.clone(),
        )
    })
    .with_options(ServerOptions {
        path: "/v1/acp".to_string(),
        health_endpoint: false,
        // The transcript page opens a same-origin WebSocket from the
        // browser, which always sends an `Origin` header. The default
        // `Disabled` CORS rejects any origin, so accept any origin (the
        // endpoint is still cookie/bearer/token-authenticated).
        cors: CorsOptions::allow_any_origin(),
    });
    server.into_router()
}

/// Auth for `/v1/acp`. The global bearer token and the `rig-runtime-token`
/// cookie keep the exact behavior they had; on top of them, a WebSocket
/// handshake may present a session token. When a session token wins, we serve
/// the handshake from a router whose agent is bound to that one session, so the
/// token cannot reach anything else. The HTTP (POST) path stays global-only,
/// and non-upgrade requests (including `OPTIONS`) still require the global
/// credential exactly as `require_bearer` did.
pub async fn acp_auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    // The WebSocket subprotocol also carries the session token. A browser fails
    // the handshake unless the server echoes the protocol it selected, so keep
    // the offered one and set it on the `101` response (see
    // `select_subprotocol`).
    let protocol = negotiated_subprotocol(request.headers());
    if crate::auth::authorized_admin(&state, request.headers()) {
        return select_subprotocol(next.run(request).await, protocol.as_deref());
    }
    let Some(scope) = ws_scope(
        &state.tokens,
        request.headers(),
        request.uri().query().unwrap_or(""),
    ) else {
        return crate::reject::unauthorized();
    };
    let router = build_router(
        state.registry.clone(),
        state.data_dir.clone(),
        state.tokens.clone(),
        scope,
    );
    match router.oneshot(request).await {
        Ok(response) => select_subprotocol(response, protocol.as_deref()),
        Err(err) => {
            tracing::error!("acp scoped router failed: {err}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error\n").into_response()
        }
    }
}

/// The subprotocol we authenticated with, if the client offered one of the two
/// this endpoint defines. The ACP HTTP server never negotiates a subprotocol, so
/// the `101` it returns would otherwise omit `Sec-WebSocket-Protocol` and a
/// browser would abort the handshake with close code 1006.
fn negotiated_subprotocol(headers: &HeaderMap) -> Option<String> {
    let protocols = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())?;
    for protocol in protocols.split(',') {
        let protocol = protocol.trim();
        if protocol.starts_with(WS_TOKEN_PROTOCOL_PREFIX) || protocol == WS_FIRST_MESSAGE_PROTOCOL {
            return Some(protocol.to_string());
        }
    }
    None
}

/// Echo the selected subprotocol on an accepted upgrade. A non-upgrade response
/// is returned untouched.
fn select_subprotocol(mut response: Response, protocol: Option<&str>) -> Response {
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return response;
    }
    if let Some(protocol) = protocol {
        if let Ok(value) = HeaderValue::from_str(protocol) {
            response
                .headers_mut()
                .insert(header::SEC_WEBSOCKET_PROTOCOL, value);
        }
    }
    response
}

/// A session token (subprotocol or query) or the first-message marker, or
/// `None` when no session credential is offered. Any offered-but-invalid token
/// is rejected the same as no credential at all.
fn ws_scope(tokens: &TokenStore, headers: &HeaderMap, query: &str) -> Option<AcpScope> {
    if !wants_upgrade(headers) {
        return None;
    }
    if let Some(protocols) = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
    {
        for protocol in protocols.split(',') {
            let protocol = protocol.trim();
            if let Some(token) = protocol.strip_prefix(WS_TOKEN_PROTOCOL_PREFIX) {
                return session_scope(tokens, token);
            }
            if protocol == WS_FIRST_MESSAGE_PROTOCOL {
                return Some(AcpScope::FirstMessage);
            }
        }
    }
    // The `?access_token=`/`?token=` scan is `query_credential`'s job; this
    // surface only decides what an offered token has to carry.
    crate::auth::query_credential(query).and_then(|token| session_scope(tokens, token))
}

fn session_scope(tokens: &TokenStore, token: &str) -> Option<AcpScope> {
    let token = tokens.validate(token)?;
    if token.allows(scope::ACP) {
        Some(AcpScope::Session(token.session_id?))
    } else {
        None
    }
}

fn wants_upgrade(headers: &HeaderMap) -> bool {
    let has_upgrade = headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let has_connection = headers
        .get(header::CONNECTION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("upgrade"));
    has_upgrade && has_connection
}

/// Session the connection is allowed to touch, or an error if `FirstMessage`
/// scope has not been authorized yet.
fn allowed_session(shared: &SharedScope) -> Result<Option<String>, agent_client_protocol::Error> {
    match &*shared.lock().expect("acp scope") {
        AcpScope::Global => Ok(None),
        AcpScope::Session(session) => Ok(Some(session.clone())),
        AcpScope::FirstMessage => Err(invalid_params(
            "authorize with a session token in initialize._meta before any session call",
        )),
    }
}

/// An `invalid params` error whose message names the problem.
///
/// JSON-RPC fixes the message for `-32602` as "Invalid params" and puts the
/// detail in `data`; an editor that renders only `message` (T3 Code does) would
/// otherwise show "Provider error: Invalid params" and nothing else. The detail
/// goes in both fields.
fn invalid_params(detail: impl Into<String>) -> agent_client_protocol::Error {
    let detail = detail.into();
    agent_client_protocol::Error::new(-32602, detail.clone()).data(detail)
}

/// An `internal error` that names the problem, for the same reason as
/// [`invalid_params`]. A turn that fails reports why in `data`, and an editor
/// that renders only `message` would otherwise show "Internal error".
fn internal_error(detail: impl Into<String>) -> agent_client_protocol::Error {
    let detail = detail.into();
    agent_client_protocol::Error::new(-32603, detail.clone()).data(detail)
}

/// The `_meta.rig` a client reads for a session's files.
///
/// The editor proxy starts its file sync from these paths, so it never has to
/// read the session over HTTP — which a token scoped to one session cannot do.
/// The values are host paths on the runtime; the guest path is where the
/// client finds them inside the sandbox.
fn rig_fs_meta(session: &SessionRecord) -> Option<Meta> {
    let fs = session.fs.as_ref()?;
    let mut rig = serde_json::Map::new();
    rig.insert("homeDir".to_string(), json!(fs.home_dir));
    rig.insert("workdirHostPath".to_string(), json!(fs.workdir_host_path));
    rig.insert("guestWorkdir".to_string(), json!(fs.guest_workdir()));
    let mut meta = Meta::new();
    meta.insert("rig".to_string(), Value::Object(rig));
    Some(meta)
}

/// The session an ACP request names, by id or by name.
///
/// ACP calls it a session id, but a name is a first-class address here:
/// `rig acp --session review-mr-42` pins a name, and the editor keeps speaking
/// that same string for every later request. Resolving it to the record lets a
/// name drive a prompt, a load, and a cancel exactly like an id.
fn resolve_session(
    registry: &SessionRegistry,
    requested: &SessionId,
) -> Result<Option<SessionRecord>, agent_client_protocol::Error> {
    registry
        .resolve(&requested.to_string())
        .map_err(|err| internal_error(err.message))
}

/// A scoped connection may only touch its own session. The record is the
/// authority, because the client may have asked by name.
///
/// A name or id that does not resolve to the allowed session is the same scope
/// error whether or not that session exists, so a token cannot probe names.
fn check_scope(
    allowed: Option<&str>,
    requested: &SessionId,
    resolved: Option<&SessionRecord>,
) -> Result<(), agent_client_protocol::Error> {
    let Some(allowed) = allowed else {
        return Ok(());
    };
    let own =
        resolved.is_some_and(|record| record.id == allowed) || requested.to_string() == allowed;
    if own {
        Ok(())
    } else {
        Err(invalid_params(format!(
            "session token is scoped to {allowed}, not {requested}"
        )))
    }
}

/// The session a request names, once the connection is allowed to name it.
fn authorized_session(
    shared: &SharedScope,
    registry: &SessionRegistry,
    requested: &SessionId,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    let allowed = allowed_session(shared)?;
    let resolved = resolve_session(registry, requested)?;
    check_scope(allowed.as_deref(), requested, resolved.as_ref())?;
    resolved.ok_or_else(|| invalid_params(format!("unknown session {requested}")))
}

fn build_agent(
    registry: Arc<SessionRegistry>,
    data_dir: PathBuf,
    tokens: Arc<TokenStore>,
    scope: SharedScope,
) -> impl ConnectTo<agent_client_protocol::Client> {
    let new_registry = registry.clone();
    let new_data_dir = data_dir.clone();
    let list_registry = registry.clone();
    let new_scope = scope.clone();
    let initialize_scope = scope.clone();
    let initialize_tokens = tokens.clone();
    let load_registry = registry.clone();
    let load_scope = scope.clone();
    let prompt_registry = registry.clone();
    let prompt_scope = scope.clone();
    // Sessions this connection follows live after `session/load`. The relay is
    // the only sender for those sessions on this connection, so a prompt the
    // same client sends does not duplicate every update.
    let live_sessions: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let load_live = live_sessions.clone();
    let prompt_live = live_sessions.clone();
    let cancel_scope = scope.clone();
    let cancel_registry = registry.clone();
    let close_registry = registry.clone();
    let close_scope = scope.clone();
    let cancels = TurnRegistry::default();
    let prompt_cancels = cancels.clone();
    let cancel_cancels = cancels.clone();
    let cancel_bridge = registry.bridge().clone();

    Agent
        .builder()
        .name("rig-runtime")
        .on_receive_request(
            async move |req: InitializeRequest, responder, _cx| {
                let first_message = initialize_scope
                    .lock()
                    .expect("acp scope")
                    .is_first_message();
                if first_message {
                    let token = req
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get(META_SESSION_TOKEN))
                        .and_then(|value| value.as_str());
                    let Some(token) = token else {
                        return Err(invalid_params("initialize must carry _meta.sessionToken"));
                    };
                    match initialize_tokens.validate(token) {
                        Some(session) if session.allows(scope::ACP) => match session.session_id {
                            Some(session_id) => {
                                *initialize_scope.lock().expect("acp scope") =
                                    AcpScope::Session(session_id);
                            }
                            None => {
                                return Err(invalid_params(
                                    "ticket must be redeeming into a session token",
                                ));
                            }
                        },
                        Some(_) => {
                            return Err(invalid_params("session token is missing the acp scope"));
                        }
                        None => {
                            return Err(invalid_params("invalid or expired session token"));
                        }
                    }
                }
                let mut capabilities = AgentCapabilities::new().load_session(true);
                capabilities.session_capabilities = SessionCapabilities::new()
                    .list(SessionListCapabilities::new())
                    // Closing stops the session's processes and keeps it
                    // loadable, which is what an editor's thread teardown wants.
                    .close(SessionCloseCapabilities::new());
                responder.respond(
                    InitializeResponse::new(req.protocol_version).agent_capabilities(capabilities),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: NewSessionRequest, responder, cx| {
                // A session token is bound to an existing session; it may not
                // create new sessions.
                match allowed_session(&new_scope) {
                    Ok(None) => {}
                    Ok(Some(_)) => {
                        return Err(invalid_params("session token cannot create sessions"));
                    }
                    Err(err) => return Err(err),
                }
                let registry = new_registry.clone();
                let rig = rig_meta(&req.meta)?;
                let mut spec = new_session_spec(&req, &rig, &new_data_dir)?;
                // An editor's `session/new` must not wait for an image pull or
                // a build. The record exists as `creating` right away; the first
                // prompt waits for it to settle, and the paths arrive as a
                // `_rig/session_fs` notification once they exist.
                let record = registry
                    .begin_create(&mut spec)
                    .map_err(|err| internal_error(err.message))?;
                let id = record.id.clone();
                let registry_for_create = registry.clone();
                tokio::spawn(async move {
                    registry_for_create.run_create(spec).await;
                });
                responder.respond(NewSessionResponse::new(SessionId::from(id.clone())))?;
                let watcher = cx.clone();
                cx.spawn(async move {
                    watch_session_fs(registry, watcher, id).await;
                    Ok::<(), agent_client_protocol::Error>(())
                })?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: CloseSessionRequest, responder, _cx| {
                let registry = close_registry.clone();
                let requested = req.session_id.clone();
                let session = authorized_session(&close_scope, &registry, &requested)?;
                // Closing stops the processes and keeps the session loadable:
                // the editor's thread is gone, its work is not.
                registry
                    .stop(&session.id)
                    .await
                    .map_err(|err| internal_error(err.message))?;
                responder.respond(CloseSessionResponse::new())?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: LoadSessionRequest, responder, cx| {
                let registry = load_registry.clone();
                let requested = req.session_id.clone();
                let mut session = authorized_session(&load_scope, &registry, &requested)?;
                let id = session.id.clone();
                if session.status == SessionStatus::Recycled {
                    return Err(invalid_params(format!(
                        "session {id} was recycled and cannot be resumed"
                    )));
                }
                // An editor reopens a thread long after the session settled.
                // Attaching to a dead session would answer prompts into
                // nothing, so bring it back first.
                if !session.status.is_live() {
                    match registry.resume(&id).await {
                        Ok(resumed) => session = resumed,
                        Err(err) => {
                            return Err(internal_error(format!(
                                "cannot resume session {id}: {}",
                                err.message
                            )));
                        }
                    }
                }
                // Subscribe before taking the snapshot, under one bridge lock:
                // everything that already happened is replayed, everything after
                // it is live, and nothing is sent twice or lost in between.
                let bridge = registry.bridge().clone();
                let (updates, history) = bridge.subscribe_with_snapshot(&id);
                for notification in transcript_notifications(&requested, &history) {
                    let _ = cx.send_notification(notification);
                }
                // Push the session data tabs (Context/Files/Git/Diff) their
                // initial state when the transcript attaches.
                send_rig_notifications(&cx, &session);
                responder.respond(LoadSessionResponse::new().meta(rig_fs_meta(&session)))?;

                // A browser refresh drops the connection mid-turn. Without a
                // relay the new connection only sees the replay snapshot and
                // never the chunks the running turn keeps producing, because
                // those go to the connection that sent the prompt. Follow the
                // session until this connection closes so a reloaded page
                // streams again.
                let first_attach = {
                    let mut live = load_live.lock().expect("acp live sessions");
                    live.insert(id)
                };
                if first_attach {
                    let relay = cx.clone();
                    // The transcript keeps the client's own session id, which
                    // may be the name it pinned.
                    let session_id = requested;
                    cx.spawn(
                        async move { relay_session_updates(relay, session_id, updates).await },
                    )?;
                }
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: ListSessionsRequest, responder, _cx| {
                let rig = rig_meta(&req.meta)?;
                let cwd = req
                    .cwd
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned());
                let sessions = list_registry
                    .list()
                    .map_err(|err| internal_error(err.message))?;
                responder.respond(ListSessionsResponse::new(list_infos(
                    sessions,
                    cwd.as_deref(),
                    rig.agent.as_deref(),
                )))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: PromptRequest, responder, cx| {
                let registry = prompt_registry.clone();
                let requested = req.session_id.clone();
                let session = authorized_session(&prompt_scope, &registry, &requested)?;
                let prompt = prompt_text(&req);
                let turn_id = uuid::Uuid::new_v4().to_string();
                let cancellation = responder.cancellation();
                let cancels = prompt_cancels.clone();
                let live = prompt_live.clone();
                let cx_task = cx.clone();
                // Run the turn off the dispatch loop so a second prompt is read
                // immediately and queues behind this one (the per-session FIFO
                // in `harness_runner`), instead of blocking the reader.
                cx.spawn(async move {
                    run_prompt_turn(
                        registry,
                        cancels,
                        cx_task,
                        session,
                        requested,
                        prompt,
                        turn_id,
                        responder,
                        cancellation,
                        live,
                    )
                    .await
                })?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_notification(
            async move |notif: CancelNotification, _cx| {
                // A scoped connection may only cancel its own session; a
                // cross-session cancel is dropped rather than surfaced. The
                // client may name the session instead of using its id.
                let Ok(session) =
                    authorized_session(&cancel_scope, &cancel_registry, &notif.session_id)
                else {
                    return Ok::<(), agent_client_protocol::Error>(());
                };
                if let Some(turn_id) = cancel_bridge.active_turn(&session.id) {
                    cancel_cancels.cancel(&turn_id);
                }
                // A prompt queued behind the running turn belongs to the same
                // request to stop, so it settles as cancelled instead of
                // running after the editor moved on.
                cancel_cancels.cancel_session(&session.id);
                Ok::<(), agent_client_protocol::Error>(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
}

/// How often the fs watcher checks whether a create settled, and for how long.
const FS_WATCH_INTERVAL_MS: u64 = 5_000;
const FS_WATCH_TICKS: u32 = 720;

/// Tell the client where a session's files are once its create settled.
///
/// `session/new` answers before the create runs, so the paths cannot ride the
/// answer. An editor proxy needs them for file sync; a create that failed has
/// none, and its first prompt reports the reason.
async fn watch_session_fs(registry: Arc<SessionRegistry>, cx: ConnectionTo<Client>, id: String) {
    for _ in 0..FS_WATCH_TICKS {
        let record = registry.when_settled(&id, FS_WATCH_INTERVAL_MS).await;
        if record.status == SessionStatus::Creating {
            continue;
        }
        if let Some(meta) = rig_fs_meta(&record) {
            if let Some(rig) = meta.get("rig") {
                let mut params = rig.clone();
                params["sessionId"] = json!(id);
                send_ext(&cx, "_rig/session_fs", params);
            }
        }
        return;
    }
}

/// Build the session a `session/new` asks for.
///
/// The agent is required: an editor that gets a silently chosen agent shows the
/// wrong name for a whole thread. `cwd` is the guest workdir, because that is
/// where the client has the project; the host side is the same path on a runtime
/// that shares the machine, or whatever `_meta.rig.workdir` names.
fn new_session_spec(
    req: &NewSessionRequest,
    rig: &RigMeta,
    data_dir: &std::path::Path,
) -> Result<SessionSpec, agent_client_protocol::Error> {
    let Some(agent) = rig.agent.clone() else {
        return Err(invalid_params(format!(
            "session/new needs _meta.rig.agent; {}",
            available_agents(data_dir)
        )));
    };
    if let Some(reason) = rig_runtime_core::bwrap::guest_workdir_error(&req.cwd.to_string_lossy()) {
        return Err(invalid_params(reason));
    }
    // Name mistakes are the client's, so they fail `session/new` instead of
    // surfacing as a create failure on the first turn.
    if let Some(WorkdirSpec::Persistent { name }) = rig.workdir.as_ref() {
        rig_runtime_core::session_fs::validate_workdir_name(name)
            .map_err(|err| invalid_params(err.message))?;
    }
    let cwd = req.cwd.to_string_lossy().into_owned();
    let workdir = match rig.workdir.clone() {
        Some(workdir) => Some(workdir),
        None => {
            if !std::path::Path::new(&cwd).is_dir() {
                return Err(invalid_params(format!(
                    "cwd {cwd} does not exist on the runtime host; pass _meta.rig.workdir \
                     to clone it or use a persistent workdir"
                )));
            }
            Some(WorkdirSpec::Host { path: cwd.clone() })
        }
    };
    Ok(SessionSpec {
        id: uuid::Uuid::new_v4().to_string(),
        name: None,
        agent,
        backend: rig.backend.clone().unwrap_or_else(|| "nix".to_string()),
        work: None,
        workdir,
        guest_workdir: Some(cwd),
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
    })
}

/// The `session/list` view: live and settled sessions for one editor project.
fn list_infos(
    sessions: Vec<SessionRecord>,
    cwd: Option<&str>,
    agent: Option<&str>,
) -> Vec<SessionInfo> {
    let mut infos = Vec::new();
    for session in sessions {
        if session.status == SessionStatus::Recycled {
            continue;
        }
        let guest = session
            .fs
            .as_ref()
            .map(|fs| fs.guest_workdir().to_string())
            .unwrap_or_else(|| rig_runtime_core::bwrap::GUEST_WORKDIR.to_string());
        if cwd.is_some_and(|cwd| guest != cwd) {
            continue;
        }
        if agent.is_some_and(|agent| !same_agent(&session.agent, agent)) {
            continue;
        }
        let mut info = SessionInfo::new(SessionId::from(session.id.clone()), guest);
        info.title = session.name.clone();
        info.updated_at = Some(
            session
                .last_active_at
                .clone()
                .unwrap_or_else(|| session.created_at.clone()),
        );
        infos.push(info);
    }
    infos
}

/// `_meta.rig` on a request: what the proxy knows and ACP does not.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct RigMeta {
    agent: Option<String>,
    backend: Option<String>,
    workdir: Option<WorkdirSpec>,
}

fn rig_meta(meta: &Option<Meta>) -> Result<RigMeta, agent_client_protocol::Error> {
    let Some(value) = meta.as_ref().and_then(|meta| meta.get("rig")) else {
        return Ok(RigMeta::default());
    };
    serde_json::from_value(value.clone())
        .map_err(|err| invalid_params(format!("invalid _meta.rig: {err}")))
}

/// `deepwriter` and `repo.slopkit.dev/deepwriter:latest` are the same agent.
fn same_agent(left: &str, right: &str) -> bool {
    fn leaf(value: &str) -> Option<String> {
        rig_runtime_core::session_names::image_name_base(value).ok()
    }
    left == right || (leaf(left).is_some() && leaf(left) == leaf(right))
}

/// What a client could have asked for, for the error when it asked for nothing.
fn available_agents(data_dir: &std::path::Path) -> String {
    let Ok(db) = rig_core::registry::local_images::open_rig_db(data_dir) else {
        return "pull an agent first (rig pull <image>)".to_string();
    };
    let Ok(images) = rig_core::registry::local_images::list_local_inspect_images(&db) else {
        return "pull an agent first (rig pull <image>)".to_string();
    };
    let mut names: Vec<String> = images
        .into_iter()
        .filter(|image| image.kind == "agent")
        .map(|image| image.image)
        .collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        "no agents are pulled on this runtime (rig pull <image>)".to_string()
    } else {
        format!("pulled agents: {}", names.join(", "))
    }
}

fn prompt_text(req: &PromptRequest) -> String {
    let value = serde_json::to_value(&req.prompt).unwrap_or_default();
    let mut out = String::new();
    if let Some(items) = value.as_array() {
        for item in items {
            if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                out.push_str(text);
            }
        }
    }
    out
}

/// One registered turn: the session it belongs to, and its cancel signal.
type TurnEntry = (String, watch::Sender<bool>);

/// Live cancel signals for prompt turns, keyed by turn id.
#[derive(Clone, Default)]
struct TurnRegistry {
    /// Turn id → [`TurnEntry`].
    inner: Arc<Mutex<HashMap<String, TurnEntry>>>,
}

impl TurnRegistry {
    fn register(&self, session_id: &str, turn_id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        self.inner
            .lock()
            .expect("turn registry")
            .insert(turn_id.to_string(), (session_id.to_string(), tx));
        rx
    }

    fn cancel(&self, turn_id: &str) -> bool {
        self.inner
            .lock()
            .expect("turn registry")
            .get(turn_id)
            .map(|(_, tx)| tx.send(true).is_ok())
            .unwrap_or(false)
    }

    /// `session/cancel` means "stop what I asked for", including a prompt that
    /// is still queued behind the running turn. The queued turn sees the signal
    /// while it waits for the per-session lock and settles as cancelled without
    /// running.
    fn cancel_session(&self, session_id: &str) -> bool {
        let inner = self.inner.lock().expect("turn registry");
        let mut cancelled = false;
        for (session, tx) in inner.values() {
            if session == session_id && tx.send(true).is_ok() {
                cancelled = true;
            }
        }
        cancelled
    }

    fn clear(&self, turn_id: &str) {
        self.inner.lock().expect("turn registry").remove(turn_id);
    }
}

/// Map stored transcript updates onto the `session/update` notifications a
/// fresh `session/load` replays.
///
/// Stored order is kept, an update that will not parse as a `SessionUpdate` is
/// skipped, and the stored `_meta.turnId` is merged onto the notification (the
/// update itself already carries it, because `push_update` stamped it while the
/// turn ran).
fn transcript_notifications(
    session_id: &SessionId,
    updates: &[AcpUpdate],
) -> Vec<SessionNotification> {
    updates
        .iter()
        .filter_map(|update| notification_for(session_id, &update.update))
        .collect()
}

/// One stored or live update as the notification a client receives, keeping the
/// `_meta.turnId` the turn stamped on it.
fn notification_for(session_id: &SessionId, update: &Value) -> Option<SessionNotification> {
    let typed = serde_json::from_value::<SessionUpdate>(update.clone()).ok()?;
    let mut notification = SessionNotification::new(session_id.clone(), typed);
    if let Some(turn_id) = update_turn_id(update) {
        notification = notification.meta(turn_meta(turn_id));
    }
    Some(notification)
}

/// Forward every update for one session to a connection that attached to it.
///
/// The prompt that is still running after a page reload sends its chunks to the
/// connection that started it. This relay is what lets the reloaded connection
/// see those chunks, and any later turn on the session, until it closes.
async fn relay_session_updates(
    cx: ConnectionTo<Client>,
    session_id: SessionId,
    mut updates: broadcast::Receiver<Value>,
) -> Result<(), agent_client_protocol::Error> {
    loop {
        tokio::select! {
            _ = cx.incoming_closed() => break,
            received = updates.recv() => match received {
                Ok(update) => {
                    if let Some(notification) = notification_for(&session_id, &update) {
                        if cx.send_notification(notification).is_err() {
                            break;
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
    Ok(())
}

fn turn_meta(turn_id: &str) -> Meta {
    let mut meta = Meta::new();
    meta.insert("turnId".to_string(), Value::String(turn_id.to_string()));
    meta
}

fn stop_reason(name: &str) -> StopReason {
    match name {
        "cancelled" => StopReason::Cancelled,
        "refusal" => StopReason::Refusal,
        _ => StopReason::EndTurn,
    }
}

fn send_ext(cx: &ConnectionTo<Client>, method: &str, params: Value) {
    if let Ok(raw) = serde_json::value::to_raw_value(&params) {
        let notification =
            AgentNotification::ExtNotification(ExtNotification::new(method, raw.into()));
        let _ = cx.send_notification(notification);
    }
}

/// Push the session context / git status / file diff as `_rig/*` extension
/// notifications so the chat's Context/Files/Git/Diff tabs update.
fn send_rig_notifications(cx: &ConnectionTo<Client>, session: &SessionRecord) {
    let Some(fs) = session.fs.as_ref() else {
        return;
    };
    let home = std::path::Path::new(&fs.home_dir);
    let context = read_session_context(home);
    send_ext(
        cx,
        "_rig/session_context",
        json!({
            "sessionId": session.id,
            "agent": session.agent,
            "backend": session.backend,
            "status": session.status.as_str(),
            "workdir": fs.workdir_host_path,
            "base": fs.root_store_path,
            "context": redact_secrets(&context),
        }),
    );
    let workdir = std::path::Path::new(&fs.workdir_host_path);
    if let Ok(status) = session_git::git_status(workdir) {
        send_ext(
            cx,
            "_rig/git_status",
            json!({"sessionId": session.id, "status": status}),
        );
    }
    if let Ok(diff) = session_git::git_diff(workdir, None) {
        send_ext(
            cx,
            "_rig/file_diff",
            json!({"sessionId": session.id, "diff": diff}),
        );
    }
}

/// Run one ACP prompt turn off the dispatch loop: stream its updates live,
/// honour `session/cancel` (abort the active turn) and `$/cancel_request` (drop
/// a queued prompt), then respond with `_meta.turnId`.
#[allow(clippy::too_many_arguments)]
async fn run_prompt_turn(
    registry: Arc<SessionRegistry>,
    cancels: TurnRegistry,
    cx: ConnectionTo<Client>,
    session: SessionRecord,
    client_session: SessionId,
    prompt: String,
    turn_id: String,
    responder: Responder<PromptResponse>,
    cancellation: RequestCancellation,
    live_sessions: Arc<Mutex<HashSet<String>>>,
) -> Result<(), agent_client_protocol::Error> {
    // The runtime keys turns, transcripts, and cancellations by the session's
    // id. Notifications carry whatever id the client speaks, which may be the
    // name it pinned.
    let session_id = session.id.clone();
    let bridge = registry.bridge().clone();
    // A connection that loaded this session already forwards every update
    // through its relay; sending here too would duplicate each chunk.
    let relayed = live_sessions
        .lock()
        .expect("acp live sessions")
        .contains(&session_id);
    // Subscribe before the turn is admitted so no update is missed.
    let mut updates = bridge.subscribe(&session_id);
    // Drop any stale queued updates; this turn's arrive through the live
    // subscription above.
    let _ = bridge.drain_updates(&session_id);
    let mut cancel_rx = cancels.register(&session_id, &turn_id);
    let mut updates_open = true;
    let mut cancel_open = true;

    let notification_session = client_session;
    let send_update = |update: Value| {
        if relayed {
            return;
        }
        if update_turn_id(&update) != Some(turn_id.as_str()) {
            return;
        }
        if let Some(notification) = notification_for(&notification_session, &update) {
            let _ = cx.send_notification(notification);
        }
    };

    let mut turn = Box::pin(registry.run_turn_and_wait_with_turn(session, prompt, Some(&turn_id)));
    let mut cancelled = Box::pin(cancellation.cancelled());

    enum Outcome {
        Done(HarnessRunResult),
        Cancelled,
    }
    let outcome = loop {
        tokio::select! {
            result = &mut turn => break Outcome::Done(result),
            res = cancel_rx.changed(), if cancel_open => {
                match res {
                    Ok(()) => {
                        if *cancel_rx.borrow() {
                            break Outcome::Cancelled;
                        }
                    }
                    Err(_) => cancel_open = false,
                }
            }
            _ = &mut cancelled => break Outcome::Cancelled,
            maybe = updates.recv(), if updates_open => {
                match maybe {
                    Ok(update) => send_update(update),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => updates_open = false,
                }
            }
        }
    };

    // Dropping the turn future releases the per-session FIFO for the next
    // queued prompt.
    let was_active = bridge.active_turn(&session_id).as_deref() == Some(turn_id.as_str());
    drop(turn);
    cancels.clear(&turn_id);
    if matches!(outcome, Outcome::Cancelled) && was_active {
        rig_runtime_core::session_services::cancel_acp_work(&session_id);
        bridge.clear_active_turn(&session_id);
    }

    // Drain updates that landed between the last select and the turn settling.
    while updates_open {
        match updates.try_recv() {
            Ok(update) => send_update(update),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => updates_open = false,
        }
    }
    // Keep the queued-update buffer from growing across a session's turns.
    let _ = bridge.drain_updates(&session_id);

    if let Ok(Some(fresh)) = registry.get(&session_id) {
        send_rig_notifications(&cx, &fresh);
    }

    match outcome {
        Outcome::Done(result) if result.stop_reason == "error" => {
            responder.respond_with_result(Err(internal_error(result.output)))
        }
        Outcome::Done(result) => responder
            .respond_with_result(Ok(
                PromptResponse::new(stop_reason(&result.stop_reason)).meta(turn_meta(&turn_id))
            )),
        Outcome::Cancelled => responder
            .respond_with_result(Ok(
                PromptResponse::new(StopReason::Cancelled).meta(turn_meta(&turn_id))
            )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::{Channel, JsonRpcMessage, RawJsonRpcMessage, TransportFrame};
    use axum::http::header::HeaderValue;
    use futures_util::StreamExt as _;
    use rig_runtime_core::acp::AcpBridge;
    use rig_runtime_core::session::SessionWork;
    use rig_runtime_core::session_logs::SessionLogStore;
    use rig_runtime_core::session_turn::enqueue_session_turn;
    use rig_runtime_core::store::SessionStore;

    /// Run two prompts through the real turn machinery, the way the prompt
    /// handler does, each one streaming its chunks as it produces them.
    async fn run_two_prompts(bridge: &AcpBridge) {
        let session = SessionRecord::new(
            "s1".into(),
            None,
            "deepwriter".into(),
            "nix".into(),
            "t".into(),
        );
        for (turn_id, prompt) in [("t1", "first"), ("t2", "second")] {
            let work = SessionWork {
                prompt: Some(prompt.to_string()),
                context: None,
            };
            enqueue_session_turn(
                &session,
                Some(&work),
                bridge,
                Some(turn_id),
                move |on_update| async move {
                    let thought = serde_json::json!({
                        "sessionUpdate": "agent_thought_chunk",
                        "content": {"type": "text", "text": format!("thinking {prompt}")},
                    });
                    let answer = serde_json::json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": format!("answer {prompt}")},
                    });
                    on_update(&thought);
                    on_update(&answer);
                    HarnessRunResult {
                        code: 0,
                        stop_reason: "end_turn".into(),
                        output: format!("answer {prompt}"),
                        updates: Some(vec![thought, answer]),
                        streamed_updates: true,
                        ..Default::default()
                    }
                },
            )
            .await;
        }
    }

    /// The notifications as they ride the wire: method + params, no internals.
    fn wire_frames(notifications: &[SessionNotification]) -> Vec<Value> {
        notifications
            .iter()
            .map(|notification| {
                let message = notification
                    .to_untyped_message()
                    .expect("a notification encodes as a JSON-RPC message");
                serde_json::to_value(message).expect("the message encodes as JSON")
            })
            .collect()
    }

    fn replayed_frames(bridge: &AcpBridge) -> Vec<Value> {
        wire_frames(&transcript_notifications(
            &SessionId::from("s1"),
            &bridge.transcript("s1"),
        ))
    }

    fn frame_stream(frame: &Value) -> Option<&str> {
        frame["params"]["update"]["sessionUpdate"].as_str()
    }

    fn frame_text(frame: &Value) -> Option<&str> {
        frame["params"]["update"]["content"]["text"].as_str()
    }

    fn frame_update_turn(frame: &Value) -> Option<&str> {
        frame["params"]["update"]["_meta"]["turnId"].as_str()
    }

    fn new_request(cwd: &str) -> NewSessionRequest {
        NewSessionRequest::new(PathBuf::from(cwd))
    }

    fn record(id: &str, agent: &str, guest: &str, status: SessionStatus) -> SessionRecord {
        let mut record = SessionRecord::new(
            id.to_string(),
            Some(id.to_string()),
            agent.to_string(),
            "nix".to_string(),
            "2026-10-31T00:00:00.000Z".to_string(),
        );
        record.status = status;
        record.fs = Some(rig_runtime_core::session_fs::SessionFs {
            home_dir: "/data/home".to_string(),
            workdir_host_path: "/data/workdir".to_string(),
            guest_workdir: guest.to_string(),
            root_store_path: "/nix/store/root".to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        record
    }

    #[test]
    fn session_new_requires_an_agent() {
        let err = new_session_spec(
            &new_request("/tmp"),
            &RigMeta::default(),
            std::path::Path::new("/data"),
        )
        .expect_err("agent is required");
        let message = format!("{err:?}");
        assert!(message.contains("_meta.rig.agent"), "{message}");
    }

    #[test]
    fn session_new_maps_cwd_to_the_guest_workdir() {
        // Not `tempfile`: /tmp is reserved inside the sandbox (it is a tmpfs),
        // so a project there is refused by design.
        let home = std::env::var("HOME").expect("HOME");
        let cwd =
            std::path::Path::new(&home).join(format!("rig-acp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).expect("project dir");
        let rig = RigMeta {
            agent: Some("deepwriter".to_string()),
            backend: None,
            workdir: None,
        };
        let spec =
            new_session_spec(&new_request(&cwd.to_string_lossy()), &rig, &cwd).expect("spec");
        assert_eq!(spec.agent, "deepwriter");
        assert_eq!(
            spec.guest_workdir.as_deref(),
            Some(cwd.to_string_lossy().as_ref())
        );
        match spec.workdir {
            Some(WorkdirSpec::Host { path }) => assert_eq!(path, cwd.to_string_lossy()),
            other => panic!("expected a host workdir, got {other:?}"),
        }
        assert_eq!(spec.backend, "nix");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn session_new_honours_a_workdir_override_for_a_missing_cwd() {
        let rig = RigMeta {
            agent: Some("deepwriter".to_string()),
            backend: Some("nix".to_string()),
            workdir: Some(WorkdirSpec::Persistent {
                name: "editor".to_string(),
            }),
        };
        let spec = new_session_spec(
            &new_request("/home/dev/project"),
            &rig,
            std::path::Path::new("/data"),
        )
        .expect("spec");
        assert_eq!(spec.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert!(matches!(spec.workdir, Some(WorkdirSpec::Persistent { .. })));
    }

    #[test]
    fn session_new_explains_a_missing_cwd() {
        let rig = RigMeta {
            agent: Some("deepwriter".to_string()),
            ..Default::default()
        };
        let err = new_session_spec(
            &new_request("/home/dev/missing"),
            &rig,
            std::path::Path::new("/data"),
        )
        .expect_err("missing cwd");
        assert!(format!("{err:?}").contains("_meta.rig.workdir"));
    }

    #[test]
    fn session_new_refuses_a_guest_path_the_sandbox_needs() {
        let rig = RigMeta {
            agent: Some("deepwriter".to_string()),
            ..Default::default()
        };
        let err = new_session_spec(&new_request("/etc"), &rig, std::path::Path::new("/data"))
            .expect_err("reserved path");
        assert!(format!("{err:?}").contains("guest workdir"));
    }

    #[test]
    fn session_list_filters_by_project_agent_and_recycled() {
        let sessions = vec![
            record("a", "deepwriter", "/home/dev/one", SessionStatus::Idle),
            record(
                "b",
                "repo.slopkit.dev/deepwriter:latest",
                "/home/dev/one",
                SessionStatus::Stopped,
            ),
            record("c", "slack-agent", "/home/dev/one", SessionStatus::Idle),
            record("d", "deepwriter", "/home/dev/two", SessionStatus::Idle),
            record("e", "deepwriter", "/home/dev/one", SessionStatus::Recycled),
        ];

        let all = list_infos(sessions.clone(), None, None);
        assert_eq!(all.len(), 4, "recycled sessions are hidden");

        let project = list_infos(sessions.clone(), Some("/home/dev/one"), None);
        let ids: Vec<String> = project.iter().map(|i| i.session_id.to_string()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);

        let mine = list_infos(sessions.clone(), Some("/home/dev/one"), Some("deepwriter"));
        let ids: Vec<String> = mine.iter().map(|i| i.session_id.to_string()).collect();
        assert_eq!(ids, vec!["a", "b"], "the image ref matches the bare name");

        let stopped = list_infos(sessions, None, Some("slack-agent"));
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].title.as_deref(), Some("c"));
    }

    #[test]
    fn session_meta_rejects_malformed_values() {
        let mut meta = Meta::new();
        meta.insert("rig".to_string(), serde_json::json!({"agent": 7}));
        assert!(rig_meta(&Some(meta)).is_err());
        let mut meta = Meta::new();
        meta.insert(
            "rig".to_string(),
            serde_json::json!({"agent": "deepwriter", "unknown": true}),
        );
        let parsed = rig_meta(&Some(meta)).expect("unknown keys are ignored");
        assert_eq!(parsed.agent.as_deref(), Some("deepwriter"));
        assert!(rig_meta(&None).expect("absent meta").agent.is_none());
    }

    #[tokio::test]
    async fn load_replays_one_user_chunk_per_prompt_in_order() {
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        run_two_prompts(&bridge).await;

        let frames = replayed_frames(&bridge);
        for frame in &frames {
            assert_eq!(frame["method"].as_str(), Some("session/update"), "{frame}");
            assert_eq!(frame["params"]["sessionId"].as_str(), Some("s1"), "{frame}");
        }
        let updates: Vec<(&str, &str)> = frames
            .iter()
            .map(|frame| {
                (
                    frame_stream(frame).expect("a session update kind"),
                    frame_text(frame).expect("chunk text"),
                )
            })
            .collect();
        assert_eq!(
            updates,
            vec![
                ("user_message_chunk", "first"),
                ("agent_thought_chunk", "thinking first"),
                ("agent_message_chunk", "answer first"),
                ("user_message_chunk", "second"),
                ("agent_thought_chunk", "thinking second"),
                ("agent_message_chunk", "answer second"),
            ],
            "{frames:?}"
        );
        // Every frame of a turn carries that turn's id, on the notification
        // and on the update the element reads.
        let turns: Vec<Option<&str>> = frames.iter().map(frame_update_turn).collect();
        assert_eq!(
            turns,
            vec![
                Some("t1"),
                Some("t1"),
                Some("t1"),
                Some("t2"),
                Some("t2"),
                Some("t2")
            ]
        );
        for frame in &frames {
            assert_eq!(
                frame["params"]["_meta"]["turnId"], frame["params"]["update"]["_meta"]["turnId"],
                "{frame}"
            );
        }
    }

    #[tokio::test]
    async fn load_replays_the_same_sequence_from_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(dir.path()).expect("store");
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.set_store(store.clone());
        run_two_prompts(&bridge).await;
        let live = replayed_frames(&bridge);

        // A fresh bridge after a restart replays the transcript when a client
        // attaches, with no startup recovery loop feeding it.
        let restored = AcpBridge::new(SessionLogStore::new(1024));
        restored.set_store(store.clone());
        let replayed = replayed_frames(&restored);
        assert_eq!(replayed, live);
        assert_eq!(replayed.len(), 6, "{replayed:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_reloaded_connection_streams_the_running_turn() {
        let (transport, mut peer) = Channel::duplex();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        bridge.push_update(
            "s1",
            serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "before"},
            }),
        );
        // What `session/load` does now: take the replay snapshot and the live
        // receiver together, then replay the snapshot to the client.
        let (updates, history) = bridge.subscribe_with_snapshot("s1");
        assert_eq!(history.len(), 1);

        let relay = tokio::spawn(Agent.builder().connect_with(transport, async move |cx| {
            relay_session_updates(cx, SessionId::from("s1"), updates).await
        }));

        // The running turn keeps producing chunks after the reload.
        bridge.push_update(
            "s1",
            serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "after"},
            }),
        );

        let frame = tokio::time::timeout(std::time::Duration::from_secs(1), peer.rx.next())
            .await
            .expect("a live frame")
            .expect("a transport frame");
        let TransportFrame::Single(RawJsonRpcMessage::Notification(notification)) = frame else {
            panic!("expected a session update notification, got {frame:?}");
        };
        assert_eq!(notification.method.as_ref(), "session/update");
        let params = notification
            .params
            .map(agent_client_protocol::RawJsonRpcParams::into_value)
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            params["update"]["content"]["text"],
            serde_json::json!("after"),
            "the live update reaches the reloaded connection, and the snapshot is not replayed twice"
        );

        drop(peer);
        let _ = relay.await;
    }

    fn upgrade_headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers
    }

    #[test]
    fn wants_upgrade_requires_both_headers() {
        assert!(wants_upgrade(&upgrade_headers()));
        let mut missing = HeaderMap::new();
        missing.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        assert!(!wants_upgrade(&missing));
        assert!(!wants_upgrade(&HeaderMap::new()));
    }

    #[test]
    fn subprotocol_token_binds_one_session() {
        let store = TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS);
        let minted = store.mint(rig_runtime_core::tokens::TokenSpec::session(
            "s1",
            &[scope::ACP],
            60_000,
        ));
        let mut headers = upgrade_headers();
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_str(&format!("{WS_TOKEN_PROTOCOL_PREFIX}{}", minted.token)).unwrap(),
        );
        match ws_scope(&store, &headers, "") {
            Some(AcpScope::Session(id)) => assert_eq!(id, "s1"),
            other => panic!("expected a session scope, got {other:?}"),
        }
    }

    #[test]
    fn query_token_is_the_fallback() {
        let store = TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS);
        let minted = store.mint(rig_runtime_core::tokens::TokenSpec::session(
            "s2",
            &[scope::ACP],
            60_000,
        ));
        let headers = upgrade_headers();
        match ws_scope(
            &store,
            &headers,
            &format!("foo=1&access_token={}", minted.token),
        ) {
            Some(AcpScope::Session(id)) => assert_eq!(id, "s2"),
            other => panic!("expected a session scope, got {other:?}"),
        }
    }

    #[test]
    fn first_message_marker_starts_unbound() {
        let store = TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS);
        let mut headers = upgrade_headers();
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(WS_FIRST_MESSAGE_PROTOCOL),
        );
        assert!(matches!(
            ws_scope(&store, &headers, ""),
            Some(AcpScope::FirstMessage)
        ));
    }

    #[test]
    fn negotiated_subprotocol_selects_the_offered_protocol() {
        let mut headers = upgrade_headers();
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static("rig.acp.token.abc"),
        );
        assert_eq!(
            negotiated_subprotocol(&headers).as_deref(),
            Some("rig.acp.token.abc")
        );

        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static("rig.acp.first-message"),
        );
        assert_eq!(
            negotiated_subprotocol(&headers).as_deref(),
            Some("rig.acp.first-message")
        );

        assert!(negotiated_subprotocol(&HeaderMap::new()).is_none());
        let mut unrelated = upgrade_headers();
        unrelated.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static("chat, superchat"),
        );
        assert!(negotiated_subprotocol(&unrelated).is_none());
    }

    #[test]
    fn select_subprotocol_echoes_only_on_an_accepted_upgrade() {
        let mut accepted = Response::new(axum::body::Body::empty());
        *accepted.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        let accepted = select_subprotocol(accepted, Some("rig.acp.first-message"));
        assert_eq!(
            accepted
                .headers()
                .get(header::SEC_WEBSOCKET_PROTOCOL)
                .unwrap(),
            "rig.acp.first-message"
        );

        let rejected =
            select_subprotocol(crate::reject::unauthorized(), Some("rig.acp.first-message"));
        assert!(rejected
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .is_none());
    }

    #[test]
    fn expired_tokens_and_missing_scope_are_rejected() {
        let store = TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS);
        let expired = store.mint(rig_runtime_core::tokens::TokenSpec::session(
            "s1",
            &[scope::ACP],
            -1,
        ));
        let no_scope = store.mint(rig_runtime_core::tokens::TokenSpec::session(
            "s1",
            &[scope::CONTEXT],
            60_000,
        ));
        let mut headers = upgrade_headers();
        for minted in [expired, no_scope] {
            headers.insert(
                header::SEC_WEBSOCKET_PROTOCOL,
                HeaderValue::from_str(&format!("{WS_TOKEN_PROTOCOL_PREFIX}{}", minted.token))
                    .unwrap(),
            );
            assert!(
                ws_scope(&store, &headers, "").is_none(),
                "token must be rejected"
            );
        }
    }

    fn session_record(id: &str, name: Option<&str>) -> SessionRecord {
        SessionRecord::new(
            id.to_string(),
            name.map(str::to_string),
            "deepwriter".to_string(),
            "nix".to_string(),
            "2026-11-20T00:00:00.000Z".to_string(),
        )
    }

    #[test]
    fn check_scope_allows_own_session_only() {
        let mine = session_record("s1", Some("review-mr-42"));
        let other = session_record("s2", None);
        let id = SessionId::from("s1".to_string());
        let name = SessionId::from("review-mr-42".to_string());
        assert!(check_scope(Some("s1"), &id, Some(&mine)).is_ok());
        assert!(
            check_scope(Some("s1"), &name, Some(&mine)).is_ok(),
            "the name of the allowed session is allowed"
        );
        assert!(check_scope(Some("s1"), &SessionId::from("s2".to_string()), Some(&other)).is_err());
        // A name the token may not use gets the same answer whether or not it
        // exists, so a token cannot probe names.
        assert!(check_scope(Some("s1"), &SessionId::from("other".to_string()), None).is_err());
        assert!(check_scope(
            Some("s1"),
            &SessionId::from("other".to_string()),
            Some(&other)
        )
        .is_err());
        assert!(check_scope(None, &SessionId::from("anything".to_string()), None).is_ok());
    }

    #[test]
    fn invalid_params_names_the_problem_in_the_message() {
        // T3 Code renders only `error.message`, so a canonical "Invalid params"
        // tells a user nothing. The detail belongs in the message too.
        let error = invalid_params("unknown session review-mr-42");
        assert_eq!(i32::from(error.code), -32602);
        assert_eq!(error.message, "unknown session review-mr-42");
        assert_eq!(
            error.data,
            Some(serde_json::json!("unknown session review-mr-42"))
        );
    }

    #[test]
    fn internal_error_names_the_problem_in_the_message() {
        // A failed turn's output used to reach T3 as "Internal error" alone.
        let error = internal_error("service 'flue' exited with code 1");
        assert_eq!(i32::from(error.code), -32603);
        assert_eq!(error.message, "service 'flue' exited with code 1");
        assert_eq!(
            error.data,
            Some(serde_json::json!("service 'flue' exited with code 1"))
        );
    }

    #[test]
    fn a_session_response_carries_the_paths_a_client_syncs_from() {
        let mut record = session_record("s1", Some("review-mr-42"));
        assert!(
            rig_fs_meta(&record).is_none(),
            "a session without files has none"
        );
        record.fs = Some(rig_runtime_core::session_fs::SessionFs {
            home_dir: "/data/sessions/s1/home".to_string(),
            workdir_host_path: "/data/sessions/s1/workdir".to_string(),
            guest_workdir: "/home/dev/project".to_string(),
            root_store_path: "/nix/store/root".to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        let meta = rig_fs_meta(&record).expect("paths");
        let rig = meta.get("rig").expect("rig key");
        assert_eq!(rig["homeDir"], json!("/data/sessions/s1/home"));
        assert_eq!(rig["workdirHostPath"], json!("/data/sessions/s1/workdir"));
        assert_eq!(rig["guestWorkdir"], json!("/home/dev/project"));
    }

    /// A pinned name (`rig acp --session review-mr-42`) must drive a load and a
    /// prompt exactly like the id, because the client keeps speaking the name.
    #[test]
    fn a_session_name_resolves_like_an_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            rig_runtime_core::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .expect("registry");
        SessionStore::open(dir.path())
            .expect("store")
            .upsert(&session_record("s1", Some("review-mr-42")))
            .expect("seed");

        let by_id = resolve_session(&registry, &SessionId::from("s1".to_string()))
            .expect("id lookup")
            .expect("found");
        assert_eq!(by_id.id, "s1");
        let by_name = resolve_session(&registry, &SessionId::from("review-mr-42".to_string()))
            .expect("name lookup")
            .expect("found");
        assert_eq!(by_name.id, "s1", "the name resolves to the same record");
        assert!(
            resolve_session(&registry, &SessionId::from("missing".to_string()))
                .expect("lookup")
                .is_none()
        );
    }

    #[tokio::test]
    async fn turn_registry_cancels_only_the_targeted_turn() {
        let registry = TurnRegistry::default();
        let mut first = registry.register("s1", "turn-1");
        let second = registry.register("s1", "turn-2");
        assert!(!*first.borrow());
        assert!(registry.cancel("turn-1"));
        first.changed().await.expect("changed");
        assert!(*first.borrow());
        // The other turn is untouched by a single-turn cancel.
        assert!(!*second.borrow());
        registry.clear("turn-1");
        assert!(!registry.cancel("turn-1"));
    }

    #[tokio::test]
    async fn a_session_cancel_reaches_a_queued_turn() {
        let registry = TurnRegistry::default();
        let mut first = registry.register("s1", "turn-1");
        let mut second = registry.register("s1", "turn-2");
        let other = registry.register("s2", "turn-3");

        assert!(registry.cancel_session("s1"));
        first.changed().await.expect("changed");
        second.changed().await.expect("changed");
        assert!(*first.borrow(), "the running turn stops");
        assert!(
            *second.borrow(),
            "a prompt still queued behind it stops too, instead of running after the editor moved on"
        );
        assert!(!*other.borrow(), "another session is untouched");
    }
}
