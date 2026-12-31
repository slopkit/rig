//! Administrative session lifecycle routes and the transcript reader route.
//!
//! The session list, lookup, delete, suspend/resume/stop, attach/shell info,
//! ACP request, prompt stream, manual GC pass and `POST /sessions` creation live
//! here with the guard that admits each one: the administrative token (or an
//! unbound token carrying `session:create`) on creation, the administrative
//! token on the rest. `GET /v1/transcripts/{id}` answers to the administrative
//! token or a `RIG_TRANSCRIPT_TOKENS` entry, and a transcript token opens
//! nowhere else. Relative paths: the entry point nests this group under `/v1`.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use rig_core::core::error::RigError;
use rig_core::session_wire::{
    AttachInfo, CreateSessionRequest, SessionView, SessionWork, WorkdirSpec,
};
use rig_runtime_core::session::{
    ListedSession, SessionBag, SessionRecord, SessionSpec, SessionStatus,
};
use rig_runtime_core::tokens::{scope, Token};
use serde_json::json;

use crate::auth::{allows_unbound_scope, authenticate, authorized_admin, bearer_credential};
use crate::prompt_stream;
use crate::reject::{self, bad_request_or_not_found, conflict_or_internal, internal, not_found};
use crate::ws;
use crate::AppState;

/// `POST /v1/sessions` accepts the administrative token or one scoped to create
/// sessions. A session-bound token never creates sessions, whatever it holds.
async fn require_session_create(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let allowed = authenticate(&state, request.headers())
        .is_some_and(|token| allows_unbound_scope(&token, scope::SESSION_CREATE));
    if allowed {
        next.run(request).await
    } else {
        reject::unauthorized()
    }
}

/// `GET /v1/transcripts/{id}`: the administrative token, or one of
/// `RIG_TRANSCRIPT_TOKENS` compared in constant time. Session tokens and
/// tickets are refused here; a runner login counts only when it carries the
/// admin scope (`*`), as on every admin route.
///
/// The administrative token arrives as it does everywhere. A reader token is a
/// machine credential and counts only as `Authorization: Bearer`: one pasted
/// into the web settings (the token cookie) or a URL opens nothing.
async fn require_transcript_read(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let admin = authorized_admin(&state, request.headers());
    let reader = bearer_credential(request.headers()).is_some_and(|presented| {
        rig_runtime_core::transcripts::token_matches(&state.transcript_tokens, &presented)
    });
    if admin || reader {
        next.run(request).await
    } else {
        reject::unauthorized()
    }
}

/// Turn a parsed create request into the runtime's spec. `id`, `bag` and
/// `creator_token` come from the request path and its caller, not the body.
/// `trigger_key` is set only by trigger creation, which builds a spec itself.
fn spec_from_request(
    request: CreateSessionRequest,
    id: String,
    bag: Option<SessionBag>,
    creator_token: Option<String>,
) -> SessionSpec {
    let workdir = request.workdir_spec();
    SessionSpec {
        id,
        name: request.name,
        agent: request.agent,
        backend: request.backend.unwrap_or_else(|| "nix".to_string()),
        work: request.work,
        workdir,
        guest_workdir: request.guest_workdir,
        env: request.env.unwrap_or_default(),
        workspace: request.workspace,
        pull: request.pull,
        home_seed: None,
        bag,
        creator_token,
        trigger_key: None,
    }
}

async fn create_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateSessionRequest>,
) -> Response {
    // The layer already admitted the caller; a JWT also limits the agents and
    // brings its bag, and any non-administrative caller is recorded as the
    // session's creator (`Token::reaches_session`).
    let caller = authenticate(&state, &headers);
    if let Some(caller) = &caller {
        if !caller.admits_agent(&body.agent) {
            return (
                StatusCode::FORBIDDEN,
                Json(
                    json!({ "error": format!("this token cannot create {} sessions", body.agent) }),
                ),
            )
                .into_response();
        }
    }
    let bag = match caller.as_ref() {
        Some(caller) => match state.tokens.creation_bag(caller) {
            Ok(bag) => bag,
            Err(err) => return internal(err),
        },
        None => None,
    };
    if matches!(body.workdir_spec(), Some(WorkdirSpec::Host { .. })) {
        let administrative = caller.as_ref().is_none_or(Token::is_administrative);
        if let Some(reason) = rig_runtime_core::session_ns::host_workdir_refusal(administrative) {
            return (StatusCode::FORBIDDEN, Json(json!({ "error": reason }))).into_response();
        }
    }
    // A workspace is a flake the runtime evaluates and builds itself, as
    // root on a root runtime: only the operator names one there.
    if body.workspace.is_some()
        && rig_runtime_core::session_ns::runtime_is_root()
        && !caller.as_ref().is_none_or(Token::is_administrative)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "this runtime builds no client workspace for this token: publish the agent and run its image" })),
        )
            .into_response();
    }
    if let Some(key) = body.env.as_ref().and_then(|env| {
        rig_runtime_core::harness_runner::refused_session_env(env, |value| {
            state.tokens.is_administrative_secret(value)
        })
    }) {
        tracing::warn!("session create: env {key} refused (a runtime or provider secret)");
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("env {key} is refused: a session never holds a runtime token or a trigger provider secret") })),
        )
            .into_response();
    }
    let creator_token = caller.as_ref().and_then(Token::creator_token);
    let mut spec = spec_from_request(body, uuid::Uuid::new_v4().to_string(), bag, creator_token);
    // A persistent workdir is its first opener's ([`workdir_claims`]).
    let claimant = caller.as_ref().and_then(Token::tenant);
    if let Err(err) =
        state
            .registry
            .claim_workdir(spec.workdir.as_ref(), &spec.id, claimant.as_deref())
    {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": err.message }))).into_response();
    }
    let record = match state.registry.begin_create(&mut spec) {
        Ok(record) => record,
        Err(err) => return conflict_or_internal(err),
    };
    let registry = state.registry.clone();
    let create_spec = spec.clone();
    tokio::spawn(async move { registry.run_create(create_spec).await });
    // Create answers the record directly, with no manager redaction.
    (StatusCode::CREATED, Json(SessionView::from(record))).into_response()
}

async fn list_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let include = params.get("include").map(String::as_str).unwrap_or("");
    // `require_bearer` let a non-administrative token through only to list
    // the sessions it may enter.
    let caller = authenticate(&state, &headers).filter(|token| !token.is_administrative());
    match state.registry.list_without_secrets() {
        Ok(sessions) => {
            let sessions: Vec<ListedSession> = sessions
                .into_iter()
                .filter(|session| {
                    caller.as_ref().is_none_or(|token| {
                        let session = session.as_ref();
                        ws::may_enter(token, session) || token.manages_session(session)
                    })
                })
                .map(|session| match &caller {
                    // As in [`view_for`].
                    Some(token) if !ws::may_enter(token, session.as_ref()) => {
                        session.redacted_for_manager()
                    }
                    _ => session,
                })
                .collect();
            let sessions =
                rig_runtime_core::session::filter_sessions_for_include(sessions, include);
            let sessions: Vec<SessionView> = sessions.into_iter().map(SessionView::from).collect();
            Json(json!({ "sessions": sessions })).into_response()
        }
        Err(err) => internal(err),
    }
}

