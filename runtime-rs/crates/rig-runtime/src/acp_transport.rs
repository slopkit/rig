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

use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, InitializeRequest, InitializeResponse,
    LoadSessionRequest, LoadSessionResponse, NewSessionRequest, NewSessionResponse, PromptRequest,
    PromptResponse, SessionId, SessionNotification, SessionUpdate, StopReason,
};
use agent_client_protocol::{on_receive_request, Agent, ConnectTo};
use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};
use rig_runtime_core::session::SessionSpec;
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::web::SessionTokenStore;
use tower::ServiceExt;

use crate::AppState;

/// Scope a session token must carry to authorize the ACP transport.
pub const ACP_SCOPE: &str = "acp";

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
    default_agent: Option<String>,
    session_tokens: Arc<SessionTokenStore>,
) -> Router {
    build_router(registry, default_agent, session_tokens, AcpScope::Global)
}

fn build_router(
    registry: Arc<SessionRegistry>,
    default_agent: Option<String>,
    session_tokens: Arc<SessionTokenStore>,
    scope: AcpScope,
) -> Router {
    let scope = Arc::new(Mutex::new(scope));
    let server = AcpHttpServer::new(move || {
        build_agent(
            registry.clone(),
            default_agent.clone(),
            session_tokens.clone(),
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
    if crate::authorized(&state.token, request.headers()) {
        return select_subprotocol(next.run(request).await, protocol.as_deref());
    }
    let Some(scope) = ws_scope(
        &state.session_tokens,
        request.headers(),
        request.uri().query().unwrap_or(""),
    ) else {
        return (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    };
    let router = build_router(
        state.registry.clone(),
        state.default_agent.clone(),
        state.session_tokens.clone(),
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
fn ws_scope(tokens: &SessionTokenStore, headers: &HeaderMap, query: &str) -> Option<AcpScope> {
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
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key == "access_token" || key == "token" {
            return session_scope(tokens, value);
        }
    }
    None
}

fn session_scope(tokens: &SessionTokenStore, token: &str) -> Option<AcpScope> {
    let token = tokens.validate_session_token(token)?;
    if token.has_scope(ACP_SCOPE) {
        Some(AcpScope::Session(token.session_id))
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
fn allowed_session(scope: &SharedScope) -> Result<Option<String>, agent_client_protocol::Error> {
    match &*scope.lock().expect("acp scope") {
        AcpScope::Global => Ok(None),
        AcpScope::Session(session) => Ok(Some(session.clone())),
        AcpScope::FirstMessage => Err(agent_client_protocol::Error::invalid_params()
            .data("authorize with a session token in initialize._meta before any session call")),
    }
}

fn check_session(
    scope: &SharedScope,
    session: &SessionId,
) -> Result<(), agent_client_protocol::Error> {
    let requested = session.to_string();
    match allowed_session(scope)? {
        Some(allowed) if allowed != requested => {
            Err(agent_client_protocol::Error::invalid_params().data(format!(
                "session token is scoped to {allowed}, not {requested}"
            )))
        }
        _ => Ok(()),
    }
}

fn build_agent(
    registry: Arc<SessionRegistry>,
    default_agent: Option<String>,
    session_tokens: Arc<SessionTokenStore>,
    scope: SharedScope,
) -> impl ConnectTo<agent_client_protocol::Client> {
    let new_registry = registry.clone();
    let new_default = default_agent.clone();
    let new_scope = scope.clone();
    let initialize_scope = scope.clone();
    let initialize_tokens = session_tokens.clone();
    let load_registry = registry.clone();
    let load_scope = scope.clone();
    let prompt_registry = registry.clone();
    let prompt_scope = scope.clone();
    let cancel_scope = scope.clone();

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
                        return Err(agent_client_protocol::Error::invalid_params()
                            .data("initialize must carry _meta.sessionToken"));
                    };
                    match initialize_tokens.validate_session_token(token) {
                        Some(session) if session.has_scope(ACP_SCOPE) => {
                            *initialize_scope.lock().expect("acp scope") =
                                AcpScope::Session(session.session_id);
                        }
                        Some(_) => {
                            return Err(agent_client_protocol::Error::invalid_params()
                                .data("session token is missing the acp scope"));
                        }
                        None => {
                            return Err(agent_client_protocol::Error::invalid_params()
                                .data("invalid or expired session token"));
                        }
                    }
                }
                responder.respond(
                    InitializeResponse::new(req.protocol_version)
                        .agent_capabilities(AgentCapabilities::new().load_session(true)),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_req: NewSessionRequest, responder, _cx| {
                // A session token is bound to an existing session; it may not
                // create new sessions.
                match allowed_session(&new_scope) {
                    Ok(None) => {}
                    Ok(Some(_)) => {
                        return Err(agent_client_protocol::Error::invalid_params()
                            .data("session token cannot create sessions"));
                    }
                    Err(err) => return Err(err),
                }
                let registry = new_registry.clone();
                let agent = new_default
                    .clone()
                    .unwrap_or_else(|| "deepwriter".to_string());
                let mut spec = SessionSpec {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: None,
                    agent,
                    backend: "nix".to_string(),
                    work: None,
                    workdir: None,
                    env: Default::default(),
                };
                match registry.create(&mut spec).await {
                    Ok(record) => {
                        responder.respond(NewSessionResponse::new(SessionId::from(record.id)))
                    }
                    Err(err) => {
                        Err(agent_client_protocol::Error::internal_error().data(err.message))
                    }
                }
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: LoadSessionRequest, responder, cx| {
                check_session(&load_scope, &req.session_id)?;
                let registry = load_registry.clone();
                let id = req.session_id.to_string();
                if registry.get(&id).ok().flatten().is_none() {
                    return Err(agent_client_protocol::Error::invalid_params()
                        .data(format!("unknown session {id}")));
                }
                for update in registry.bridge().transcript(&id) {
                    if let Ok(typed) = serde_json::from_value::<SessionUpdate>(update.update) {
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            typed,
                        ));
                    }
                }
                responder.respond(LoadSessionResponse::new())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: PromptRequest, responder, cx| {
                check_session(&prompt_scope, &req.session_id)?;
                let registry = prompt_registry.clone();
                let id = req.session_id.to_string();
                let Some(session) = registry.get(&id).ok().flatten() else {
                    return Err(agent_client_protocol::Error::invalid_params()
                        .data(format!("unknown session {id}")));
                };
                let prompt = prompt_text(&req);
                // Clear stale pending updates so only this turn's are streamed.
                let _ = registry.bridge().drain_updates(&id);
                let result = registry.run_turn_and_wait(session, prompt).await;
                // Stream the turn's updates as `session/update` notifications so
                // the transcript client renders them live (not only on reload).
                for update in registry.bridge().drain_updates(&id) {
                    if let Ok(typed) = serde_json::from_value::<SessionUpdate>(update.update) {
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            typed,
                        ));
                    }
                }
                // A failed turn is an error, not a refusal: surface it so the
                // client can mark the turn failed instead of reading a normal
                // (often empty) reply. The error-marked transcript chunk was
                // streamed above and carries the detail.
                if result.stop_reason == "error" {
                    return Err(agent_client_protocol::Error::internal_error().data(result.output));
                }
                responder.respond(PromptResponse::new(StopReason::EndTurn))
            },
            on_receive_request!(),
        )
        .on_receive_notification(
            async move |notif: CancelNotification, _cx| {
                // A scoped connection may only cancel its own session; a
                // cross-session cancel is dropped rather than surfaced.
                let _ = check_session(&cancel_scope, &notif.session_id);
                Ok::<(), agent_client_protocol::Error>(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::HeaderValue;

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
        let store = SessionTokenStore::default();
        let minted = store.mint_session_token("s1", vec![ACP_SCOPE.into()], 60_000);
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
        let store = SessionTokenStore::default();
        let minted = store.mint_session_token("s2", vec![ACP_SCOPE.into()], 60_000);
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
        let store = SessionTokenStore::default();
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

        let rejected = select_subprotocol(
            (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response(),
            Some("rig.acp.first-message"),
        );
        assert!(rejected
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .is_none());
    }

    #[test]
    fn expired_tokens_and_missing_scope_are_rejected() {
        let store = SessionTokenStore::default();
        let expired = store.mint_session_token("s1", vec![ACP_SCOPE.into()], -1);
        let no_scope = store.mint_session_token("s1", vec!["read".into()], 60_000);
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

    #[test]
    fn check_session_allows_own_session_only() {
        let scoped: SharedScope = Arc::new(Mutex::new(AcpScope::Session("s1".into())));
        assert!(check_session(&scoped, &SessionId::from("s1".to_string())).is_ok());
        assert!(check_session(&scoped, &SessionId::from("s2".to_string())).is_err());

        let global: SharedScope = Arc::new(Mutex::new(AcpScope::Global));
        assert!(check_session(&global, &SessionId::from("anything".to_string())).is_ok());

        let unbound: SharedScope = Arc::new(Mutex::new(AcpScope::FirstMessage));
        assert!(check_session(&unbound, &SessionId::from("s1".to_string())).is_err());
    }
}
