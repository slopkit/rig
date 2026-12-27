//! Inbound ACP over the official SDK transport (`agent-client-protocol-http`).
//!
//! Mounted at `/v1/acp` with our auth middleware. A runtime session id is the
//! ACP `sessionId`: `session/new` creates a runtime session, `session/load`
//! attaches and replays the transcript, `session/prompt` streams updates, and
//! `session/cancel` cancels.
//!
//! The agent is the session's `model` config option. `session/new` without
//! `_meta.rig.agent` creates an unbound session that offers the runner's agents
//! (see `rig_runtime_core::acp_catalog`); `session/set_config_option` or
//! `session/set_model` binds it, and the agent is fixed once a turn has run.
//! `_rig/agents` lists the catalog without a session.
//!
//! The WebSocket handshake also accepts a short-lived, session-scoped token (in
//! addition to the global bearer token / cookie). A token authenticates exactly
//! one session: the connection may `session/load` that session and prompt it,
//! but it may not create a session or reach another one. The token travels in
//! the `Sec-WebSocket-Protocol` handshake (preferred), the URL query (fallback),
//! or the first ACP message (`initialize._meta.sessionToken`).
//!
//! A token that is not bound to a session (a JWT from `rig runner add` or
//! `rig token mint`, or an editor connect token) and holds `acp` may also
//! arrive as the `Authorization` header. It reaches the sessions it may (a JWT:
//! the ones it created), creates sessions when it holds `session:create`, and
//! offers and binds only the agents its `agents` claim admits. A JWT's secret
//! bag goes into every session it creates, and is resealed whenever the token
//! loads, prompts or binds one of them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::{
    AgentCapabilities, AgentNotification, CancelNotification, CloseSessionRequest,
    CloseSessionResponse, ExtNotification, InitializeRequest, InitializeResponse,
    ListSessionsRequest, ListSessionsResponse, LoadSessionRequest, LoadSessionResponse, Meta,
    NewSessionRequest, PromptRequest, PromptResponse, SessionCapabilities,
    SessionCloseCapabilities, SessionId, SessionInfo, SessionListCapabilities, SessionNotification,
    SessionUpdate, StopReason,
};
use agent_client_protocol::{
    on_receive_request, Agent, Client, ConnectTo, ConnectionTo, JsonRpcRequest,
    RequestCancellation, Responder,
};
use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};
use rig_core::session_wire::WorkdirSpec;
use rig_runtime_core::acp::{turn_event, update_turn_id, AcpUpdate, TurnEvent};
use rig_runtime_core::acp_catalog::{
    composite, same_agent, split_model_value, CatalogAgent, MODEL_CONFIG_ID,
};
use rig_runtime_core::acp_work::HarnessModel;
use rig_runtime_core::harness_runner::HarnessRunResult;
use rig_runtime_core::session::{SessionRecord, SessionSpec, SessionStatus};
use rig_runtime_core::session_context::{read_session_context, redact_secrets};
use rig_runtime_core::session_git;
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::store::SessionUsage;
use rig_runtime_core::tokens::{scope, Token, TokenStore, ADMIN_OWNER};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tower::ServiceExt;

use crate::workdir_authority::{home_mapping, MappedWorkdir};
use crate::AppState;

/// WebSocket subprotocol carrying a session token: `rig.acp.token.<token>`.
const WS_TOKEN_PROTOCOL_PREFIX: &str = "rig.acp.token.";
/// WebSocket subprotocol that tells the server the token arrives in the first
/// ACP message (`initialize._meta.sessionToken`) instead of the handshake.
const WS_FIRST_MESSAGE_PROTOCOL: &str = "rig.acp.first-message";
/// Key inside ACP `_meta` carrying a session token on the first message.
const META_SESSION_TOKEN: &str = "sessionToken";

/// `session/new`, answered as JSON so the answer can carry `models`
/// (`SessionModelState`) next to `configOptions`: the schema crate dropped the
/// field from its typed response, and clients that do not read config options
/// (and T3 Code as a fallback) still read it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/new", response = Value)]
#[serde(transparent)]
struct NewSession(NewSessionRequest);

/// `session/load`, answered as JSON for the same reason as [`NewSession`].
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/load", response = Value)]
#[serde(transparent)]
struct LoadSession(LoadSessionRequest);

/// `session/set_config_option`. The only option is `model`, which picks the
/// agent (and the harness model of a composite value).
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/set_config_option", response = Value)]
#[serde(rename_all = "camelCase")]
struct SetConfigOption {
    session_id: SessionId,
    config_id: String,
    value: Value,
}

/// `session/set_model`: the same switch for clients that read
/// `SessionModelState` instead of config options.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/set_model", response = Value)]
#[serde(rename_all = "camelCase")]
struct SetModel {
    session_id: SessionId,
    model_id: String,
}

/// `_rig/agents`: the catalog a session's `model` option offers, without a
/// session. Takes no parameters.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_rig/agents", response = Value)]
#[serde(transparent)]
struct ListAgents(Value);

/// `_rig/cancel_turn`: stop a turn whoever started it. `session/cancel` stops
/// only what this connection asked for. Answers `{ "cancelled": bool }`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_rig/cancel_turn", response = Value)]
#[serde(rename_all = "camelCase")]
struct CancelTurn {
    session_id: SessionId,
    turn_id: String,
}

/// `_rig/follow_turns`: from now on this connection receives a `_rig/turn`
/// notification for every turn that starts or ends in a session it reaches.
/// Answers the turns running now.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_rig/follow_turns", response = Value)]
#[serde(transparent)]
struct FollowTurns(Value);

/// What a connection is allowed to reach.
#[derive(Debug, Clone)]
pub enum AcpScope {
    /// Global bearer/cookie auth: every session.
    Global,
    /// Auth arrives in the first ACP message; restrict until then.
    FirstMessage,
    /// Session token auth: exactly this session.
    Session(String),
    /// A token bound to no session that is not the administrative one: the
    /// sessions it may reach, the agents it admits, and its bag.
    Caller(Box<Token>),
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
pub fn acp_router(registry: Arc<SessionRegistry>, tokens: Arc<TokenStore>) -> Router {
    build_router(registry, tokens, AcpScope::Global)
}

fn build_router(
    registry: Arc<SessionRegistry>,
    tokens: Arc<TokenStore>,
    scope: AcpScope,
) -> Router {
    let scope = Arc::new(Mutex::new(scope));
    let server =
        AcpHttpServer::new(move || build_agent(registry.clone(), tokens.clone(), scope.clone()))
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
/// token cannot reach anything else.
///
/// The HTTP (POST) transport takes the same non-administrative tokens, as a
/// bearer, the cookie or the query, under the same rules (see
/// [`HttpRouters`]); only the subprotocol and the first-message forms are
/// WebSocket-only. A request without a credential (a CORS preflight included)
/// is refused.
pub async fn acp_auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    // The WebSocket subprotocol also carries the session token. A browser fails
    // the handshake unless the server echoes the protocol it selected, so keep
    // the offered one and set it on the `101` response (see
    // `select_subprotocol`).
    let protocol = negotiated_subprotocol(request.headers());
    if crate::auth::authorized_admin(&state, request.headers()) {
        return select_subprotocol(next.run(request).await, protocol.as_deref());
    }
    if !wants_upgrade(request.headers()) {
        return http_scoped(&state, request).await;
    }
    let Some(scope) = ws_scope(
        &state.tokens,
        request.headers(),
        request.uri().query().unwrap_or(""),
    ) else {
        return crate::reject::unauthorized();
    };
    let router = build_router(state.registry.clone(), state.tokens.clone(), scope);
    match router.oneshot(request).await {
        Ok(response) => select_subprotocol(response, protocol.as_deref()),
        Err(err) => {
            tracing::error!("acp scoped router failed: {err}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error\n").into_response()
        }
    }
}

/// The HTTP transport's routers for non-administrative tokens, one per token.
///
/// The HTTP transport keeps its connections (`acp-connection-id`) in the
/// router that answered `initialize`, so a token's requests must keep
/// reaching the same router. Each token gets its own, built for its scope
/// exactly as a WebSocket upgrade's is, so a connection id that leaks to
/// another token's holder opens nothing. Every request validates its token
/// first, so a revoked or expired one reaches no router. The cache is bounded:
/// past [`Self::MAX`] tokens the least recently used router (and its
/// connections) goes.
#[derive(Default)]
pub struct HttpRouters {
    routers: Mutex<HashMap<String, CachedRouter>>,
}

struct CachedRouter {
    router: Router,
    used: std::time::Instant,
}

impl HttpRouters {
    pub const MAX: usize = 256;

    /// The router for the token whose secret hashes to `key`, built by
    /// `build` the first time.
    fn get_or_build(&self, key: &str, build: impl FnOnce() -> Router) -> Router {
        let mut routers = self.routers.lock().expect("acp http routers");
        let now = std::time::Instant::now();
        if let Some(cached) = routers.get_mut(key) {
            cached.used = now;
            return cached.router.clone();
        }
        if routers.len() >= Self::MAX {
            if let Some(oldest) = routers
                .iter()
                .min_by_key(|(_, cached)| cached.used)
                .map(|(key, _)| key.clone())
            {
                routers.remove(&oldest);
            }
        }
        let router = build();
        routers.insert(
            key.to_string(),
            CachedRouter {
                router: router.clone(),
                used: now,
            },
        );
        router
    }