/// A session as `caller` reads it: whole for the administrative token and a
/// token that may enter it, without the conversation for one that only
/// manages it ([`SessionRecord::redacted_for_manager`]). Redaction shapes the
/// record first, then the shared view is cut from it.
fn view_for(caller: Option<&Token>, session: SessionRecord) -> SessionView {
    let session = match caller {
        Some(token) if !token.is_administrative() && !ws::may_enter(token, &session) => {
            session.redacted_for_manager()
        }
        _ => session,
    };
    SessionView::from(session)
}

async fn get_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let caller = authenticate(&state, &headers);
    match state.registry.get(&id) {
        Ok(Some(record)) => Json(view_for(caller.as_ref(), record)).into_response(),
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn get_by_name(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Response {
    let caller = authenticate(&state, &headers);
    match state.registry.get_by_name(&name) {
        Ok(Some(record)) => Json(view_for(caller.as_ref(), record)).into_response(),
        Ok(None) => not_found("session", &name),
        Err(err) => internal(err),
    }
}

/// `GET /v1/transcripts/{id}` — the session's stored transcript with each
/// update's time, live or within `RIG_TRANSCRIPT_RETENTION_MS` of its delete.
/// `404` once the window has passed or for an id the runtime never had.
async fn get_transcript(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let registry = state.registry.clone();
    let lookup = id.clone();
    match tokio::task::spawn_blocking(move || registry.transcript(&lookup)).await {
        Ok(Ok(Some(transcript))) => Json(transcript).into_response(),
        Ok(Ok(None)) => not_found("transcript", &id),
        Ok(Err(err)) => internal(err),
        Err(err) => internal(RigError::new(format!("transcript task failed: {err}"))),
    }
}

async fn delete_session(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let resolved = state.registry.resolve(&id).ok().flatten();
    match state.registry.delete(&id).await {
        Ok(true) => {
            if let Some(session) = resolved {
                state.tokens.revoke_session(&session.id);
                crate::homes::revoke_home_token(&state, &session);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

// Every route a non-administrative token reaches answers with [`view_for`]:
// a managing token gets `GET`/`DELETE /sessions/{id}`, `/stop`, by-name and
// the list (`auth::manage_route`), a token that may enter gets the reads and
// resume, a home token `DELETE` too (`auth::enter_route`). `DELETE` answers no body, and a refusal names
// the session's id or name only.

async fn suspend_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let caller = authenticate(&state, &headers);
    match state.registry.suspend(&id).await {
        Ok(record) => Json(view_for(caller.as_ref(), record)).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

async fn resume_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let caller = authenticate(&state, &headers);
    match state.registry.resume(&id).await {
        Ok(record) => Json(view_for(caller.as_ref(), record)).into_response(),
        Err(err) => bad_request_or_not_found(err),
    }
}

async fn stop_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let caller = authenticate(&state, &headers);
    match state.registry.stop(&id).await {
        Ok(record) => {
            // A stopped session is over: its tokens must not outlive it.
            state.tokens.revoke_session(&record.id);
            // A managing token stops it without reading its conversation.
            Json(view_for(caller.as_ref(), record)).into_response()
        }
        Err(err) => bad_request_or_not_found(err),
    }
}

fn socket_info(session: &SessionRecord, websocket_path: String, note: Option<String>) -> Response {
    socket_info_with(session, websocket_path, note, None)
}

/// `tty`: the harness terminal's socket, when the agent declares one.
fn socket_info_with(
    session: &SessionRecord,
    websocket_path: String,
    note: Option<String>,
    tty: Option<String>,
) -> Response {
    if !session.status.is_live() {
        return (
            StatusCode::CONFLICT,
            format!("session {} is {}", session.id, session.status.as_str()),
        )
            .into_response();
    }
    Json(AttachInfo {
        mode: "tty".to_string(),
        status: session.status.as_str().to_string(),
        session_id: session.id.clone(),
        name: session.name.clone(),
        websocket_path,
        live: matches!(session.status, SessionStatus::Running | SessionStatus::Idle),
        note,
        tty,
    })
    .into_response()
}

async fn attach_info(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.resolve(&id) {
        Ok(Some(session)) => {
            let path = format!("/v1/sessions/{}/attach/ws", session.id);
            let has_process =
                rig_runtime_core::session_services::session_has_agent_process(&session.id);
            let note = (!has_process).then(|| "no agent process".to_string());
            let tty = session
                .fs
                .as_ref()
                .and_then(|fs| rig_runtime_core::tty::read_tty(std::path::Path::new(&fs.home_dir)))
                .map(|_| format!("/v1/sessions/{}/tty/ws", session.id));
            socket_info_with(&session, path, note, tty)
        }
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn shell_info(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.registry.resolve(&id) {
        Ok(Some(session)) => {
            let path = format!("/v1/sessions/{}/shell/ws", session.id);
            socket_info(&session, path, None)
        }
        Ok(None) => not_found("session", &id),
        Err(err) => internal(err),
    }
}

async fn acp_request(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<serde_json::Value>,
) -> Response {
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session", &id),
        Err(err) => return internal(err),
    };
    if request.get("method").and_then(|m| m.as_str()) == Some("session/prompt")
        && !matches!(
            session.status,
            SessionStatus::Running | SessionStatus::Idle | SessionStatus::Archived
        )
    {
        return (
            StatusCode::CONFLICT,
            format!("session {} is {}", session.id, session.status.as_str()),
        )
            .into_response();
    }
    let bridge = state.registry.bridge().clone();
    let registry = state.registry.clone();
    let response = {
        let prompt_session = session.clone();
        rig_runtime_core::acp::handle_acp_request(
            &bridge,
            &session,
            &request,
            move |prompt, context| {
                let registry = registry.clone();
                let session = prompt_session.clone();
                async move {
                    let work = SessionWork {
                        prompt: Some(prompt),
                        context,
                        author: None,
                    };
                    let bridge = registry.bridge().clone();
                    rig_runtime_core::session_turn::enqueue_session_turn(
                        &session,
                        Some(&work),
                        &bridge,
                        None,
                        |on_update| {
                            let session = session.clone();
                            let work = work.clone();
                            async move {
                                rig_runtime_core::harness_runner::run_session_harness(
                                    &session,
                                    Some(&work),
                                    Some(on_update),
                                    None,
                                )
                                .await
                                .unwrap_or_else(|err| {
                                    rig_runtime_core::harness_runner::HarnessRunResult {
                                        code: 1,
                                        stop_reason: "error".into(),
                                        output: err.message,
                                        transient: true,
                                        ..Default::default()
                                    }
                                })
                            }
                        },
                    )
                    .await
                }
            },
        )
        .await
    };
    Json(response).into_response()
}

async fn run_gc(State(state): State<AppState>) -> Response {
    // Take the same permit the reaper uses so a manual pass cannot run
    // alongside a scheduled one.
    let permit = match state.gc_permits.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => {
            return internal(RigError::new("gc semaphore closed"));
        }
    };
    let registry = state.registry.clone();
    let grace = std::time::Duration::from_millis(state.gc_grace_ms);
    let retention = std::time::Duration::from_millis(state.recycle_retention_ms);
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        registry.gc_pass(grace, retention)
    })
    .await
    {
        Ok(report) => Json(json!(report)).into_response(),
        Err(err) => internal(RigError::new(format!("gc task failed: {err}"))),
    }
}

/// The administrative session lifecycle routes, `POST /v1/sessions` behind its
/// `session:create` guard, and the transcript reader route behind its reader
/// guard. Relative paths: the entry point nests this group under `/v1`.
pub(crate) fn routes(state: AppState) -> Router<AppState> {
    let admin = Router::new()
        .route("/sessions", get(list_sessions))
        .route("/sessions/by-name/{name}", get(get_by_name))
        .route("/sessions/{id}", get(get_session).delete(delete_session))
        .route("/sessions/{id}/suspend", post(suspend_session))
        .route("/sessions/{id}/resume", post(resume_session))
        .route("/sessions/{id}/stop", post(stop_session))
        .route("/sessions/{id}/attach", get(attach_info))
        .route("/sessions/{id}/shell", get(shell_info))
        .route("/sessions/{id}/acp", post(acp_request))
        .route("/sessions/{id}/prompt", post(prompt_stream::prompt_session))
        .route("/gc", post(run_gc))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_bearer,
        ));
    // `POST /v1/sessions` answers to `session:create` as well as to the
    // administrative token, because that is what a connect ticket redeems into.
    let scoped = Router::new()
        .route("/sessions", post(create_session))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_session_create,
        ));
    // `GET /v1/transcripts/{id}` answers to the administrative token or to a
    // `RIG_TRANSCRIPT_TOKENS` entry, and a transcript token answers nowhere else.
    let transcripts = Router::new()
        .route("/transcripts/{id}", get(get_transcript))
        .route_layer(middleware::from_fn_with_state(
            state,
            require_transcript_read,
        ));
    admin.merge(scoped).merge(transcripts)
}

#[cfg(test)]
mod manager_view_tests {
    use super::view_for;
    use rig_core::session_wire::SessionWork;
    use rig_runtime_core::session::SessionRecord;
    use rig_runtime_core::tokens::Token;
    use serde_json::json;

    /// A token that only manages a tenant's sessions lists, reads and stops
    /// them without their conversation: it sits in a session that reads
    /// untrusted text. (Through the routes: the live probe. A route test
    /// here would depend on the process-wide token tree another test may
    /// have installed first.)
    #[test]
    fn a_managing_caller_sees_no_prompt_context_or_turn() {
        let mut record = SessionRecord::new(
            "s1".into(),
            Some("acme".into()),
            "a".into(),
            "nix".into(),
            "t".into(),
        );
        record.creator_token = Some("abc".into());
        record.work = Some(SessionWork {
            prompt: Some("the private prompt".into()),
            context: Some(json!({ "mr": "secret context" })),
            author: None,
        });
        record.progress = Some("reading the private diff".into());
        record.extra.insert("title".into(), json!("private title"));
        let manager = Token {
            manages: vec!["token:abc".into()],
            ..Token::default()
        };
        assert!(manager.manages_session(&record));
        let seen = serde_json::to_string(&view_for(Some(&manager), record.clone())).unwrap();
        assert!(seen.contains("\"s1\""), "{seen}");
        for private in [
            "the private prompt",
            "secret context",
            "private diff",
            "private title",
        ] {
            assert!(!seen.contains(private), "leaks {private}: {seen}");
        }
        let admin =
            serde_json::to_string(&view_for(Some(&Token::administrative()), record.clone()))
                .unwrap();
        assert!(admin.contains("the private prompt"));
        assert!(serde_json::to_string(&view_for(None, record))
            .unwrap()
            .contains("the private prompt"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::CREDENTIAL_QUERY_KEYS;
    use crate::router;
    use crate::test_support::{
        call, call_raw, connect_token, delete, get, get_with_cookie, is_millis_rfc3339, mem_frames,
        post, put, seed_frames, seed_session, seed_session_as, seed_session_with_fs, test_state,
        ws_handshake_status, MEM_AGENT, READER_TOKEN,
    };
    use crate::ws;
    use axum::http::header;
    use axum::http::StatusCode;
    use rig_runtime_core::tokens::TokenSpec;
    use serde_json::json;
    use tower::ServiceExt;

    #[tokio::test]
    async fn a_deleted_session_is_gone_from_every_lookup_while_its_transcript_is_kept() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        state
            .registry
            .set_transcript_retention(std::time::Duration::from_secs(3600));
        let id = seed_session(&state);
        let name = state.registry.get(&id).unwrap().unwrap().name.unwrap();
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        store
            .append_session_update(
                &id,
                "2026-12-09T09:00:01.000Z",
                &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "go"}}),
            )
            .unwrap();