    fn forget(&self, key: &str) {
        self.routers.lock().expect("acp http routers").remove(key);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.routers.lock().expect("acp http routers").len()
    }
}

/// A non-upgrade `/v1/acp` request from a non-administrative token: served by
/// that token's router ([`HttpRouters`]) under the scope a WebSocket upgrade
/// with the same token gets ([`token_scope`]).
async fn http_scoped(state: &AppState, request: Request) -> Response {
    let presented = crate::auth::presented_credential(request.headers()).or_else(|| {
        crate::auth::query_credential(request.uri().query().unwrap_or("")).map(str::to_string)
    });
    let Some(presented) = presented else {
        return crate::reject::unauthorized();
    };
    let key = rig_runtime_core::tokens::durable_id(&presented);
    let Some(scope) = state.tokens.validate(&presented).and_then(token_scope) else {
        state.acp_http.forget(&key);
        return crate::reject::unauthorized();
    };
    let router = state.acp_http.get_or_build(&key, || {
        build_router(state.registry.clone(), state.tokens.clone(), scope)
    });
    match router.oneshot(request).await {
        Ok(response) => response,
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
    // A non-administrative bearer (`rig acp` sends the runner's token as the
    // header) or cookie. One that cannot reach ACP leaves the query to decide.
    if let Some(scope) = crate::auth::presented_credential(headers)
        .as_deref()
        .and_then(|token| session_scope(tokens, token))
    {
        return Some(scope);
    }
    // The `?access_token=`/`?token=` scan is `query_credential`'s job; this
    // surface only decides what an offered token has to carry.
    crate::auth::query_credential(query).and_then(|token| session_scope(tokens, token))
}

fn session_scope(tokens: &TokenStore, token: &str) -> Option<AcpScope> {
    token_scope(tokens.validate(token)?)
}

/// What a valid token reaches over ACP: nothing without `acp`, its one session
/// when it is bound to one, and otherwise what [`AcpScope::Caller`] allows.
fn token_scope(token: Token) -> Option<AcpScope> {
    if !token.allows(scope::ACP) {
        return None;
    }
    if token.is_administrative() {
        return Some(AcpScope::Global);
    }
    Some(match token.session_id.clone() {
        Some(session) => AcpScope::Session(session),
        None => AcpScope::Caller(Box::new(token)),
    })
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
        AcpScope::Global | AcpScope::Caller(_) => Ok(None),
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
    // The record the request resolves to decides: a session named like the
    // bound id is still another session.
    let own = match resolved {
        Some(record) => record.id == allowed,
        None => requested.to_string() == allowed,
    };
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
    let unknown = || invalid_params(format!("unknown session {requested}"));
    let record = resolved.ok_or_else(unknown)?;
    // A JWT reaches the sessions it created, and another one answers exactly
    // like a session that does not exist, so a token cannot probe names.
    if !caller_of(shared).is_none_or(|token| reaches(&token, &record)) {
        return Err(unknown());
    }
    Ok(record)
}

/// The caller's token on a [`AcpScope::Caller`] connection.
fn caller_of(shared: &SharedScope) -> Option<Token> {
    match &*shared.lock().expect("acp scope") {
        AcpScope::Caller(token) => Some((**token).clone()),
        _ => None,
    }
}

/// Who a session this connection creates is created by
/// ([`Token::creator_id`]); `None` when it can create none.
fn creator_of(shared: &SharedScope) -> Option<String> {
    match &*shared.lock().expect("acp scope") {
        AcpScope::Global => Some(ADMIN_OWNER.to_string()),
        AcpScope::Caller(token) => token.creator_id(),
        AcpScope::FirstMessage | AcpScope::Session(_) => None,
    }
}

/// Whether a caller may reach `record`: the sessions it created
/// ([`Token::reaches_session`], the rule every surface shares).
fn reaches(token: &Token, record: &SessionRecord) -> bool {
    token.reaches_session(record)
}

/// Record this connection's token as the creator of the session it just made.
fn adopt_acp_creator(
    registry: &SessionRegistry,
    shared: &SharedScope,
    id: &str,
) -> Result<Option<SessionRecord>, agent_client_protocol::Error> {
    match creator_of(shared) {
        Some(creator) => registry
            .adopt_acp_creator(id, &creator)
            .map_err(|err| internal_error(err.message)),
        None => Ok(None),
    }
}

/// The runner's agent catalog as `caller` may see it.
fn catalog_for(registry: &SessionRegistry, caller: Option<&Token>) -> Vec<CatalogAgent> {
    registry
        .acp_catalog()
        .into_iter()
        .filter(|agent| caller.is_none_or(|token| token.admits_agent(&agent.value)))
        .collect()
}

/// The bag a session `caller` creates receives.
fn caller_bag(
    tokens: &TokenStore,
    caller: Option<&Token>,
) -> Result<Option<rig_runtime_core::session::SessionBag>, agent_client_protocol::Error> {
    match caller {
        Some(token) => tokens
            .creation_bag(token)
            .map_err(|err| internal_error(err.message)),
        None => Ok(None),
    }
}

/// Reseal the bag a session holds from the token that created it, when that
/// token is the caller: a rotated or removed value reaches the session at its
/// next start. Failures are logged by session, never with values.
fn reseal(
    registry: &SessionRegistry,
    tokens: &TokenStore,
    caller: Option<&Token>,
    record: &SessionRecord,
) {
    let Some(token) = caller else {
        return;
    };
    let Some(jti) = token.jti.as_deref() else {
        return;
    };
    if record.token_jti.as_deref() != Some(jti) {
        return;
    }
    let values = match tokens.session_bag(token) {
        Ok(Some(bag)) => bag.values,
        Ok(None) => return,
        Err(err) => {
            tracing::warn!(
                "session {}: cannot open its token bag: {}",
                record.id,
                err.message
            );
            return;
        }
    };
    if let Err(err) = registry.refresh_bag(&record.id, jti, &values) {
        tracing::warn!(
            "session {}: cannot reseal its token bag: {}",
            record.id,
            err.message
        );
    }
}

fn build_agent(
    registry: Arc<SessionRegistry>,
    tokens: Arc<TokenStore>,
    scope: SharedScope,
) -> impl ConnectTo<agent_client_protocol::Client> {
    let new_registry = registry.clone();
    let list_registry = registry.clone();
    let new_scope = scope.clone();
    let initialize_scope = scope.clone();
    let initialize_tokens = tokens.clone();
    let load_registry = registry.clone();
    let load_scope = scope.clone();
    let prompt_registry = registry.clone();
    let prompt_scope = scope.clone();
    let config_registry = registry.clone();
    let config_scope = scope.clone();
    let model_registry = registry.clone();
    let model_scope = scope.clone();
    let agents_registry = registry.clone();
    let agents_scope = scope.clone();
    let new_tokens = tokens.clone();
    let load_tokens = tokens.clone();
    let prompt_tokens = tokens.clone();
    let config_tokens = tokens.clone();
    let model_tokens = tokens.clone();
    let list_scope = scope.clone();
    // Sessions this connection follows live after `session/load`. The relay is
    // the only sender for those sessions on this connection, so a prompt the
    // same client sends does not duplicate every update.
    let live_sessions = LiveSessions::default();
    let load_live = live_sessions.clone();
    let prompt_live = live_sessions.clone();
    let close_live = live_sessions.clone();
    let cancel_turn_scope = scope.clone();
    let cancel_turn_registry = registry.clone();
    let follow_scope = scope.clone();
    let follow_registry = registry.clone();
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
                    let Some(token) = initialize_tokens.validate(token) else {
                        return Err(invalid_params("invalid or expired session token"));
                    };
                    let Some(scope) = token_scope(token) else {
                        return Err(invalid_params("session token is missing the acp scope"));
                    };
                    *initialize_scope.lock().expect("acp scope") = scope;
                }
                let mut capabilities = AgentCapabilities::new().load_session(true);
                capabilities.session_capabilities = SessionCapabilities::new()
                    .list(SessionListCapabilities::new())
                    // Closing stops a session this client created and keeps it
                    // loadable, which is what an editor's thread teardown
                    // wants. Any other session is only let go of.
                    .close(SessionCloseCapabilities::new());
                responder.respond(
                    InitializeResponse::new(req.protocol_version).agent_capabilities(capabilities),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |NewSession(req): NewSession, responder, cx| {
                // A session token is bound to an existing session; it may not
                // create new sessions.
                match allowed_session(&new_scope) {
                    Ok(None) => {}
                    Ok(Some(_)) => {
                        return Err(invalid_params("session token cannot create sessions"));
                    }
                    Err(err) => return Err(err),
                }
                let caller = caller_of(&new_scope);
                if caller
                    .as_ref()
                    .is_some_and(|token| !token.allows(scope::SESSION_CREATE))
                {
                    return Err(invalid_params(
                        "this token cannot create sessions (it lacks session:create)",
                    ));
                }
                let registry = new_registry.clone();
                let rig = rig_meta(&req.meta)?;
                // A thread of a T3 home works on the home's worktree; an
                // explicit `_meta.rig.workdir` keeps its own meaning.
                let mapped = match (caller.as_ref(), rig.workdir.is_none()) {
                    (Some(token), true) => {
                        home_mapping(token, &registry, &req.cwd.to_string_lossy())
                            .map_err(invalid_params)?
                    }
                    _ => None,
                };
                let (workdir, cwd) = session_target(&req, &rig, mapped.as_ref())?;
                // The mapping is the runtime's own `host` workdir: a holder's
                // home, which it already owns. Any other needs the authority
                // main's rule asks for.
                if mapped.is_none() && matches!(workdir, Some(WorkdirSpec::Host { .. })) {
                    let administrative = caller.as_ref().is_none_or(Token::is_administrative);
                    if let Some(reason) =
                        rig_runtime_core::session_ns::host_workdir_refusal(administrative)
                    {
                        return Err(invalid_params(reason));
                    }
                }
                let backend = rig.backend.clone().unwrap_or_else(|| "nix".to_string());
                let id = uuid::Uuid::new_v4().to_string();
                if let (Some(token), Some(agent)) = (caller.as_ref(), rig.agent.as_deref()) {
                    if !token.admits_agent(agent) {
                        return Err(invalid_params(format!(
                            "this token cannot create {agent} sessions"
                        )));
                    }
                }
                registry
                    .claim_workdir(
                        workdir.as_ref(),
                        &id,
                        caller.as_ref().and_then(Token::tenant).as_deref(),
                    )
                    .map_err(|err| invalid_params(err.message))?;
                let bag = caller_bag(&new_tokens, caller.as_ref())?;
                let Some(agent) = rig.agent.clone() else {
                    // No agent: the client picks one from the `model` option.
                    // Nothing starts until it does. The caller's bag waits on
                    // the row for the bind.
                    let mut record = registry
                        .begin_unbound(&id, &backend, workdir, Some(cwd))
                        .map_err(|err| internal_error(err.message))?;
                    if let Some(bag) = &bag {
                        if let Some(adopted) = registry
                            .adopt_bag(&id, bag)
                            .map_err(|err| internal_error(err.message))?
                        {
                            record = adopted;
                        }
                    }
                    if let Some(creator) = caller.as_ref().and_then(Token::creator_token) {
                        if let Some(adopted) = registry
                            .adopt_creator(&id, &creator)
                            .map_err(|err| internal_error(err.message))?
                        {
                            record = adopted;
                        }
                    }
                    if let Some(adopted) = adopt_acp_creator(&registry, &new_scope, &id)? {
                        record = adopted;
                    }
                    return responder.respond(session_answer(
                        json!({"sessionId": id}),
                        &registry,
                        &record,
                        caller.as_ref(),
                    ));
                };
                let mut spec = new_session_spec(agent, backend, workdir, cwd, id);
                spec.bag = bag;
                spec.creator_token = caller.as_ref().and_then(Token::creator_token);
                if let Some(name) = rig.name.as_deref() {
                    if name.trim().is_empty() {
                        return Err(invalid_params("_meta.rig.name is empty"));
                    }
                    spec.name = Some(name.to_string());
                }
                // An editor's `session/new` must not wait for an image pull or
                // a build. The record exists as `creating` right away; the first
                // prompt waits for it to settle, and the paths arrive as a
                // `_rig/session_fs` notification once they exist.
                let mut record = registry
                    .begin_create(&mut spec)
                    .map_err(|err| internal_error(err.message))?;
                let id = record.id.clone();
                if let Some(adopted) = adopt_acp_creator(&registry, &new_scope, &id)? {
                    record = adopted;
                }
                let registry_for_create = registry.clone();
                tokio::spawn(async move {
                    registry_for_create.run_create(spec).await;
                });
                responder.respond(session_answer(
                    json!({"sessionId": id}),
                    &registry,
                    &record,
                    caller.as_ref(),
                ))?;
                let watcher = cx.clone();
                cx.spawn(async move {
                    watch_session_fs(registry, watcher, id, caller).await;
                    Ok::<(), agent_client_protocol::Error>(())
                })?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: SetConfigOption, responder, cx| {
                if req.config_id != MODEL_CONFIG_ID {
                    return Err(invalid_params(format!(
                        "unknown config option {}; this agent offers only {MODEL_CONFIG_ID}",
                        req.config_id
                    )));
                }
                let Some(value) = req.value.as_str() else {
                    return Err(invalid_params(format!(
                        "{MODEL_CONFIG_ID} takes an agent name, not {}",
                        req.value
                    )));
                };
                let registry = config_registry.clone();
                let session = authorized_session(&config_scope, &registry, &req.session_id)?;
                let caller = caller_of(&config_scope);
                let record = apply_model(
                    &registry,
                    &config_tokens,
                    &cx,
                    session,
                    value,
                    caller.clone(),
                )
                .await?;
                responder.respond(json!({
                    "configOptions": config_options_json(&session_choices(
                        &registry,
                        &record,
                        caller.as_ref(),
                    )),
                }))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: SetModel, responder, cx| {
                let registry = model_registry.clone();
                let session = authorized_session(&model_scope, &registry, &req.session_id)?;
                let caller = caller_of(&model_scope);
                apply_model(
                    &registry,
                    &model_tokens,
                    &cx,
                    session,
                    &req.model_id,
                    caller,
                )
                .await?;
                responder.respond(json!({}))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_req: ListAgents, responder, _cx| {
                allowed_session(&agents_scope)?;
                let registry = agents_registry.clone();
                let caller = caller_of(&agents_scope);
                let agents: Vec<Value> = catalog_for(&registry, caller.as_ref())
                    .into_iter()
                    .map(|agent| {
                        let models = registry.agent_models(&agent.value);
                        json!({
                            "value": agent.value,
                            "name": agent.name,
                            "models": models,
                        })
                    })
                    .collect();
                responder.respond(json!({ "agents": agents }))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: CancelTurn, responder, _cx| {
                let session =
                    authorized_session(&cancel_turn_scope, &cancel_turn_registry, &req.session_id)?;
                let cancelled = cancel_turn_registry
                    .bridge()
                    .cancel_turn(&session.id, &req.turn_id);
                responder.respond(json!({ "cancelled": cancelled }))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_req: FollowTurns, responder, cx: ConnectionTo<Client>| {
                allowed_session(&follow_scope)?;
                let mut events = follow_registry.bridge().turn_events();
                let running: Vec<Value> = follow_registry
                    .list()
                    .map_err(|err| internal_error(err.message))?
                    .iter()
                    .filter(|record| {
                        authorized_session(
                            &follow_scope,
                            &follow_registry,
                            &SessionId::from(record.id.clone()),
                        )
                        .is_ok()
                    })
                    .filter_map(|record| {
                        let turn = follow_registry.bridge().active_turn(&record.id)?;
                        Some(json!({"sessionId": record.id, "turnId": turn}))
                    })
                    .collect();
                responder.respond(json!({ "running": running }))?;
                let relay = cx.clone();
                let registry = follow_registry.clone();
                let scope = follow_scope.clone();
                cx.spawn(async move {
                    loop {
                        tokio::select! {
                            _ = relay.incoming_closed() => break,
                            event = events.recv() => match event {
                                Ok(event) => {
                                    let id = SessionId::from(event.session_id.clone());
                                    if authorized_session(&scope, &registry, &id).is_ok() {
                                        send_ext(&relay, "_rig/turn", turn_event_json(&event));
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => {}
                                Err(broadcast::error::RecvError::Closed) => break,
                            },
                        }
                    }
                    Ok::<(), agent_client_protocol::Error>(())
                })
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: CloseSessionRequest, responder, _cx| {
                let registry = close_registry.clone();
                let requested = req.session_id.clone();
                let session = authorized_session(&close_scope, &registry, &requested)?;
                // This connection stops following the session either way.
                let relay = close_live
                    .lock()
                    .expect("acp live sessions")
                    .remove(&session.id);
                if let Some(relay) = relay {
                    relay.end();
                }
                // A client that opened a session someone else started (a
                // trigger, the API, another editor) lets go of it, and its
                // work goes on. The one that created it is done with it:
                // closing stops the processes and keeps the session loadable.
                let created_by = session.acp.as_ref().and_then(|acp| acp.created_by.clone());
                if created_by.is_some() && created_by == creator_of(&close_scope) {
                    registry
                        .stop(&session.id)
                        .await
                        .map_err(|err| internal_error(err.message))?;
                }
                responder.respond(CloseSessionResponse::new())?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |LoadSession(req): LoadSession, responder, cx| {
                let registry = load_registry.clone();
                let requested = req.session_id.clone();
                let mut session = authorized_session(&load_scope, &registry, &requested)?;
                let caller = caller_of(&load_scope);
                reseal(&registry, &load_tokens, caller.as_ref(), &session);
                let id = session.id.clone();
                // A recycled session lost its home, not its thread: start it
                // over under the same id and say so once.
                // An editor reopens a thread long after the session settled.
                // Attaching to a dead session would answer prompts into
                // nothing, so bring it back first, unless the client only
                // reads until it prompts.
                let resume = rig_meta(&req.meta)?.resume.unwrap_or(true);
                let renewed = resume && session.status == SessionStatus::Recycled;
                if resume {
                    session = bring_back(&registry, session).await?;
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
                if renewed {
                    if let Some(notice) = expired_notice(&requested) {
                        let _ = cx.send_notification(notice);
                    }
                }
                let mut answer =
                    serde_json::to_value(LoadSessionResponse::new().meta(rig_fs_meta(&session)))
                        .unwrap_or_else(|_| json!({}));
                answer["_meta"]["rig"]["activeTurn"] = json!(bridge.active_turn(&id));
                responder.respond(session_answer(answer, &registry, &session, caller.as_ref()))?;
                if renewed {
                    // Like `session/new`: the fresh home's paths arrive once
                    // the create settles.
                    let watcher = cx.clone();
                    let watch_registry = registry.clone();
                    let watch_id = id.clone();
                    let watch_caller = caller.clone();
                    cx.spawn(async move {
                        watch_session_fs(watch_registry, watcher, watch_id, watch_caller).await;
                        Ok::<(), agent_client_protocol::Error>(())
                    })?;
                }

                // A browser refresh drops the connection mid-turn. Without a
                // relay the new connection only sees the replay snapshot and
                // never the chunks the running turn keeps producing, because
                // those go to the connection that sent the prompt. Follow the
                // session until this connection closes so a reloaded page
                // streams again.
                let (barrier, barriers) = mpsc::unbounded_channel();
                let first_attach = {
                    let mut live = load_live.lock().expect("acp live sessions");
                    let first = !live.contains_key(&id);
                    if first {
                        live.insert(id, RelayBarrier(barrier));
                    }
                    first
                };
                if first_attach {
                    let relay = cx.clone();
                    // The transcript keeps the client's own session id, which
                    // may be the name it pinned.
                    let session_id = requested;
                    cx.spawn(async move {
                        relay_session_updates(relay, session_id, updates, barriers).await
                    })?;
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
                // A session token lists its own session only, and a connection
                // that has not authorized yet lists nothing.
                let allowed = allowed_session(&list_scope)?;
                let caller = caller_of(&list_scope);
                let sessions: Vec<SessionRecord> = list_registry
                    .list()
                    .map_err(|err| internal_error(err.message))?
                    .into_iter()
                    .filter(|record| allowed.as_ref().is_none_or(|id| record.id == *id))
                    .filter(|record| caller.as_ref().is_none_or(|token| reaches(token, record)))
                    .collect();
                let usage = list_registry
                    .session_usage()
                    .map_err(|err| internal_error(err.message))?;
                responder.respond(ListSessionsResponse::new(list_infos(
                    sessions,
                    &usage,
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
                let caller = caller_of(&prompt_scope);
                reseal(&registry, &prompt_tokens, caller.as_ref(), &session);
                // ADR rule: a session never falls back to a default agent. The
                // first prompt needs the one the client picked.
                if session.status == SessionStatus::Unbound {
                    return Err(invalid_params(format!(
                        "session {} has no agent yet; pick one in the model picker ({})",
                        session.id,
                        rig_runtime_core::acp_catalog::describe(&catalog_for(
                            &registry,
                            caller.as_ref()
                        ))
                    )));
                }
                // A client that loaded with `resume: false` may prompt a session
                // no turn can wake by itself.
                let session = if session.status.is_resumable() {
                    session
                } else {
                    bring_back(&registry, session).await?
                };
                let prompt = prompt_text(&req);
                let turn_id = rig_meta(&req.meta)?
                    .turn_id
                    .unwrap_or_else(uuid::Uuid::new_v4)
                    .to_string();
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

/// The `model` option a session offers, as plain values.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelChoices {
    /// The picked value; empty while the session is unbound, which is not one
    /// of the options, so a client applies whatever its user picked.
    current: String,
    /// `(value, name)` in picker order.
    options: Vec<(String, String)>,
}

/// What a session's `model` option offers.
///
/// A session created without an agent offers the catalog; one created with an
/// agent (`rig acp --agent`) offers only that agent. Each agent is followed by
/// `<agent> · <model>` for every model its harness reports.
fn model_choices(
    record: &SessionRecord,
    catalog: &[CatalogAgent],
    models_of: &dyn Fn(&str) -> Vec<HarnessModel>,
) -> ModelChoices {
    let unbound = record.status == SessionStatus::Unbound;
    let selectable = unbound || record.acp.as_ref().is_some_and(|acp| acp.selectable);
    let mut agents: Vec<CatalogAgent> = if selectable {
        catalog.to_vec()
    } else {
        Vec::new()
    };
    if !unbound && !agents.iter().any(|agent| agent.value == record.agent) {
        let name = catalog
            .iter()
            .find(|agent| same_agent(&agent.value, &record.agent))
            .map(|agent| agent.name.clone())
            .unwrap_or_else(|| record.agent.clone());
        agents.insert(
            0,
            CatalogAgent {
                value: record.agent.clone(),
                name,
            },
        );
    }
    let mut options = Vec::new();
    for agent in &agents {
        options.push((agent.value.clone(), agent.name.clone()));
        for model in models_of(&agent.value) {
            options.push((
                composite(&agent.value, &model.id),
                composite(&agent.name, &model.name),
            ));
        }
    }
    let current = if unbound {
        String::new()
    } else {
        match record
            .acp
            .as_ref()
            .and_then(|acp| acp.inner_model.as_deref())
        {
            Some(model) => composite(&record.agent, model),
            None => record.agent.clone(),
        }
    };
    if !current.is_empty() && !options.iter().any(|(value, _)| *value == current) {
        options.push((current.clone(), current.clone()));
    }
    ModelChoices { current, options }
}

/// [`model_choices`] with the runner's catalog and what harnesses reported. The
/// session's own harness, when it is connected, is the freshest source for its
/// agent.
///
/// A caller limited to some agents is offered only those (the session's own
/// agent is always shown, as the current value).
fn session_choices(
    registry: &SessionRegistry,
    record: &SessionRecord,
    caller: Option<&Token>,
) -> ModelChoices {
    let live = rig_runtime_core::session_services::get_acp_work(&record.id)
        .and_then(|client| client.models());
    let models_of = |agent: &str| -> Vec<HarnessModel> {
        if agent == record.agent {
            if let Some(live) = &live {
                return live.models.clone();
            }
        }
        registry.agent_models(agent)
    };
    model_choices(record, &catalog_for(registry, caller), &models_of)
}

/// The ACP `configOptions` for a session: one `model` select.
fn config_options_json(choices: &ModelChoices) -> Value {
    let options: Vec<Value> = choices
        .options
        .iter()
        .map(|(value, name)| json!({"value": value, "name": name}))
        .collect();
    json!([{
        "id": MODEL_CONFIG_ID,
        "name": "Agent",
        "description": "The rig agent this thread runs, and its harness model. \
                        The agent is fixed once the thread has run a turn.",
        "category": "model",
        "type": "select",
        "currentValue": choices.current,
        "options": options,
    }])
}

/// The same choices as `SessionModelState`, for clients that read `models`.
fn model_state_json(choices: &ModelChoices) -> Value {
    let models: Vec<Value> = choices
        .options
        .iter()
        .map(|(value, name)| json!({"modelId": value, "name": name}))
        .collect();
    json!({"currentModelId": choices.current, "availableModels": models})
}

/// A `session/new` or `session/load` answer with the session's model choices.
fn session_answer(
    mut answer: Value,
    registry: &SessionRegistry,
    record: &SessionRecord,
    caller: Option<&Token>,
) -> Value {
    let choices = session_choices(registry, record, caller);
    if let Some(object) = answer.as_object_mut() {
        object.insert("configOptions".to_string(), config_options_json(&choices));
        object.insert("models".to_string(), model_state_json(&choices));
    }
    answer
}

/// What a `model` pick does to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelChange {
    /// Give the session this agent (first bind, or a rebind before any turn).
    Bind {
        agent: String,
        inner: Option<String>,
    },
    /// Same agent: only the harness model changes (`None`: the bare agent).
    Inner(Option<String>),
}

/// The pick with its agent replaced by the one the catalog offers in its place
/// now ([`SessionRegistry::replacement_agent`]). An editor sends the value it
/// remembered; one that is still offered stays as it is.
fn current_value(
    value: &str,
    choices: &ModelChoices,
    replacement: impl Fn(&str) -> Option<String>,
) -> String {
    let (agent, inner) = split_model_value(value);
    if choices.options.iter().any(|(offered, _)| offered == agent) {
        return value.to_string();
    }
    match (replacement(agent), inner) {
        (Some(current), Some(model)) => composite(&current, model),
        (Some(current), None) => current,
        (None, _) => value.to_string(),
    }
}

/// Decide what a picked `value` means for a session.
///
/// | Session | `A` | `A · m` |
/// |---|---|---|
/// | unbound | bind A | bind A, forward m |
/// | bound to A | harness back to its own model | forward m |
/// | bound to B, no turn yet | rebind to A | rebind to A, forward m |
/// | bound to B, after a turn | refused | refused |
///
/// A session created with an agent offers no other, so another one is refused
/// whether or not it has run.
fn plan_model_change(
    record: &SessionRecord,
    locked: bool,
    value: &str,
    choices: &ModelChoices,
) -> Result<ModelChange, agent_client_protocol::Error> {
    let (agent, inner) = split_model_value(value);
    if agent.is_empty() {
        return Err(invalid_params(format!(
            "{MODEL_CONFIG_ID} needs an agent name"
        )));
    }
    let inner = inner.map(str::to_string);
    if record.status != SessionStatus::Unbound && same_agent(&record.agent, agent) {
        return Ok(ModelChange::Inner(inner));
    }
    let selectable = record.status == SessionStatus::Unbound
        || record.acp.as_ref().is_some_and(|acp| acp.selectable);
    if !selectable || locked {
        return Err(invalid_params(format!(
            "This thread runs {}. Start a new thread to use {agent}.",
            record.agent
        )));
    }
    if !choices.options.iter().any(|(offered, _)| offered == agent) {
        let offered: Vec<&str> = choices
            .options
            .iter()
            .map(|(value, _)| value.as_str())
            .filter(|value| split_model_value(value).1.is_none())
            .collect();
        return Err(invalid_params(format!(
            "{agent} is not an agent on this runner; offered: {}",
            offered.join(", ")
        )));
    }
    Ok(ModelChange::Bind {
        agent: agent.to_string(),
        inner,
    })
}

/// Apply a `model` pick to a session and return the updated record.
///
/// A bind answers before the create runs, like `session/new` with an agent:
/// the first prompt waits for it, and the paths follow as `_rig/session_fs`.
///
/// A caller's `agents` claim holds here as it does at `POST /v1/sessions`, and
/// its bag is resealed onto the session before the create reads it.
async fn apply_model(
    registry: &Arc<SessionRegistry>,
    tokens: &TokenStore,
    cx: &ConnectionTo<Client>,
    session: SessionRecord,
    value: &str,
    caller: Option<Token>,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    let choices = session_choices(registry, &session, caller.as_ref());
    let locked = session.status != SessionStatus::Unbound && registry.has_run_a_turn(&session.id);
    let value = current_value(value, &choices, |agent| registry.replacement_agent(agent));
    match plan_model_change(&session, locked, &value, &choices)? {
        ModelChange::Bind { agent, inner } => {
            if let Some(token) = &caller {
                if !token.admits_agent(&agent) {
                    return Err(invalid_params(format!(
                        "this token cannot create {agent} sessions"
                    )));
                }
            }
            reseal(registry, tokens, caller.as_ref(), &session);
            let record = registry
                .bind_agent(&session.id, &agent, inner)
                .await
                .map_err(|err| internal_error(err.message))?;
            let watcher = cx.clone();
            let watch_registry = registry.clone();
            let id = record.id.clone();
            cx.spawn(async move {
                watch_session_fs(watch_registry, watcher, id, caller).await;
                Ok::<(), agent_client_protocol::Error>(())
            })?;
            Ok(record)
        }
        // A harness that refuses the model answers with invalid params, which
        // an editor reads as "the agent did not accept the model".
        ModelChange::Inner(inner) => registry
            .set_inner_model(&session.id, inner)
            .await
            .map_err(|err| invalid_params(err.message)),
    }
}

/// What a client sees, once, when it loads a session that was recycled.
const EXPIRED_NOTICE: &str = "The previous session expired. This thread continues in a fresh \
     session; earlier tool state is gone, the files are unchanged.";

/// Start a session that is not live again: a recycled one over under the same
/// id, any other from where it stopped. An unbound session has nothing to
/// bring back, it waits for its agent.
async fn bring_back(
    registry: &Arc<SessionRegistry>,
    session: SessionRecord,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    match session.status {
        SessionStatus::Recycled => renew_recycled(registry, &session.id).await,
        SessionStatus::Unbound => Ok(session),
        status if status.is_live() => Ok(session),
        _ => registry.resume(&session.id).await.map_err(|err| {
            internal_error(format!(
                "cannot resume session {}: {}",
                session.id, err.message
            ))
        }),
    }
}

/// Start a recycled session over under its own id and begin its create in the
/// background, as `session/new` does. The first prompt waits for it to settle.
async fn renew_recycled(
    registry: &Arc<SessionRegistry>,
    id: &str,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    let (record, spec) = registry
        .renew_recycled(id)
        .await
        .map_err(|err| internal_error(format!("cannot restart session {id}: {}", err.message)))?;
    let create = registry.clone();
    tokio::spawn(async move {
        create.run_create(spec).await;
    });
    Ok(record)
}

/// The one agent message that tells the client its session started over.
fn expired_notice(session_id: &SessionId) -> Option<SessionNotification> {
    notification_for(
        session_id,
        &json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": EXPIRED_NOTICE },
        }),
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
async fn watch_session_fs(
    registry: Arc<SessionRegistry>,
    cx: ConnectionTo<Client>,
    id: String,
    caller: Option<Token>,
) {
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
        // The harness reported its models while the session started; offer
        // them as `<agent> · <model>` without waiting for another request.
        let choices = session_choices(&registry, &record, caller.as_ref());
        let update = json!({
            "sessionUpdate": "config_option_update",
            "configOptions": config_options_json(&choices),
        });
        if let Some(notification) = notification_for(&SessionId::from(id.clone()), &update) {
            let _ = cx.send_notification(notification);
        }
        return;
    }
}

/// Where a `session/new` puts the files: the workdir and the guest path.
///
/// `cwd` is the guest workdir, because that is where the client has the
/// project; the host side is the same path on a runtime that shares the
/// machine, or whatever `_meta.rig.workdir` names. Checked at `session/new`
/// whether or not an agent comes with it, so a mistake fails there instead of
/// at the first turn.
///
/// A home mapping (`mapped`, [`home_mapping`]) puts the files in the home
/// session's worktree. Who may ask for any other `host` workdir is the
/// caller's check (`session_ns::host_workdir_refusal`).
fn session_target(
    req: &NewSessionRequest,
    rig: &RigMeta,
    mapped: Option<&MappedWorkdir>,
) -> Result<(Option<WorkdirSpec>, String), agent_client_protocol::Error> {
    if let Some(mapped) = mapped {
        let workdir = WorkdirSpec::Host {
            path: mapped.host_path.clone(),
        };
        return Ok((Some(workdir), req.cwd.to_string_lossy().into_owned()));
    }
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
    Ok((workdir, cwd))
}

/// The session a `session/new` with an agent creates.
fn new_session_spec(
    agent: String,
    backend: String,
    workdir: Option<WorkdirSpec>,
    cwd: String,
    id: String,
) -> SessionSpec {
    SessionSpec {
        id,
        name: None,
        agent,
        backend,
        work: None,
        workdir,
        guest_workdir: Some(cwd),
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag: None,
        creator_token: None,
        trigger_key: None,
    }
}

/// The `session/list` view: live and settled sessions for one editor project.
/// A session that reported its tokens carries them in `_meta.rig`: `usage`
/// (`used`, `size` and the last turn's `breakdown`) and `lastRequestAt`.
fn list_infos(
    sessions: Vec<SessionRecord>,
    usage: &HashMap<String, SessionUsage>,
    cwd: Option<&str>,
    agent: Option<&str>,
) -> Vec<SessionInfo> {
    let mut infos = Vec::new();
    for session in sessions {
        // An unbound session is an editor's probe or a thread that never
        // picked an agent: nothing to list.
        if matches!(
            session.status,
            SessionStatus::Recycled | SessionStatus::Unbound
        ) {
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
        if let Some(report) = usage.get(&session.id) {
            let mut meta = Meta::new();
            meta.insert(
                "rig".to_string(),
                json!({"usage": report.usage, "lastRequestAt": report.last_request_at}),
            );
            info.meta = Some(meta);
        }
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
    /// The session's name, as `POST /v1/sessions` takes it. Names are unique
    /// on the runner, so a taken one fails `session/new`; a client that
    /// shares one session between processes (the memory layer's `ask`)
    /// creates by name and looks the session up with `session/list`, whose
    /// `title` is the name. Without it the runner allocates one.
    name: Option<String>,
    /// On `session/load`: `false` attaches to a session without starting it
    /// (or starting a recycled one over). A prompt does that when it comes.
    resume: Option<bool>,
    /// On `session/prompt`: the turn's id, a UUID the client picked, so it
    /// recognizes its own turn from the first event. Without it the runtime
    /// picks one.
    turn_id: Option<uuid::Uuid>,
}

fn rig_meta(meta: &Option<Meta>) -> Result<RigMeta, agent_client_protocol::Error> {
    let Some(value) = meta.as_ref().and_then(|meta| meta.get("rig")) else {
        return Ok(RigMeta::default());
    };
    serde_json::from_value(value.clone())
        .map_err(|err| invalid_params(format!("invalid _meta.rig: {err}")))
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

/// The sessions a connection follows, each with the way to wait for its relay.
type LiveSessions = Arc<Mutex<HashMap<String, RelayBarrier>>>;

/// A relay forwards on its own task, so a turn's last updates could go out
/// behind the prompt's answer, where a client no longer expects them.
#[derive(Clone)]
struct RelayBarrier(mpsc::UnboundedSender<RelayRequest>);

/// What a connection asks of the relay it runs for one session.
enum RelayRequest {
    /// Answer once every update pushed so far is out.
    CatchUp(oneshot::Sender<()>),
    /// The client closed the session: forward nothing more.
    End,
}

impl RelayBarrier {
    /// Wait until the relay sent every update pushed before this call, or ended.
    async fn caught_up(&self) {
        let (done, wait) = oneshot::channel();
        if self.0.send(RelayRequest::CatchUp(done)).is_ok() {
            let _ = wait.await;
        }
    }

    /// End the relay. A turn that still holds this barrier waits for nothing.
    fn end(&self) {
        let _ = self.0.send(RelayRequest::End);
    }
}

/// Forward every update for one session to a connection that attached to it.
///
/// The prompt that is still running after a page reload sends its chunks to the
/// connection that started it. This relay is what lets the reloaded connection
/// see those chunks, and any later turn on the session, until it closes or the
/// client closes the session.
async fn relay_session_updates(
    cx: ConnectionTo<Client>,
    session_id: SessionId,
    mut updates: broadcast::Receiver<Value>,
    mut barriers: mpsc::UnboundedReceiver<RelayRequest>,
) -> Result<(), agent_client_protocol::Error> {
    let send = |update: &Value| {
        if let Some(event) = turn_event(session_id.0.as_ref(), update) {
            send_ext(&cx, "_rig/turn", turn_event_json(&event));
            return Ok(());
        }
        match notification_for(&session_id, update) {
            Some(notification) => cx.send_notification(notification),
            None => Ok(()),
        }
    };
    loop {
        tokio::select! {
            _ = cx.incoming_closed() => break,
            received = updates.recv() => match received {
                Ok(update) => {
                    if send(&update).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            Some(request) = barriers.recv() => {
                let RelayRequest::CatchUp(done) = request else {
                    break;
                };
                loop {
                    match updates.try_recv() {
                        Ok(update) => {
                            let _ = send(&update);
                        }
                        Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                        Err(_) => break,
                    }
                }
                let _ = done.send(());
            }
        }
    }
    Ok(())
}

/// A `_rig/turn` notification's parameters. `stopReason` is there once the
/// turn ended.
fn turn_event_json(event: &TurnEvent) -> Value {
    json!({
        "sessionId": event.session_id,
        "turnId": event.turn_id,
        "state": if event.stop_reason.is_some() { "ended" } else { "running" },
        "stopReason": event.stop_reason,
    })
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
    // Git runs on the workdir by path; a home mapping's is the home's to
    // change, and T3 shows its own worktree's status.
    if fs.is_home_mapped() {
        return;
    }
    let workdir = std::path::Path::new(&fs.workdir_host_path);
    let user = rig_runtime_core::session_ns::session_identity(fs)
        .ok()
        .flatten();
    if let Ok(status) = session_git::git_status(workdir, user) {
        send_ext(
            cx,
            "_rig/git_status",
            json!({"sessionId": session.id, "status": status}),
        );
    }
    if let Ok(diff) = session_git::git_diff(workdir, user, None) {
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
    live_sessions: LiveSessions,
) -> Result<(), agent_client_protocol::Error> {
    // The runtime keys turns, transcripts, and cancellations by the session's
    // id. Notifications carry whatever id the client speaks, which may be the
    // name it pinned.
    let session_id = session.id.clone();
    let bridge = registry.bridge().clone();
    // A connection that loaded this session already forwards every update
    // through its relay; sending here too would duplicate each chunk.
    let relay = live_sessions
        .lock()
        .expect("acp live sessions")
        .get(&session_id)
        .cloned();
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
        if relay.is_some() {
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
        Done(Box<HarnessRunResult>),
        Cancelled,
    }
    let outcome = loop {
        tokio::select! {
            result = &mut turn => break Outcome::Done(Box::new(result)),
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
        bridge.end_turn(&session_id, "cancelled");
    }

    // Drain updates that landed between the last select and the turn settling.
    while updates_open {
        match updates.try_recv() {
            Ok(update) => send_update(update),
            Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => updates_open = false,
        }
    }
    if let Some(relay) = &relay {
        relay.caught_up().await;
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
    use crate::router;
    use crate::test_support::{
        acp_answer, acp_post, call, delete, mint_jwt, put, seed_session_as, test_state,
    };
    use agent_client_protocol::{Channel, JsonRpcMessage, RawJsonRpcMessage, TransportFrame};
    use axum::body::Body;
    use axum::http::header;
    use axum::http::header::HeaderValue;
    use axum::http::Request;
    use axum::http::StatusCode;
    use futures_util::StreamExt as _;
    use rig_core::session_wire::SessionWork;
    use rig_runtime_core::acp::AcpBridge;
    use rig_runtime_core::session_logs::SessionLogStore;
    use rig_runtime_core::session_turn::enqueue_session_turn;
    use rig_runtime_core::store::SessionStore;
    use serde_json::json;
    use tower::ServiceExt;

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
        NewSessionRequest::new(std::path::PathBuf::from(cwd))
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
    fn session_new_without_an_agent_still_checks_where_the_files_go() {
        // An unbound session starts nothing, but a cwd it could never bind
        // fails at `session/new`, not when the agent is picked.
        let err = session_target(&new_request("/home/dev/missing"), &RigMeta::default(), None)
            .expect_err("missing cwd");
        assert!(format!("{err:?}").contains("_meta.rig.workdir"));
    }

    #[test]
    fn session_new_maps_cwd_to_the_guest_workdir() {
        // Not `tempfile`: /tmp is reserved inside the sandbox (it is a tmpfs),
        // so a project there is refused by design.
        let home = rig_core::core::env::var("HOME").expect("HOME");
        let cwd =
            std::path::Path::new(&home).join(format!("rig-acp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).expect("project dir");
        let (workdir, guest) = session_target(
            &new_request(&cwd.to_string_lossy()),
            &RigMeta::default(),
            None,
        )
        .expect("target");
        let spec = new_session_spec(
            "deepwriter".to_string(),
            "nix".to_string(),
            workdir,
            guest,
            "s1".to_string(),
        );
        assert_eq!(spec.agent, "deepwriter");
        assert_eq!(
            spec.guest_workdir.as_deref(),
            Some(cwd.to_string_lossy().as_ref())
        );
        match spec.workdir {
            Some(WorkdirSpec::Host { path }) => assert_eq!(path, cwd.to_string_lossy()),
            other => panic!("expected a host workdir, got {other:?}"),
        }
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
            name: None,
            ..Default::default()
        };
        let (workdir, guest) =
            session_target(&new_request("/home/dev/project"), &rig, None).expect("target");
        assert_eq!(guest, "/home/dev/project");
        assert!(matches!(workdir, Some(WorkdirSpec::Persistent { .. })));
    }

    #[test]
    fn session_new_refuses_a_guest_path_the_sandbox_needs() {
        let err = session_target(&new_request("/etc"), &RigMeta::default(), None)
            .expect_err("reserved path");
        assert!(format!("{err:?}").contains("guest workdir"));
    }

    #[test]
    fn a_home_mapping_binds_the_home_worktree_at_the_cwd() {
        let mapped = MappedWorkdir {
            home_session: "h1".to_string(),
            host_path: "/data/sessions/h1/home/.t3/worktrees/p/t1".to_string(),
        };
        let (workdir, guest) = session_target(
            &new_request("/home/agent/.t3/worktrees/p/t1"),
            &RigMeta::default(),
            Some(&mapped),
        )
        .expect("mapped");
        assert_eq!(guest, "/home/agent/.t3/worktrees/p/t1");
        assert_eq!(
            workdir,
            Some(WorkdirSpec::Host {
                path: mapped.host_path.clone()
            })
        );
        // Without the mapping the same cwd is the agent home, refused.
        let err = session_target(
            &new_request("/home/agent/.t3/worktrees/p/t1"),
            &RigMeta::default(),
            None,
        )
        .expect_err("inside the home");
        assert!(format!("{err:?}").contains("agent home"), "{err:?}");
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

        let none = HashMap::new();
        let all = list_infos(sessions.clone(), &none, None, None);
        assert_eq!(all.len(), 4, "recycled sessions are hidden");

        let project = list_infos(sessions.clone(), &none, Some("/home/dev/one"), None);
        let ids: Vec<String> = project.iter().map(|i| i.session_id.to_string()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);

        let mine = list_infos(
            sessions.clone(),
            &none,
            Some("/home/dev/one"),
            Some("deepwriter"),
        );
        let ids: Vec<String> = mine.iter().map(|i| i.session_id.to_string()).collect();
        assert_eq!(ids, vec!["a", "b"], "the image ref matches the bare name");

        let stopped = list_infos(sessions, &none, None, Some("slack-agent"));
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
        let dir = crate::test_support::tempdir().expect("tempdir");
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
            let (_barrier, barriers) = mpsc::unbounded_channel();
            relay_session_updates(cx, SessionId::from("s1"), updates, barriers).await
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

    #[tokio::test]
    async fn a_relayed_turns_last_updates_go_out_before_its_answer() {
        let (transport, mut peer) = Channel::duplex();
        let bridge = AcpBridge::new(SessionLogStore::new(1024));
        let updates = bridge.subscribe("s1");
        let chunk = |text: String| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            })
        };
        let connection = tokio::spawn(Agent.builder().connect_with(transport, async move |cx| {
            let (barrier, barriers) = mpsc::unbounded_channel();
            let barrier = RelayBarrier(barrier);
            let id = SessionId::from("s1");
            let relay = relay_session_updates(cx.clone(), id.clone(), updates, barriers);
            // What a turn does as it ends: its last updates, then the answer.
            let turn = async {
                for n in 0..3 {
                    bridge.push_update("s1", chunk(format!("update {n}")));
                }
                barrier.caught_up().await;
                let answer = notification_for(&id, &chunk("answer".into())).expect("an update");
                cx.send_notification(answer)
            };
            let (_, sent) = tokio::join!(relay, turn);
            sent
        }));

        let mut texts = Vec::new();
        while texts.len() < 4 {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), peer.rx.next())
                .await
                .expect("a frame in time")
                .expect("a transport frame");
            let TransportFrame::Single(message) = frame else {
                panic!("expected one message, got {frame:?}");
            };
            let message = serde_json::to_value(&message).expect("json");
            texts.push(frame_text(&message).expect("chunk text").to_string());
        }
        assert_eq!(texts, ["update 0", "update 1", "update 2", "answer"]);

        drop(peer);
        let _ = connection.await;

        // A relay that ended with its connection holds up no turn.
        let (barrier, barriers) = mpsc::unbounded_channel();
        drop(barriers);
        RelayBarrier(barrier).caught_up().await;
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
        let dir = crate::test_support::tempdir().expect("tempdir");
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

    fn catalog(values: &[&str]) -> Vec<CatalogAgent> {
        values
            .iter()
            .map(|value| CatalogAgent {
                value: value.to_string(),
                name: value.to_string(),
            })
            .collect()
    }

    fn models(ids: &[&str]) -> Vec<HarnessModel> {
        ids.iter()
            .map(|id| HarnessModel {
                id: id.to_string(),
                name: id.to_uppercase(),
            })
            .collect()
    }

    fn unbound_record() -> SessionRecord {
        let mut record = SessionRecord::new(
            "s1".into(),
            None,
            String::new(),
            "nix".into(),
            "2026-12-19T00:00:00.000Z".into(),
        );
        record.status = SessionStatus::Unbound;
        record.acp = Some(rig_runtime_core::session::AcpBinding {
            selectable: true,
            ..Default::default()
        });
        record
    }

    fn bound_record(agent: &str, selectable: bool, inner: Option<&str>) -> SessionRecord {
        let mut record = unbound_record();
        record.agent = agent.to_string();
        record.status = SessionStatus::Idle;
        record.acp = Some(rig_runtime_core::session::AcpBinding {
            selectable,
            inner_model: inner.map(str::to_string),
            ..Default::default()
        });
        record
    }

    fn values(choices: &ModelChoices) -> Vec<&str> {
        choices
            .options
            .iter()
            .map(|(value, _)| value.as_str())
            .collect()
    }

    #[test]
    fn an_unbound_session_offers_the_catalog_with_harness_models() {
        let opencode = |agent: &str| {
            if agent == "wito-opencode" {
                models(&["deepseek-v4"])
            } else {
                Vec::new()
            }
        };
        let choices = model_choices(
            &unbound_record(),
            &catalog(&["wito-opencode", "deepwriter"]),
            &opencode,
        );
        assert_eq!(
            values(&choices),
            vec!["wito-opencode", "wito-opencode · deepseek-v4", "deepwriter"]
        );
        assert_eq!(choices.options[1].1, "wito-opencode · DEEPSEEK-V4");
        assert_eq!(
            choices.current, "",
            "no current value: an editor then sends the user's pick instead of skipping it"
        );
        let options = config_options_json(&choices);
        assert_eq!(options[0]["id"], json!("model"));
        assert_eq!(options[0]["category"], json!("model"));
        assert_eq!(options[0]["type"], json!("select"));
        let state = model_state_json(&choices);
        assert_eq!(
            state["availableModels"][1]["modelId"],
            json!("wito-opencode · deepseek-v4")
        );
    }

    #[test]
    fn a_remembered_pick_follows_the_agent_that_replaced_it() {
        let none = |_: &str| Vec::new();
        let (old, new) = (
            "https://r.test/agents/dev@latest",
            "https://r.test/agents/dev/tags/latest",
        );
        let replacement = |agent: &str| (agent == old).then(|| new.to_string());
        let choices = model_choices(&unbound_record(), &catalog(&[new]), &none);
        let pick = |value: &str| current_value(value, &choices, replacement);
        assert_eq!(pick(old), new);
        assert_eq!(pick(&format!("{old} · m")), format!("{new} · m"));
        assert_eq!(pick(new), new);
        assert_eq!(pick("ghost"), "ghost");
        // A thread that already runs the old ref keeps it.
        let thread = bound_record(old, true, None);
        let choices = model_choices(&thread, &catalog(&[new]), &none);
        assert_eq!(current_value(old, &choices, replacement), old);
    }

    #[test]
    fn a_bound_session_reports_its_agent_and_inner_model() {
        let none = |_: &str| Vec::new();
        let record = bound_record("deepwriter", true, Some("large"));
        let choices = model_choices(&record, &catalog(&["echo", "deepwriter"]), &none);
        assert_eq!(choices.current, "deepwriter · large");
        assert!(
            values(&choices).contains(&"deepwriter · large"),
            "the current value is always offered"
        );
        assert!(
            values(&choices).contains(&"echo"),
            "the catalog stays offered"
        );
    }

    #[test]
    fn an_agent_pinned_at_session_new_offers_only_itself() {
        let none = |_: &str| Vec::new();
        let mut record = bound_record("repo.example/echo:latest", false, None);
        record.acp = None;
        let choices = model_choices(&record, &catalog(&["echo", "deepwriter"]), &none);
        assert_eq!(values(&choices), vec!["repo.example/echo:latest"]);
        assert_eq!(choices.options[0].1, "echo", "named like its catalog entry");
    }

    #[test]
    fn model_picks_follow_the_binding_table() {
        let none = |_: &str| Vec::new();
        let catalog = catalog(&["echo", "deepwriter"]);

        let record = unbound_record();
        let choices = model_choices(&record, &catalog, &none);
        assert_eq!(
            plan_model_change(&record, false, "echo · small", &choices).unwrap(),
            ModelChange::Bind {
                agent: "echo".into(),
                inner: Some("small".into())
            }
        );
        let err = plan_model_change(&record, false, "nope", &choices).unwrap_err();
        assert_eq!(i32::from(err.code), -32602);
        assert!(err.message.contains("not an agent"), "{}", err.message);

        let record = bound_record("echo", true, None);
        let choices = model_choices(&record, &catalog, &none);
        assert_eq!(
            plan_model_change(&record, false, "deepwriter", &choices).unwrap(),
            ModelChange::Bind {
                agent: "deepwriter".into(),
                inner: None
            },
            "before the first turn the agent may change"
        );
        assert_eq!(
            plan_model_change(&record, true, "echo · large", &choices).unwrap(),
            ModelChange::Inner(Some("large".into())),
            "after it, the same agent's models still switch"
        );
        assert_eq!(
            plan_model_change(&record, true, "echo", &choices).unwrap(),
            ModelChange::Inner(None)
        );
        let err = plan_model_change(&record, true, "deepwriter", &choices).unwrap_err();
        assert_eq!(
            i32::from(err.code),
            -32602,
            "an editor reads this as a refused model"
        );
        assert_eq!(
            err.message,
            "This thread runs echo. Start a new thread to use deepwriter."
        );

        let mut pinned = bound_record("echo", false, None);
        pinned.acp = None;
        let choices = model_choices(&pinned, &catalog, &none);
        assert!(
            plan_model_change(&pinned, false, "deepwriter", &choices).is_err(),
            "a session created with an agent keeps it"
        );
    }

    /// One ACP connection to [`build_agent`] over an in-memory channel.
    struct Wire {
        peer: Channel,
        next_id: u64,
    }

    impl Wire {
        fn connect(registry: Arc<SessionRegistry>) -> Self {
            let tokens = Arc::new(TokenStore::new(
                "global",
                TokenStore::DEFAULT_SESSION_TTL_MS,
            ));
            Self::connect_as(registry, tokens, AcpScope::Global)
        }

        fn connect_as(
            registry: Arc<SessionRegistry>,
            tokens: Arc<TokenStore>,
            scope: AcpScope,
        ) -> Self {
            let (transport, peer) = Channel::duplex();
            let agent = build_agent(registry, tokens, Arc::new(Mutex::new(scope)));
            tokio::spawn(async move {
                let _ = agent.connect_to(transport).await;
            });
            Self { peer, next_id: 1 }
        }

        /// Send a request and return its response, skipping notifications.
        async fn call(&mut self, method: &str, params: Value) -> Value {
            let id = self.next_id;
            self.next_id += 1;
            let message: RawJsonRpcMessage = serde_json::from_value(
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            )
            .expect("a request");
            self.peer
                .tx
                .unbounded_send(TransportFrame::Single(message))
                .expect("send");
            loop {
                let frame =
                    tokio::time::timeout(std::time::Duration::from_secs(5), self.peer.rx.next())
                        .await
                        .expect("an answer in time")
                        .expect("a frame");
                let TransportFrame::Single(message) = frame else {
                    continue;
                };
                let value = serde_json::to_value(&message).expect("json");
                if value.get("method").is_none() && value["id"] == json!(id) {
                    return value;
                }
            }
        }
    }

    #[tokio::test]
    async fn session_list_carries_the_last_usage_and_request_time() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let asked = seed_session_as(&state, "oracle", Some("asked"));
        let fresh = seed_session_as(&state, "oracle", Some("fresh"));
        // Straight to this runtime's store: the tests share one bridge, whose
        // store is the last registry's.
        let usage = json!({
            "used": 963, "size": 1000000,
            "breakdown": {"inputTokens": 3, "outputTokens": 60, "cachedReadTokens": 900},
        });
        let asked_at = "2026-12-25T13:11:21.153Z";
        SessionStore::open(dir.path())
            .expect("store")
            .record_session_usage(
                &asked,
                &SessionUsage {
                    usage: usage.clone(),
                    last_request_at: asked_at.into(),
                },
            )
            .expect("recorded");

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let listed = wire.call("session/list", json!({})).await;
        let sessions = listed["result"]["sessions"].as_array().expect("sessions");
        assert_eq!(sessions.len(), 2);
        let meta = |id: &str| {
            sessions
                .iter()
                .find(|session| session["sessionId"] == *id)
                .expect("listed")["_meta"]
                .clone()
        };
        assert_eq!(
            meta(&asked),
            json!({"rig": {"usage": usage, "lastRequestAt": asked_at}})
        );
        assert_eq!(meta(&fresh), Value::Null, "nothing reported yet");
    }

    #[tokio::test]
    async fn closing_a_session_stops_it_only_for_the_client_that_created_it() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let started_by = |creator: Option<&str>| {
            let id = seed_session_as(&state, "echo", None);
            if let Some(creator) = creator {
                state
                    .registry
                    .adopt_acp_creator(&id, creator)
                    .expect("adopted");
            }
            let mut record = store.get(&id).expect("get").expect("record");
            record.status = SessionStatus::Idle;
            record.token_jti = Some("owner".into());
            store.upsert(&record).expect("upsert");
            id
        };
        let caller = |jti: &str, delegate_of: Option<&str>| {
            AcpScope::Caller(Box::new(Token {
                jti: Some(jti.into()),
                delegate_of: delegate_of.map(str::to_string),
                scopes: vec![scope::ACP.into()],
                ..Default::default()
            }))
        };
        let owner = || caller("owner", None);
        let home = || caller("home", Some("owner"));
        let session = |id: &str| AcpScope::Session(id.to_string());

        for (creator, scope, stops) in [
            (Some("owner"), Some(owner()), true),
            (Some("home"), Some(home()), true),
            (Some(ADMIN_OWNER), None, true),
            // A trigger or the API started it.
            (None, Some(owner()), false),
            (None, None, false),
            // The home's client opened what its owner's editor started.
            (Some("owner"), Some(home()), false),
            (Some("owner"), None, false),
        ] {
            let id = started_by(creator);
            let case = format!("created by {creator:?}, closed by {scope:?}");
            let mut wire = Wire::connect_as(
                state.registry.clone(),
                state.tokens.clone(),
                scope.unwrap_or(AcpScope::Global),
            );
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            let closed = wire.call("session/close", json!({"sessionId": id})).await;
            assert!(closed.get("error").is_none(), "{case}: {closed}");
            let status = store.get(&id).expect("get").expect("record").status;
            let expected = if stops {
                SessionStatus::Stopped
            } else {
                SessionStatus::Idle
            };
            assert_eq!(status, expected, "{case}");
        }

        // A session-bound token creates nothing, so it ends nothing.
        let id = started_by(Some("owner"));
        let mut wire = Wire::connect_as(state.registry.clone(), state.tokens.clone(), session(&id));
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        wire.call("session/close", json!({"sessionId": id})).await;
        assert_eq!(
            store.get(&id).expect("get").expect("record").status,
            SessionStatus::Idle
        );
    }

    /// Every `_rig/turn` that arrives within a moment, as (session, turn, state).
    async fn turns_seen(wire: &mut Wire) -> Vec<(String, String, String)> {
        let mut seen = Vec::new();
        while let Ok(Some(TransportFrame::Single(message))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), wire.peer.rx.next()).await
        {
            let value = serde_json::to_value(&message).expect("json");
            if value["method"] == "_rig/turn" {
                let text = |key: &str| value["params"][key].as_str().unwrap_or("").to_string();
                seen.push((text("sessionId"), text("turnId"), text("state")));
            }
        }
        seen
    }

    #[tokio::test]
    async fn a_client_follows_and_cancels_only_the_turns_of_sessions_it_reaches() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let owned_by = |jti: &str| {
            let id = seed_session_as(&state, "echo", None);
            let mut record = store.get(&id).expect("get").expect("record");
            record.status = SessionStatus::Idle;
            record.token_jti = Some(jti.into());
            store.upsert(&record).expect("upsert");
            id
        };
        let (mine, theirs) = (owned_by("me"), owned_by("them"));
        let bridge = state.registry.bridge().clone();
        bridge.begin_turn(&mine, "running-mine");
        let their_turn = bridge.begin_turn(&theirs, "running-theirs");

        let scope = AcpScope::Caller(Box::new(Token {
            jti: Some("me".into()),
            scopes: vec![scope::ACP.into()],
            ..Default::default()
        }));
        let mut wire = Wire::connect_as(state.registry.clone(), state.tokens.clone(), scope);
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let followed = wire.call("_rig/follow_turns", json!({})).await;
        assert_eq!(
            followed["result"]["running"],
            json!([{"sessionId": mine, "turnId": "running-mine"}])
        );

        bridge.end_turn(&theirs, "end_turn");
        bridge.end_turn(&mine, "end_turn");
        let cancelled = bridge.begin_turn(&mine, "next");
        assert_eq!(
            turns_seen(&mut wire).await,
            [
                (mine.clone(), "running-mine".into(), "ended".into()),
                (mine.clone(), "next".into(), "running".into()),
            ]
        );

        let cancel = |session: &str, turn: &str| json!({"sessionId": session, "turnId": turn});
        let stale = wire
            .call("_rig/cancel_turn", cancel(&mine, "running-mine"))
            .await;
        assert_eq!(stale["result"], json!({"cancelled": false}));
        let done = wire.call("_rig/cancel_turn", cancel(&mine, "next")).await;
        assert_eq!(done["result"], json!({"cancelled": true}));
        cancelled.notified().await;

        bridge.begin_turn(&theirs, "again");
        let refused = wire
            .call("_rig/cancel_turn", cancel(&theirs, "again"))
            .await;
        assert!(refused["error"].is_object(), "{refused}");
        drop(their_turn);
        bridge.end_turn(&mine, "cancelled");
        bridge.end_turn(&theirs, "end_turn");
    }

    #[tokio::test]
    async fn a_load_that_only_reads_starts_nothing() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        for status in [
            SessionStatus::Stopped,
            SessionStatus::Archived,
            SessionStatus::Failed,
            SessionStatus::Recycled,
        ] {
            let id = seed_session_as(&state, "echo", None);
            let mut record = store.get(&id).expect("get").expect("record");
            record.status = status;
            store.upsert(&record).expect("upsert");
            let mut wire = Wire::connect(state.registry.clone());
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            let loaded = wire
                .call(
                    "session/load",
                    json!({
                        "sessionId": id, "cwd": "/w", "mcpServers": [],
                        "_meta": {"rig": {"resume": false}},
                    }),
                )
                .await;
            assert!(loaded.get("error").is_none(), "{loaded}");
            assert_eq!(
                loaded["result"]["_meta"]["rig"]["activeTurn"],
                Value::Null,
                "{loaded}"
            );
            assert_eq!(
                store.get(&id).expect("get").expect("record").status,
                status,
                "reading left it as it was"
            );
        }
    }

    #[tokio::test]
    async fn a_closed_session_sends_its_client_nothing_more() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let id = seed_session_as(&state, "echo", None);
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Idle;
        store.upsert(&record).expect("upsert");
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            })
        };

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let load = json!({"sessionId": id, "cwd": "/w", "mcpServers": []});
        let loaded = wire.call("session/load", load.clone()).await;
        assert!(loaded.get("error").is_none(), "{loaded}");
        wire.call("session/close", json!({"sessionId": id})).await;
        // Give the relay the turn it needs to end.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        state.registry.bridge().push_update(&id, chunk("after"));
        let quiet =
            tokio::time::timeout(std::time::Duration::from_millis(200), wire.peer.rx.next()).await;
        assert!(quiet.is_err(), "{quiet:?}");

        // Opening it again follows it again, once.
        wire.call("session/load", load).await;
        state.registry.bridge().push_update(&id, chunk("again"));
        let mut texts = Vec::new();
        while let Ok(Some(TransportFrame::Single(message))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), wire.peer.rx.next()).await
        {
            let message = serde_json::to_value(&message).expect("json");
            texts.extend(frame_text(&message).map(str::to_string));
        }
        assert_eq!(texts, ["again"]);
    }

    #[tokio::test]
    async fn an_editor_opens_an_unbound_session_and_cannot_prompt_it() {
        // The only test in this crate that replaces the shared `RIG_USER_CONFIG`.
        let shared_config = crate::test_support::dead_repository_config();
        let dir = crate::test_support::tempdir().expect("tempdir");
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                "{}[acp]\nagents = [\"echo\", \"deepwriter\"]\n",
                crate::test_support::DEAD_REPOSITORY
            ),
        )
        .unwrap();
        std::env::set_var("RIG_USER_CONFIG", &config);
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            rig_runtime_core::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .expect("registry");
        let mut wire = Wire::connect(registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;

        let agents = wire.call("_rig/agents", json!({})).await;
        assert_eq!(agents["result"]["agents"][0]["value"], json!("echo"));
        assert_eq!(agents["result"]["agents"][1]["value"], json!("deepwriter"));

        let created = wire
            .call(
                "session/new",
                json!({
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": {"rig": {"workdir": {"kind": "persistent", "name": "project"}}},
                }),
            )
            .await;
        let result = &created["result"];
        let id = result["sessionId"].as_str().expect("an id").to_string();
        assert_eq!(result["configOptions"][0]["currentValue"], json!(""));
        assert_eq!(
            result["configOptions"][0]["options"],
            json!([{"value": "echo", "name": "echo"}, {"value": "deepwriter", "name": "deepwriter"}])
        );
        assert_eq!(
            result["models"]["availableModels"][0]["modelId"],
            json!("echo")
        );
        let record = registry.get(&id).unwrap().expect("a record");
        assert_eq!(record.status, SessionStatus::Unbound);
        assert!(record.fs.is_none(), "an unbound session has no files");

        let prompt = wire
            .call(
                "session/prompt",
                json!({"sessionId": id, "prompt": [{"type": "text", "text": "hi"}]}),
            )
            .await;
        let message = prompt["error"]["message"].as_str().expect("refused");
        assert!(message.contains("no agent yet"), "{message}");
        assert!(
            message.contains("echo, deepwriter"),
            "names the catalog: {message}"
        );

        let wrong = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": id, "configId": "model", "value": "slack-agent"}),
            )
            .await;
        assert_eq!(wrong["error"]["code"], json!(-32602));
        let mode = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": id, "configId": "mode", "value": "x"}),
            )
            .await;
        assert_eq!(mode["error"]["code"], json!(-32602));

        let loaded = wire
            .call(
                "session/load",
                json!({"sessionId": id, "cwd": "/home/dev/project", "mcpServers": []}),
            )
            .await;
        assert_eq!(
            loaded["result"]["configOptions"][0]["currentValue"],
            json!("")
        );
        let listed = wire.call("session/list", json!({})).await;
        assert_eq!(
            listed["result"]["sessions"],
            json!([]),
            "unbound sessions are not listed"
        );

        // A bound session that ran a turn keeps its agent, and a load reports
        // the agent and harness model it was left on.
        let mut bound = bound_record("echo", true, Some("small"));
        bound.id = uuid::Uuid::new_v4().to_string();
        let store = SessionStore::open(dir.path()).unwrap();
        store.upsert(&bound).unwrap();
        store
            .append_session_update(
                &bound.id,
                "2026-12-19T00:00:00.000Z",
                &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "hi"}}),
            )
            .unwrap();
        let loaded = wire
            .call(
                "session/load",
                json!({"sessionId": bound.id, "cwd": "/home/dev/project", "mcpServers": []}),
            )
            .await;
        assert_eq!(
            loaded["result"]["configOptions"][0]["currentValue"],
            json!("echo · small")
        );
        let refused = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": bound.id, "configId": "model", "value": "deepwriter"}),
            )
            .await;
        assert_eq!(refused["error"]["code"], json!(-32602));
        assert_eq!(
            refused["error"]["message"],
            json!("This thread runs echo. Start a new thread to use deepwriter.")
        );

        // Same catalog, seen through a JWT limited to one agent.
        a_jwt_editor_sees_and_binds_only_its_agents(dir.path(), registry.clone(), &bound.id).await;
        std::env::set_var("RIG_USER_CONFIG", shared_config);
    }

    /// A JWT from `rig token mint` (here limited to `echo`, with a bag)
    /// arrives as the bearer on the WebSocket upgrade. It may create sessions,
    /// sees only `echo` in the catalog and the `model` option, cannot bind
    /// `deepwriter`, cannot reach a session it did not create, and the session
    /// it creates carries its bag.
    async fn a_jwt_editor_sees_and_binds_only_its_agents(
        dir: &std::path::Path,
        registry: Arc<SessionRegistry>,
        someone_elses: &str,
    ) {
        let bags = rig_runtime_core::token_bags::TokenBags::load(
            registry.identity().clone(),
            &dir.join("runner"),
        )
        .expect("bags");
        let tokens =
            Arc::new(TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS).with_jwt(bags));
        let request: rig_runtime_core::token_bags::MintRequest = serde_json::from_value(json!({
            "label": "editor",
            "scopes": ["acp", "session:create"],
            "agents": ["echo"],
        }))
        .unwrap();
        let minted = tokens
            .jwt()
            .unwrap()
            .mint(&Token::administrative(), request)
            .expect("mint");
        tokens
            .jwt()
            .unwrap()
            .set_secret(
                &Token::administrative(),
                &minted.jti,
                "GITLAB_TOKEN",
                "glpat-bag",
            )
            .expect("secret");

        // `rig acp` sends the token as the bearer on the upgrade.
        let mut headers = upgrade_headers();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", minted.token)).unwrap(),
        );
        let scope = ws_scope(&tokens, &headers, "").expect("a JWT with acp reaches /v1/acp");
        assert!(matches!(scope, AcpScope::Caller(_)), "{scope:?}");
        let mut wire = Wire::connect_as(registry.clone(), tokens.clone(), scope);
        wire.call("initialize", json!({"protocolVersion": 1})).await;

        let agents = wire.call("_rig/agents", json!({})).await;
        assert_eq!(agents["result"]["agents"].as_array().unwrap().len(), 1);
        assert_eq!(agents["result"]["agents"][0]["value"], json!("echo"));

        let refused = wire
            .call(
                "session/new",
                json!({
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": {"rig": {
                        "agent": "deepwriter",
                        "workdir": {"kind": "persistent", "name": "jwt-project"},
                    }},
                }),
            )
            .await;
        assert_eq!(
            refused["error"]["message"],
            json!("this token cannot create deepwriter sessions")
        );

        let created = wire
            .call(
                "session/new",
                json!({
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": {"rig": {"workdir": {"kind": "persistent", "name": "jwt-project"}}},
                }),
            )
            .await;
        let result = &created["result"];
        assert!(
            !created.to_string().contains("glpat-bag"),
            "values never travel"
        );
        assert_eq!(
            result["configOptions"][0]["options"],
            json!([{"value": "echo", "name": "echo"}])
        );
        let id = result["sessionId"].as_str().expect("an id").to_string();
        let record = registry.get(&id).unwrap().expect("a record");
        assert_eq!(record.token_jti.as_deref(), Some(minted.jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-bag");

        let wrong = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": id, "configId": "model", "value": "deepwriter"}),
            )
            .await;
        assert_eq!(wrong["error"]["code"], json!(-32602));
        let model = wire
            .call(
                "session/set_model",
                json!({"sessionId": id, "modelId": "deepwriter"}),
            )
            .await;
        assert_eq!(model["error"]["code"], json!(-32602));
        assert_eq!(
            registry.get(&id).unwrap().unwrap().status,
            SessionStatus::Unbound,
            "nothing was bound"
        );

        // A rotated value is resealed when the token comes back for the session.
        tokens
            .jwt()
            .unwrap()
            .set_secret(
                &Token::administrative(),
                &minted.jti,
                "GITLAB_TOKEN",
                "glpat-rotated",
            )
            .expect("rotate");
        wire.call(
            "session/load",
            json!({"sessionId": id, "cwd": "/home/dev/project", "mcpServers": []}),
        )
        .await;
        assert_eq!(
            registry.get(&id).unwrap().unwrap().secret_env()["GITLAB_TOKEN"],
            "glpat-rotated"
        );

        // Another token's session is as unknown as one that does not exist.
        let foreign = wire
            .call(
                "session/load",
                json!({"sessionId": someone_elses, "cwd": "/home/dev/project", "mcpServers": []}),
            )
            .await;
        assert_eq!(
            foreign["error"]["message"],
            json!(format!("unknown session {someone_elses}"))
        );

        // `_meta.rig.name` names the session: `session/list` shows it as the
        // title, and a second create under the same name fails.
        let named_new = json!({
            "cwd": "/home/dev/project",
            "mcpServers": [],
            "_meta": {"rig": {
                "agent": "echo",
                "name": "memory-ask-shared",
                "workdir": {"kind": "persistent", "name": "jwt-project"},
            }},
        });
        let named = wire.call("session/new", named_new.clone()).await;
        let named_id = named["result"]["sessionId"]
            .as_str()
            .expect("an id")
            .to_string();
        assert_eq!(
            registry.get(&named_id).unwrap().unwrap().name.as_deref(),
            Some("memory-ask-shared")
        );
        let listed = wire
            .call("session/list", json!({"_meta": {"rig": {"agent": "echo"}}}))
            .await;
        assert!(
            listed["result"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["sessionId"] == json!(named_id)
                    && s["title"] == json!("memory-ask-shared")),
            "{listed}"
        );
        let taken = wire.call("session/new", named_new).await;
        assert!(
            taken["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("already exists")),
            "{taken}"
        );
    }

    #[test]
    fn a_session_bound_bearer_reaches_its_session_on_an_upgrade_only() {
        let store = TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS);
        let bound = store.mint(rig_runtime_core::tokens::TokenSpec::session(
            "s9",
            &[scope::ACP],
            60_000,
        ));
        let mut headers = upgrade_headers();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", bound.token)).unwrap(),
        );
        assert!(matches!(
            ws_scope(&store, &headers, ""),
            Some(AcpScope::Session(id)) if id == "s9"
        ));
        let mut plain = HeaderMap::new();
        plain.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", bound.token)).unwrap(),
        );
        assert!(ws_scope(&store, &plain, "").is_none(), "only an upgrade");
    }

    /// Loading a recycled session tells the client once, as an agent message
    /// on the id it asked for, that the thread continues in a fresh session.
    #[test]
    fn the_expired_notice_is_one_agent_message() {
        let requested = SessionId::from("thread-7".to_string());
        let notice = expired_notice(&requested).expect("the notice parses as a session update");
        let frame = serde_json::to_value(&notice).unwrap();
        assert_eq!(frame["sessionId"], json!("thread-7"));
        assert_eq!(
            frame["update"]["sessionUpdate"],
            json!("agent_message_chunk")
        );
        assert_eq!(
            frame["update"]["content"]["text"],
            json!(
                "The previous session expired. This thread continues in a fresh session; \
                 earlier tool state is gone, the files are unchanged."
            )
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

    /// The HTTP transport of `/v1/acp` takes the tokens the WebSocket takes,
    /// under the same rules, and keeps a token's connections to that token.
    #[tokio::test]
    async fn a_jwt_drives_acp_over_http_under_the_websocket_rules() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) = mint_jwt(
            &state,
            json!({"label": "editor", "scopes": ["acp", "session:create"], "agents": ["echo"]}),
        )
        .await;
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": 1}});

        // No credential, or one without `acp`: refused.
        let anonymous = Request::builder()
            .method("POST")
            .uri("/v1/acp")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(initialize.to_string()))
            .unwrap();
        let (status, _) = call(state.clone(), anonymous).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (no_acp, _) = mint_jwt(&state, json!({"scopes": ["session:create"]})).await;
        let (status, _) = call(state.clone(), acp_post(&no_acp, None, initialize.clone())).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let response = router(state.clone())
            .oneshot(acp_post(&token, None, initialize.clone()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let connection = response.headers()["acp-connection-id"]
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(state.acp_http.len(), 1, "one router for the token");

        // The token's `agents` claim holds at `session/new`, as on a WebSocket.
        let new = |id: u64, agent: &str| {
            json!({"jsonrpc": "2.0", "id": id, "method": "session/new", "params": {
                "cwd": "/home/dev/project", "mcpServers": [],
                "_meta": {"rig": {"agent": agent,
                    "workdir": {"kind": "persistent", "name": "project"}}}}})
        };
        let (status, _) = call(
            state.clone(),
            acp_post(&token, Some(&connection), new(2, "deepwriter")),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let refused = acp_answer(&state, &token, &connection, 2).await;
        assert_eq!(
            refused["error"]["message"],
            json!("this token cannot create deepwriter sessions"),
            "{refused}"
        );

        // A session it creates is its own and carries its bag; one created
        // without an agent waits unbound with the bag on the row.
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                "global-token",
                r#"{"value":"glpat-http"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let unbound = json!({"jsonrpc": "2.0", "id": 3, "method": "session/new", "params": {
            "cwd": "/home/dev/project", "mcpServers": [],
            "_meta": {"rig": {"workdir": {"kind": "persistent", "name": "project"}}}}});
        call(state.clone(), acp_post(&token, Some(&connection), unbound)).await;
        let created = acp_answer(&state, &token, &connection, 3).await;
        let id = created["result"]["sessionId"]
            .as_str()
            .expect("an id")
            .to_string();
        let record = state.registry.get(&id).unwrap().unwrap();
        assert_eq!(record.token_jti.as_deref(), Some(jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-http");

        // Another token cannot use this token's connection.
        let (other, _) = mint_jwt(&state, json!({"scopes": ["acp"]})).await;
        let (status, _) = call(
            state.clone(),
            acp_post(&other, Some(&connection), new(4, "echo")),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Revoked, it reaches nothing, and its sessions are retired.
        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            state.clone(),
            acp_post(&token, Some(&connection), new(5, "echo")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(
            state.registry.get(&id).unwrap().is_none(),
            "unbound: deleted"
        );
    }
}