        let response = router(state.clone())
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(
            state.clone(),
            get(
                &format!("/v1/sessions/by-name/{name}"),
                Some("global-token"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body) = call(
            state.clone(),
            get("/v1/sessions?include=all", Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sessions"], json!([]));
        let response = router(state)
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            store.session_updates(&id).unwrap().len(),
            1,
            "the transcript outlives the session"
        );
    }

    #[tokio::test]
    async fn the_transcript_route_serves_what_mem_evaluate_reads() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        state
            .registry
            .set_transcript_retention(std::time::Duration::from_secs(3600));
        let id = seed_session_as(&state, MEM_AGENT, Some("agency-1-2-developer"));
        seed_frames(dir.path(), &id);

        let (status, live) = call(
            state.clone(),
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let keys: std::collections::BTreeSet<&str> = live
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "agent",
                "createdAt",
                "deletedAt",
                "name",
                "sessionId",
                "status",
                "updates"
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(live["sessionId"], json!(id));
        assert_eq!(live["name"], json!("agency-1-2-developer"));
        assert_eq!(live["agent"], json!("agency-developer"));
        assert_eq!(live["status"], json!("creating"));
        assert!(
            is_millis_rfc3339(&live["createdAt"]),
            "{}",
            live["createdAt"]
        );
        assert_eq!(live["deletedAt"], serde_json::Value::Null);
        let expected: Vec<serde_json::Value> = mem_frames()
            .into_iter()
            .map(|(at, update)| json!({"at": at, "update": update}))
            .collect();
        assert_eq!(
            live["updates"],
            json!(expected),
            "frames unchanged, in append order"
        );
        assert!(live["updates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|u| is_millis_rfc3339(&u["at"])));

        let response = router(state.clone())
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, kept) = call(
            state,
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kept["sessionId"], json!(id));
        assert_eq!(kept["name"], json!("agency-1-2-developer"));
        assert_eq!(
            kept["status"],
            json!("stopped"),
            "mem: the session has ended"
        );
        assert!(
            is_millis_rfc3339(&kept["deletedAt"]),
            "{}",
            kept["deletedAt"]
        );
        assert_eq!(kept["createdAt"], live["createdAt"]);
        assert_eq!(kept["updates"], live["updates"]);
    }

    #[tokio::test]
    async fn the_transcript_route_answers_404_for_unknown_and_purged_sessions() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call(
            state.clone(),
            get("/v1/transcripts/never-was", Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        state
            .registry
            .set_transcript_retention(std::time::Duration::from_secs(3600));
        let id = seed_session_as(&state, MEM_AGENT, Some("short-lived"));
        seed_frames(dir.path(), &id);
        let response = router(state.clone())
            .oneshot(delete(&format!("/v1/sessions/{id}"), Some("global-token")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        // The window closes: with retention back at 0 the next pass purges it.
        state
            .registry
            .set_transcript_retention(std::time::Duration::ZERO);
        let (status, report) = call(state.clone(), post("/v1/gc", Some("global-token"), "")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(report["transcripts"], json!(1));

        let (status, _) = call(
            state,
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_transcript_route_takes_a_reader_token_or_the_admin_token_only() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("guarded"));
        let uri = format!("/v1/transcripts/{id}");

        let (status, _) = call(state.clone(), get(&uri, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            state.clone(),
            get(&uri, Some("transcript-reader-0123456789abcdeX")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // A session token is not a reader, whatever it was minted with.
        let minted = state.tokens.mint(TokenSpec::session(
            &id,
            &[scope::ACP, scope::CONTEXT, scope::GIT],
            60_000,
        ));
        let (status, _) = call(state.clone(), get(&uri, Some(&minted.token))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, _) = call(state.clone(), get(&uri, Some(READER_TOKEN))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(state, get(&uri, Some("global-token"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_reader_token_counts_only_as_a_bearer_on_the_transcript_route() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("bearer-only"));
        let uri = format!("/v1/transcripts/{id}");

        let (status, _) = call(state.clone(), get_with_cookie(&uri, READER_TOKEN)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "the token cookie");
        for key in CREDENTIAL_QUERY_KEYS {
            let (status, _) = call(
                state.clone(),
                get(&format!("{uri}?{key}={READER_TOKEN}"), None),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "?{key}=");
        }

        // The administrative token keeps every path it had: the cookie too.
        let (status, _) = call(state.clone(), get_with_cookie(&uri, "global-token")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(state, get(&uri, Some(READER_TOKEN))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_reader_token_opens_no_surface_that_checks_its_own_credential() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("self-checked"));
        let upgrade = |uri: &str, bearer: Option<&str>| {
            let mut request = get(uri, bearer);
            let headers = request.headers_mut();
            headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
            headers.insert(header::UPGRADE, "websocket".parse().unwrap());
            headers.insert(header::SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
            headers.insert(
                header::SEC_WEBSOCKET_KEY,
                "dGhlIHNhbXBsZSBub25jZQ==".parse().unwrap(),
            );
            request
        };

        // WebSocket routes, over a real loopback connection. The admin token is
        // the control: the same handshake reaches the upgrade.
        let logs = format!("/v1/sessions/{id}/logs/ws");
        assert_eq!(
            ws_handshake_status(
                state.clone(),
                &format!("{logs}?access_token={READER_TOKEN}"),
                None
            )
            .await,
            401
        );
        assert_eq!(
            ws_handshake_status(state.clone(), &logs, Some(READER_TOKEN)).await,
            401
        );
        assert_eq!(
            ws_handshake_status(state.clone(), &logs, Some("global-token")).await,
            101
        );

        // `/v1/acp` (`acp_auth`): its HTTP path, its query token, its subprotocol.
        let mut subprotocol = upgrade("/v1/acp", None);
        subprotocol.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            format!("rig.acp.token.{READER_TOKEN}").parse().unwrap(),
        );
        let refused = vec![
            post(
                "/v1/acp",
                Some(READER_TOKEN),
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#,
            ),
            upgrade(&format!("/v1/acp?access_token={READER_TOKEN}"), None),
            upgrade("/v1/acp", Some(READER_TOKEN)),
            subprotocol,
            // `store_push` checks in the handler.
            post("/v1/store/missing", Some(READER_TOKEN), r#"{"paths":[]}"#),
            // A web page that refuses outright without an administrative cookie.
            get_with_cookie("/device", READER_TOKEN),
        ];
        for request in refused {
            let label = format!("{} {}", request.method(), request.uri());
            let (status, _) = call(state.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{label}");
        }

        // A web page that renders for anyone shows the cookie as not signed in.
        let (status, page) = call_raw(state.clone(), get_with_cookie("/", READER_TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Token is invalid."), "{page}");
        let (_, admin_page) = call_raw(state, get_with_cookie("/", "global-token")).await;
        assert!(admin_page.contains("Token saved."));
    }

    #[tokio::test]
    async fn a_reader_token_opens_no_other_route() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);

        let requests = vec![
            get("/v1/sessions", Some(READER_TOKEN)),
            get(&format!("/v1/sessions/{id}"), Some(READER_TOKEN)),
            get(&format!("/v1/sessions/{id}/context"), Some(READER_TOKEN)),
            get(
                &format!("/v1/sessions/{id}/context?access_token={READER_TOKEN}"),
                None,
            ),
            get(&format!("/v1/sessions/{id}/files"), Some(READER_TOKEN)),
            post(
                &format!("/v1/sessions/{id}/acp"),
                Some(READER_TOKEN),
                r#"{"jsonrpc":"2.0","id":1,"method":"session/load"}"#,
            ),
            post("/v1/sessions", Some(READER_TOKEN), r#"{"agent":"echo"}"#),
            post("/v1/gc", Some(READER_TOKEN), ""),
            post("/v1/connect-tickets", Some(READER_TOKEN), ""),
            post(&format!("/v1/sessions/{id}/token"), Some(READER_TOKEN), ""),
            delete(&format!("/v1/sessions/{id}"), Some(READER_TOKEN)),
        ];
        for request in requests {
            let label = format!("{} {}", request.method(), request.uri());
            let (status, _) = call(state.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{label}");
        }
        assert!(
            state.registry.get(&id).unwrap().is_some(),
            "the refused DELETE deleted nothing"
        );
    }

    #[tokio::test]
    async fn reading_a_transcript_never_wakes_the_session() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session_as(&state, MEM_AGENT, Some("parked"));
        let store = rig_runtime_core::store::SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).unwrap().unwrap();
        record.status = SessionStatus::Archived;
        record.archived_at = Some("2026-12-01T00:00:00.000Z".into());
        record.last_active_at = Some("2026-11-30T00:00:00.000Z".into());
        store.upsert(&record).unwrap();

        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/transcripts/{id}"), Some(READER_TOKEN)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], json!("archived"));

        let after = state.registry.get(&id).unwrap().unwrap();
        assert_eq!(after.status, SessionStatus::Archived);
        assert_eq!(
            after.archived_at.as_deref(),
            Some("2026-12-01T00:00:00.000Z")
        );
        assert_eq!(
            after.last_active_at.as_deref(),
            Some("2026-11-30T00:00:00.000Z")
        );
    }

    #[test]
    fn a_create_records_the_workspace_it_builds_from() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let mut spec = SessionSpec {
            id: uuid::Uuid::new_v4().to_string(),
            name: None,
            agent: "deepwriter".to_string(),
            backend: "nix".to_string(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: Default::default(),
            workspace: Some("/home/dev/project".to_string()),
            pull: Default::default(),
            home_seed: None,
            bag: None,
            creator_token: None,
            trigger_key: None,
        };
        let record = state.registry.begin_create(&mut spec).expect("create");
        let stored = state.registry.get(&record.id).unwrap().unwrap();
        assert_eq!(stored.workspace.as_deref(), Some("/home/dev/project"));
    }

    #[tokio::test]
    async fn a_session_token_cannot_create_sessions_even_with_the_scope() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);
        let minted = state.tokens.mint(TokenSpec::session(
            &id,
            &[scope::SESSION_CREATE, scope::ACP],
            60_000,
        ));
        let (status, _) = call(
            state,
            post(
                "/v1/sessions",
                Some(&minted.token),
                &json!({ "agent": "deepwriter" }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_jwt_token_carries_its_bag_into_the_sessions_it_creates() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, minted) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some("global-token"),
                &json!({
                    "label": "agency acme",
                    "scopes": ["session:create", "tokens:mint", "secrets:write"],
                    "agents": ["deepwriter"],
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{minted}");
        let token = minted["token"].as_str().unwrap().to_string();
        let jti = minted["id"].as_str().unwrap().to_string();
        assert!(token.starts_with("rigjwt1."));

        // The token writes its own bag; names are visible, values never.
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                &token,
                r#"{"value":"glpat-from-bag"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, shown) = call(
            state.clone(),
            get(&format!("/v1/tokens/{jti}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(shown["secrets"], json!(["GITLAB_TOKEN"]));
        let (_, listed) = call(state.clone(), get("/v1/tokens", Some("global-token"))).await;
        assert!(!listed.to_string().contains("glpat-from-bag"));
        assert!(listed.to_string().contains("GITLAB_TOKEN"));

        // The agents list holds at create.
        let (status, _) = call(
            state.clone(),
            post("/v1/sessions", Some(&token), r#"{"agent":"coder"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, created) = call(
            state.clone(),
            post(
                "/v1/sessions",
                Some(&token),
                r#"{"agent":"deepwriter","env":{"OTHER":"from-create"}}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(!created.to_string().contains("glpat-from-bag"));
        let id = created["id"].as_str().unwrap().to_string();
        let record = state.registry.get(&id).unwrap().unwrap();
        assert_eq!(record.token_jti.as_deref(), Some(jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-from-bag");
        assert_eq!(record.secret_env()["OTHER"], "from-create");
        // The create fails in the background (no repository) and writes the
        // whole record back, so let it settle before the value rotates.
        state.registry.when_settled(&id, 30_000).await;

        // A rotated value reaches the session on the next request that carries
        // the token for it.
        let (status, _) = call(
            state.clone(),
            put(
                &format!("/v1/tokens/{jti}/secrets/GITLAB_TOKEN"),
                &token,
                r#"{"value":"glpat-rotated"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(
            state.registry.get(&id).unwrap().unwrap().bag["GITLAB_TOKEN"],
            "glpat-from-bag"
        );
        let _ = call(
            state.clone(),
            post(&format!("/v1/sessions/{id}/resume"), Some(&token), ""),
        )
        .await;
        assert_eq!(
            state.registry.get(&id).unwrap().unwrap().bag["GITLAB_TOKEN"],
            "glpat-rotated"
        );

        // A child starts with a copy and dies with its parent.
        let (status, child) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&token),
                r#"{"label":"reviewer","scopes":["session:create"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child}");
        assert_eq!(child["secrets"], json!(["GITLAB_TOKEN"]));
        assert_eq!(child["agents"], json!(["deepwriter"]));
        let child_token = child["token"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/tokens",
                Some(&child_token),
                r#"{"scopes":["session:create"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no tokens:mint");
        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for revoked in [&token, &child_token] {
            let (status, _) = call(
                state.clone(),
                post("/v1/sessions", Some(revoked), r#"{"agent":"deepwriter"}"#),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
    }

    /// A connect link's token (opaque, `acp`, bound to no session) lists,
    /// reads, resumes and enters only the sessions it created, on every
    /// surface; the administrator keeps reaching all of them.
    #[tokio::test]
    async fn a_connect_token_reaches_only_the_sessions_it_created() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        let theirs = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let token = connect_token(&state).await;

        let (status, created) = call(
            state.clone(),
            post("/v1/sessions", Some(&token), r#"{"agent":"deepwriter"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let mine = created["id"].as_str().unwrap().to_string();
        let record = state.registry.get(&mine).unwrap().unwrap();
        assert_eq!(
            record.creator_token.as_deref(),
            Some(rig_runtime_core::tokens::token_id(&token).as_str())
        );

        let (_, listed) = call(state.clone(), get("/v1/sessions", Some(&token))).await;
        let ids: Vec<&str> = listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["id"].as_str())
            .collect();
        assert!(ids.contains(&mine.as_str()), "{listed}");
        assert!(!ids.contains(&theirs.as_str()), "{listed}");
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{mine}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for request in [
            get(&format!("/v1/sessions/{theirs}"), Some(&token)),
            get(&format!("/v1/sessions/{theirs}/shell"), Some(&token)),
            post(&format!("/v1/sessions/{theirs}/resume"), Some(&token), ""),
        ] {
            let uri = request.uri().to_string();
            let (status, _) = call(state.clone(), request).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{theirs}/context"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let query: std::collections::HashMap<String, String> =
            [("access_token".to_string(), token.clone())].into();
        assert!(ws::enterable_for_test(&state, &theirs, &query).is_err());

        let (_, all) = call(state.clone(), get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(all["sessions"].as_array().unwrap().len(), 2);

        // A ticket minted on a session's page hands that session over, so
        // `rig acp --session` from that page reaches it.
        let (status, ticket) = call(
            state.clone(),
            post(
                "/v1/connect-tickets",
                Some("global-token"),
                &json!({ "session": theirs }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, redeemed) = call(
            state.clone(),
            post(
                "/v1/connect-tickets/redeem",
                None,
                &json!({ "ticket": ticket["ticket"] }).to_string(),
            ),
        )
        .await;
        let handed = redeemed["token"].as_str().unwrap().to_string();
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{theirs}"), Some(&handed)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{theirs}"), Some(&token)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "only the handed token");
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/connect-tickets",
                Some("global-token"),
                r#"{"session":"no-such-session"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

/// Characterization pins for today's session wire JSON. Each test drives the
/// assembled router or the body parser, so a serde or key change fails here
/// before a later task moves any of these shapes.
#[cfg(test)]
mod wire_pins {
    use super::{spec_from_request, view_for};
    use crate::test_support::{call, call_raw, get, post, tempdir, test_state};
    use axum::http::StatusCode;
    use rig_core::session_wire::CreateSessionRequest;
    use rig_runtime_core::session::{SessionRecord, SessionSpec};
    use rig_runtime_core::store::SessionStore;
    use rig_runtime_core::tokens::Token;
    use serde_json::json;

    fn upsert_record(dir: &std::path::Path, record: &SessionRecord) {
        let store = SessionStore::open(dir).expect("store");
        store.upsert(record).expect("upsert");
    }

    /// Deserialize a fixture and check that only the fixture's intended
    /// flattened keys land in `SessionRecord::extra`. A renamed or removed
    /// named field would otherwise fall into `extra` and serialize back under
    /// its old key, hiding the change from the equality pin.
    fn parse_record(expected: &serde_json::Value, flattened: &[&str]) -> SessionRecord {
        let record: SessionRecord = serde_json::from_value(expected.clone()).expect("fixture");
        let mut keys: Vec<String> = record.extra.keys().cloned().collect();
        keys.sort();
        let mut want: Vec<String> = flattened.iter().map(|key| key.to_string()).collect();
        want.sort();
        assert_eq!(
            keys, want,
            "unexpected keys in SessionRecord::extra for {expected}; a named field may have moved"
        );
        record
    }

    #[tokio::test]
    async fn session_response_and_list_envelope_json_is_pinned() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let minimal = json!({
            "id": "s-min",
            "agent": "echo",
            "backend": "nix",
            "status": "idle",
            "createdAt": "2026-12-01T00:00:00.000Z"
        });
        let full = json!({
            "id": "s-full",
            "name": "full",
            "agent": "echo",
            "backend": "nix",
            "status": "running",
            "createdAt": "2026-12-01T00:00:01.000Z",
            "progress": "halfway",
            "work": {"prompt": "do it", "context": {"mr": 7}},
            "tokenJti": "jti-1",
            "creatorToken": "tok-1",
            "handedTo": ["tok-2"],
            "triggerKey": "echo:gitlab:route",
            "homeTokenJti": "jti-home",
            "workdir": {
                "kind": "clone",
                "url": "https://gitlab.com/a/b.git",
                "ref": "main",
                "depth": 12
            },
            "attachUrl": "/v1/sessions/s-full/attach",
            "acpUrl": "/v1/sessions/s-full/acp",
            "webUrl": "/sessions/full",
            "avatarUrl": "https://example.invalid/avatar.png",
            "error": "boom",
            "sandbox": {
                "mode": "enforce",
                "backend": "bwrap",
                "policyPath": "/data/policies/s-full.json",
                "policy": {"fs": {"write": ["/work"]}},
                "gaps": ["net"]
            },
            "fs": {
                "homeDir": "/data/sessions/s-full/home",
                "workdirHostPath": "/data/workdirs/full",
                "guestWorkdir": "/home/dev/project",
                "rootStorePath": "/data/sessions/s-full/root",
                "nixUpper": "/data/sessions/s-full/nix/upper",
                "nixWork": "/data/sessions/s-full/nix/work",
                "nixState": "/data/sessions/s-full/nix/state",
                "nixBin": "/nix/store/nix-1/bin",
                "materializePath": "/data/materialize/full"
            },
            "pendingTurn": {
                "key": "turn-1",
                "work": {"prompt": "hello", "context": {"conversationId": "c1"}},
                "receipt": {"submissionId": "sub-1"},
                "started": true,
                "cursor": {"batch": 7, "index": 2}
            },
            "lastActiveAt": "2026-12-01T00:01:00.000Z",
            "stoppedAt": "2026-12-01T00:02:00.000Z",
            "archivedAt": "2026-12-01T00:03:00.000Z",
            "recycledAt": "2026-12-01T00:04:00.000Z",
            "lifecycle": {
                "idleTimeoutMs": 900000,
                "recycleAfterMs": 82800000,
                "keepPaths": ["~/.cache/echo"],
                "persistentHome": true
            },
            "workspace": "/home/dev/project",
            "imageDigest": "sha256:abc",
            "acp": {
                "selectable": true,
                "innerModel": "model-a",
                "guestWorkdir": "/home/dev/other"
            },
            "title": "flattened extra",
            "custom": {"nested": [1, 2, 3]}
        });
        for expected in [&minimal, &full] {
            let flattened: &[&str] = if expected["id"] == "s-min" {
                &[]
            } else {
                &["title", "custom"]
            };
            upsert_record(dir.path(), &parse_record(expected, flattened));
        }

        for expected in [&minimal, &full] {
            let id = expected["id"].as_str().unwrap();
            let (status, body) = call(
                state.clone(),
                get(&format!("/v1/sessions/{id}"), Some("global-token")),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(&body, expected, "single session response for {id}");
        }

        let (status, body) = call(state.clone(), get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"sessions": [minimal, full]}));
    }

    #[tokio::test]
    async fn session_response_never_carries_secret_fields() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let expected = json!({
            "id": "s-secret",
            "name": "secret",
            "agent": "echo",
            "backend": "nix",
            "status": "idle",
            "createdAt": "2026-12-01T00:00:00.000Z"
        });
        let mut record = parse_record(&expected, &[]);
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-env-secret".into());
        record.env_sealed = Some("env-sealed-secret".into());
        record
            .bag
            .insert("GITHUB_TOKEN".into(), "ghp-bag-secret".into());
        record.bag_sealed = Some("bag-sealed-secret".into());
        record.home_token = Some("home-token-secret".into());
        record.home_token_sealed = Some("home-token-sealed-secret".into());

        let direct = serde_json::to_value(&record).unwrap();
        for key in [
            "env",
            "envSealed",
            "bag",
            "bagSealed",
            "homeToken",
            "homeTokenSealed",
        ] {
            assert!(direct.get(key).is_none(), "{key} serialized: {direct}");
        }
        for secret in [
            "glpat-env-secret",
            "env-sealed-secret",
            "ghp-bag-secret",
            "bag-sealed-secret",
            "home-token-secret",
            "home-token-sealed-secret",
        ] {
            assert!(!direct.to_string().contains(secret), "{secret} serialized");
        }

        upsert_record(dir.path(), &record);
        let (status, body) = call(
            state.clone(),
            get("/v1/sessions/s-secret", Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, expected);
        for key in [
            "env",
            "envSealed",
            "bag",
            "bagSealed",
            "homeToken",
            "homeTokenSealed",
        ] {
            assert!(body.get(key).is_none(), "{key} leaked: {body}");
        }
        for secret in [
            "glpat-env-secret",
            "env-sealed-secret",
            "ghp-bag-secret",
            "bag-sealed-secret",
            "home-token-secret",
            "home-token-sealed-secret",
        ] {
            assert!(!body.to_string().contains(secret), "{secret} leaked");
        }

        let (_, list) = call(state, get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(list, json!({"sessions": [expected]}));
    }

    #[test]
    fn manager_redacted_session_shape_is_pinned() {
        let visible = json!({
            "id": "s1",
            "name": "acme",
            "agent": "a",
            "backend": "nix",
            "status": "idle",
            "createdAt": "t",
            "creatorToken": "abc"
        });
        let full = json!({
            "id": "s1",
            "name": "acme",
            "agent": "a",
            "backend": "nix",
            "status": "idle",
            "createdAt": "t",
            "creatorToken": "abc",
            "progress": "the private diff",
            "work": {"prompt": "the private prompt", "context": {"mr": "secret context"}},
            "pendingTurn": {
                "key": "turn-1",
                "work": {"prompt": "the private prompt"}
            },
            "title": "private title"
        });
        let record = parse_record(&full, &["title"]);
        let manager = Token {
            manages: vec!["token:abc".into()],
            ..Token::default()
        };
        assert_eq!(
            serde_json::to_value(view_for(Some(&manager), record.clone())).unwrap(),
            visible
        );
        assert_eq!(
            serde_json::to_value(view_for(None, record.clone())).unwrap(),
            full
        );
        assert_eq!(
            serde_json::to_value(view_for(Some(&Token::administrative()), record)).unwrap(),
            full
        );
    }

    #[test]
    fn create_body_parser_reads_every_today_field_and_each_workdir_kind() {
        for workdir in [
            json!({"kind": "host", "path": "/host/project"}),
            json!({
                "kind": "clone",
                "url": "https://gitlab.com/a/b.git",
                "ref": "main",
                "depth": 12
            }),
            json!({"kind": "persistent", "name": "notes"}),
        ] {
            let raw = json!({
                "name": "s1",
                "agent": "echo",
                "backend": "nix",
                "work": {"prompt": "do it", "context": {"mr": 7}},
                "workdir": workdir,
                "guestWorkdir": "/home/dev/project",
                "env": {"GITLAB_TOKEN": "glpat-secret"},
                "workspace": "/home/dev/project",
                "pull": "always"
            });
            let body: CreateSessionRequest = serde_json::from_value(raw).unwrap();
            assert_eq!(body.name.as_deref(), Some("s1"));
            assert_eq!(body.agent, "echo");
            assert_eq!(body.backend.as_deref(), Some("nix"));
            assert_eq!(
                serde_json::to_value(&body.work).unwrap(),
                json!({"prompt": "do it", "context": {"mr": 7}})
            );
            assert_eq!(body.workdir, Some(workdir));
            assert_eq!(body.guest_workdir.as_deref(), Some("/home/dev/project"));
            assert_eq!(body.env.as_ref().unwrap()["GITLAB_TOKEN"], "glpat-secret");
            assert_eq!(body.workspace.as_deref(), Some("/home/dev/project"));
            assert_eq!(serde_json::to_value(body.pull).unwrap(), json!("always"));
        }
    }

    /// The CLI's body and a body carrying `env` from another caller go through
    /// the same request type and map to the same spec, save for the env the
    /// CLI never sends.
    #[test]
    fn cli_shaped_and_env_shaped_requests_parse_to_equal_specs() {
        let shared = json!({
            "name": "demo",
            "agent": "deepwriter:latest",
            "backend": "nix",
            "work": {"prompt": "do it", "context": {"mr": 7}},
            "workdir": {"kind": "clone", "url": "https://gitlab.com/a/b.git", "ref": "main"},
            "guestWorkdir": "/home/dev/project",
            "workspace": "/home/dev/project",
            "pull": "always"
        });
        let mut with_env = shared.clone();
        with_env["env"] = json!({
            "KIT_TOKEN_OPERATOR": "glpat-x",
            "KIT_SESSION_NAME": "agency-operator-c1"
        });
        with_env["unknownTopLevel"] = json!(true);

        let cli: CreateSessionRequest = serde_json::from_value(shared).unwrap();
        let other: CreateSessionRequest = serde_json::from_value(with_env).unwrap();
        let cli = spec_from_request(cli, "s1".into(), None, Some("tok-1".into()));
        let other = spec_from_request(other, "s1".into(), None, Some("tok-1".into()));

        assert_eq!(
            cli,
            SessionSpec {
                env: Default::default(),
                ..other.clone()
            },
            "every field they share maps to the same spec"
        );
        assert_eq!(cli.workspace.as_deref(), Some("/home/dev/project"));
        assert_eq!(cli.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert_eq!(
            serde_json::to_value(cli.pull).unwrap(),
            json!("always"),
            "pull reaches the spec"
        );
        assert_eq!(
            other.env,
            std::collections::BTreeMap::from([
                (
                    "KIT_SESSION_NAME".to_string(),
                    "agency-operator-c1".to_string()
                ),
                ("KIT_TOKEN_OPERATOR".to_string(), "glpat-x".to_string()),
            ]),
            "env reaches the spec"
        );
    }

    /// The npm client test's exact create body parses into the shared request
    /// with its env intact.
    #[test]
    fn the_npm_client_create_body_parses() {
        let body: CreateSessionRequest = serde_json::from_value(json!({
            "name": "n1",
            "agent": "agency-developer",
            "backend": "nix",
            "work": {"prompt": "hi", "context": {"role": "developer"}},
            "workdir": {"kind": "clone", "url": "https://example.com/repo.git", "ref": "main"},
            "env": {
                "KIT_TOKEN_OPERATOR": "glpat-x",
                "KIT_SESSION_NAME": "agency-operator-c1"
            }
        }))
        .unwrap();
        let spec = spec_from_request(body, "s1".into(), None, None);
        assert_eq!(spec.name.as_deref(), Some("n1"));
        assert_eq!(spec.agent, "agency-developer");
        assert_eq!(spec.env["KIT_TOKEN_OPERATOR"], "glpat-x");
        assert_eq!(
            serde_json::to_value(spec.workdir).unwrap(),
            json!({"kind": "clone", "url": "https://example.com/repo.git", "ref": "main"})
        );
    }

    #[tokio::test]
    async fn create_route_turns_each_workdir_kind_and_body_field_into_the_session() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        for (name, workdir) in [
            ("host", json!({"kind": "host", "path": "/host/project"})),
            (
                "clone",
                json!({
                    "kind": "clone",
                    "url": "https://gitlab.com/a/b.git",
                    "ref": "main",
                    "depth": 12
                }),
            ),
            ("persistent", json!({"kind": "persistent", "name": "notes"})),
        ] {
            let raw = json!({
                "name": name,
                "agent": "echo",
                "backend": "nix",
                "work": {"prompt": "do it", "context": {"mr": 7}},
                "workdir": workdir,
                "guestWorkdir": "/home/dev/project",
                "env": {"GITLAB_TOKEN": "glpat-secret"},
                "workspace": "/home/dev/project",
                "pull": "always"
            });
            let (status, created) = call(
                state.clone(),
                post("/v1/sessions", Some("global-token"), &raw.to_string()),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let keys: std::collections::BTreeSet<&str> = created
                .as_object()
                .expect("object")
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                [
                    "agent",
                    "backend",
                    "createdAt",
                    "id",
                    "name",
                    "status",
                    "work",
                    "workdir",
                    "workspace"
                ]
                .into_iter()
                .collect(),
                "{created}"
            );
            assert_eq!(created["name"], json!(name));
            assert_eq!(created["agent"], json!("echo"));
            assert_eq!(created["backend"], json!("nix"));
            assert_eq!(created["status"], json!("creating"));
            assert_eq!(
                created["work"],
                json!({"prompt": "do it", "context": {"mr": 7}})
            );
            assert_eq!(created["workdir"], workdir);
            assert_eq!(created["workspace"], json!("/home/dev/project"));
            assert!(!created.to_string().contains("glpat-secret"));

            let id = created["id"].as_str().unwrap();
            let record = state.registry.get(id).unwrap().unwrap();
            assert_eq!(
                serde_json::to_value(&record.work).unwrap(),
                json!({"prompt": "do it", "context": {"mr": 7}})
            );
            assert_eq!(serde_json::to_value(&record.workdir).unwrap(), workdir);
            assert_eq!(
                record.env.get("GITLAB_TOKEN").map(String::as_str),
                Some("glpat-secret")
            );
            assert_eq!(record.workspace.as_deref(), Some("/home/dev/project"));
        }
    }

    #[tokio::test]
    async fn malformed_workdir_still_answers_201_with_no_workdir() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        for (name, workdir) in [
            ("bad-kind", json!({"kind": "nope"})),
            (
                "bad-field",
                json!({"kind": "host", "path": "/x", "extra": 1}),
            ),
        ] {
            let raw = json!({
                "name": name,
                "agent": "echo",
                "workdir": workdir
            });
            let (status, created) = call(
                state.clone(),
                post("/v1/sessions", Some("global-token"), &raw.to_string()),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert!(
                created.get("workdir").is_none(),
                "a refused workdir is dropped from the response: {created}"
            );
            let id = created["id"].as_str().unwrap();
            let record = state.registry.get(id).unwrap().unwrap();
            assert!(
                record.workdir.is_none(),
                "the stored row carries no workdir; a real backend create is not reached here"
            );
        }
    }

    #[tokio::test]
    async fn unknown_top_level_create_key_is_ignored() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let raw = json!({
            "name": "with-future-key",
            "agent": "echo",
            "futureTopLevelKey": {"any": "shape"}
        });
        let (status, created) = call(
            state.clone(),
            post("/v1/sessions", Some("global-token"), &raw.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["name"], json!("with-future-key"));
        let id = created["id"].as_str().unwrap();
        let record = state.registry.get(id).unwrap().unwrap();
        assert!(!record.extra.contains_key("futureTopLevelKey"));
    }

    #[tokio::test]
    async fn create_refuses_env_naming_a_runtime_secret_with_400() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let raw = json!({
            "agent": "echo",
            "env": {"SOME_TOKEN": "global-token"}
        });
        let (status, body) = call(
            state.clone(),
            post("/v1/sessions", Some("global-token"), &raw.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.contains("SOME_TOKEN"), "{error}");
        assert!(!error.contains("global-token"), "the secret leaks: {error}");
        let (_, listed) = call(state, get("/v1/sessions", Some("global-token"))).await;
        assert_eq!(listed, json!({"sessions": []}), "no session was created");
    }

    fn seed_attach_session(
        dir: &std::path::Path,
        id: &str,
        name: Option<&str>,
        status: &str,
        tty: bool,
    ) {
        let home = dir.join("sessions").join(id).join("home");
        let workdir = dir.join("sessions").join(id).join("workdir");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        if tty {
            std::fs::write(
                home.join("runtime.json"),
                json!({"tty": {"command": ["bash", "-l"]}}).to_string(),
            )
            .unwrap();
        }
        let mut raw = json!({
            "id": id,
            "agent": "echo",
            "backend": "nix",
            "status": status,
            "createdAt": "2026-12-01T00:00:00.000Z",
            "fs": {
                "homeDir": home.to_string_lossy().into_owned(),
                "workdirHostPath": workdir.to_string_lossy().into_owned(),
                "guestWorkdir": rig_runtime_core::bwrap::GUEST_WORKDIR,
                "rootStorePath": "/nix/store/does-not-exist"
            }
        });
        if let Some(name) = name {
            raw["name"] = json!(name);
        }
        let record: SessionRecord = serde_json::from_value(raw).unwrap();
        upsert_record(dir, &record);
    }

    #[tokio::test]
    async fn attach_and_shell_bodies_are_pinned() {
        // Live session with a tty and a name.
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let id = "s-attach-tty";
        seed_attach_session(dir.path(), id, Some("attach-named"), "idle", true);
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/attach"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({
                "mode": "tty",
                "status": "idle",
                "sessionId": id,
                "name": "attach-named",
                "websocketPath": format!("/v1/sessions/{id}/attach/ws"),
                "live": true,
                "note": "no agent process",
                "tty": format!("/v1/sessions/{id}/tty/ws")
            })
        );
        // The shell route always sends a null tty and note.
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/shell"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({
                "mode": "tty",
                "status": "idle",
                "sessionId": id,
                "name": "attach-named",
                "websocketPath": format!("/v1/sessions/{id}/shell/ws"),
                "live": true,
                "note": null,
                "tty": null
            })
        );

        // Live session with no tty and no name.
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let id = "s-attach-plain";
        seed_attach_session(dir.path(), id, None, "idle", false);
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/attach"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({
                "mode": "tty",
                "status": "idle",
                "sessionId": id,
                "name": null,
                "websocketPath": format!("/v1/sessions/{id}/attach/ws"),
                "live": true,
                "note": "no agent process",
                "tty": null
            })
        );

        // A suspended session is still live enough to answer 200, not 409.
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let id = "s-attach-suspended";
        seed_attach_session(dir.path(), id, None, "suspended", false);
        let (status, body) = call(
            state.clone(),
            get(&format!("/v1/sessions/{id}/attach"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({
                "mode": "tty",
                "status": "suspended",
                "sessionId": id,
                "name": null,
                "websocketPath": format!("/v1/sessions/{id}/attach/ws"),
                "live": false,
                "note": "no agent process",
                "tty": null
            })
        );
    }

    #[tokio::test]
    async fn attach_and_shell_answer_409_plain_text_for_a_stopped_session() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let id = "s-stopped";
        seed_attach_session(dir.path(), id, None, "stopped", false);
        for route in ["attach", "shell"] {
            let (status, body) = call_raw(
                state.clone(),
                get(&format!("/v1/sessions/{id}/{route}"), Some("global-token")),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{route}: {body:?}");
            assert_eq!(body, format!("session {id} is stopped"), "{route}");
        }
    }

    #[tokio::test]
    async fn a_create_token_with_work_gets_its_work_back() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let token = crate::test_support::connect_token(&state).await;
        let (status, created) = call(
            state,
            post(
                "/v1/sessions",
                Some(&token),
                &json!({
                    "agent": "echo",
                    "work": { "prompt": "write a test" },
                })
                .to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["work"]["prompt"], json!("write a test"));
        assert_eq!(created["agent"], json!("echo"));
        for key in [
            "env",
            "envSealed",
            "bag",
            "bagSealed",
            "homeToken",
            "homeTokenSealed",
        ] {
            assert!(created.get(key).is_none(), "{key} leaked: {created}");
        }
    }

    #[tokio::test]
    async fn lifecycle_routes_answer_the_shared_view() {
        let dir = tempdir().unwrap();
        let state = test_state(dir.path());
        let mut record = parse_record(
            &json!({
                "id": "s-life",
                "name": "life",
                "agent": "echo",
                "backend": "test",
                "status": "idle",
                "createdAt": "2026-12-01T00:00:00.000Z"
            }),
            &[],
        );
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-life-secret".into());
        upsert_record(dir.path(), &record);
        for route in ["suspend", "resume", "stop"] {
            let (status, body) = call(
                state.clone(),
                post(
                    &format!("/v1/sessions/s-life/{route}"),
                    Some("global-token"),
                    "",
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{route}: {body}");
            assert_eq!(body["id"], json!("s-life"), "{route}");
            assert_eq!(body["agent"], json!("echo"), "{route}");
            assert!(!body.to_string().contains("glpat-life-secret"), "{route}");
            for key in [
                "env",
                "envSealed",
                "bag",
                "bagSealed",
                "homeToken",
                "homeTokenSealed",
            ] {
                assert!(body.get(key).is_none(), "{route} carries {key}: {body}");
            }
        }
    }
}
