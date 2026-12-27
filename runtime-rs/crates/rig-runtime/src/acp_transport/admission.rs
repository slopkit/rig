//! ACP transport admission: credentials, scope, WebSocket subprotocol and the
//! per-token HTTP router cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::v1::SessionId;
use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Router,
};
use rig_runtime_core::session::SessionRecord;
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::tokens::{scope, Token, TokenStore, ADMIN_OWNER};
use tower::ServiceExt;

use crate::AppState;

use super::operations::build_agent;
use super::AcpScope;
use super::{internal_error, invalid_params};

/// WebSocket subprotocol carrying a session token: `rig.acp.token.<token>`.
const WS_TOKEN_PROTOCOL_PREFIX: &str = "rig.acp.token.";
/// WebSocket subprotocol that tells the server the token arrives in the first
/// ACP message (`initialize._meta.sessionToken`) instead of the handshake.
const WS_FIRST_MESSAGE_PROTOCOL: &str = "rig.acp.first-message";
/// Key inside ACP `_meta` carrying a session token on the first message.
pub(super) const META_SESSION_TOKEN: &str = "sessionToken";

pub(super) type SharedScope = Arc<Mutex<AcpScope>>;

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
pub(super) fn ws_scope(tokens: &TokenStore, headers: &HeaderMap, query: &str) -> Option<AcpScope> {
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
pub(super) fn token_scope(token: Token) -> Option<AcpScope> {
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
pub(super) fn allowed_session(
    shared: &SharedScope,
) -> Result<Option<String>, agent_client_protocol::Error> {
    match &*shared.lock().expect("acp scope") {
        AcpScope::Global | AcpScope::Caller(_) => Ok(None),
        AcpScope::Session(session) => Ok(Some(session.clone())),
        AcpScope::FirstMessage => Err(invalid_params(
            "authorize with a session token in initialize._meta before any session call",
        )),
    }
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
pub(super) fn authorized_session(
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
pub(super) fn caller_of(shared: &SharedScope) -> Option<Token> {
    match &*shared.lock().expect("acp scope") {
        AcpScope::Caller(token) => Some((**token).clone()),
        _ => None,
    }
}

/// Who a session this connection creates is created by
/// ([`Token::creator_id`]); `None` when it can create none.
pub(super) fn creator_of(shared: &SharedScope) -> Option<String> {
    match &*shared.lock().expect("acp scope") {
        AcpScope::Global => Some(ADMIN_OWNER.to_string()),
        AcpScope::Caller(token) => token.creator_id(),
        AcpScope::FirstMessage | AcpScope::Session(_) => None,
    }
}

/// Whether a caller may reach `record`: the sessions it created
/// ([`Token::reaches_session`], the rule every surface shares).
pub(super) fn reaches(token: &Token, record: &SessionRecord) -> bool {
    token.reaches_session(record)
}

/// Record this connection's token as the creator of the session it just made.
pub(super) fn adopt_acp_creator(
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

/// The bag a session `caller` creates receives.
pub(super) fn caller_bag(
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
pub(super) fn reseal(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp_transport::test_support::{session_record, upgrade_headers};
    use crate::router;
    use crate::test_support::{acp_answer, acp_post, call, delete, mint_jwt, put, test_state};
    use axum::body::Body;
    use axum::http::header;
    use axum::http::header::HeaderValue;
    use axum::http::Request;
    use axum::http::StatusCode;
    use rig_runtime_core::store::SessionStore;
    use serde_json::json;
    use tower::ServiceExt;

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

    /// The per-token HTTP router cache is bounded: past `MAX` tokens the
    /// least recently used router (and its connections) goes, while a router
    /// touched since stays.
    #[test]
    fn http_router_cache_bounds_routers_and_evicts_the_least_recently_used() {
        use std::cell::Cell;
        use std::time::Duration;

        let cache = HttpRouters::default();
        let builds = Cell::new(0usize);
        let build = || {
            builds.set(builds.get() + 1);
            Router::new()
        };

        let _ = cache.get_or_build("oldest", build);
        std::thread::sleep(Duration::from_millis(2));
        let _ = cache.get_or_build("keep", build);
        std::thread::sleep(Duration::from_millis(2));
        for i in 0..HttpRouters::MAX - 2 {
            let _ = cache.get_or_build(&format!("token-{i}"), build);
        }
        assert_eq!(cache.len(), HttpRouters::MAX);

        // Touch "keep" so "oldest" is the least recently used router.
        std::thread::sleep(Duration::from_millis(2));
        let before = builds.get();
        let _ = cache.get_or_build("keep", build);
        assert_eq!(builds.get(), before, "a cached router is reused");

        // One more token evicts the least recently used router.
        let _ = cache.get_or_build("new", build);
        assert_eq!(cache.len(), HttpRouters::MAX);

        let before = builds.get();
        let _ = cache.get_or_build("keep", build);
        assert_eq!(builds.get(), before, "the touched router survived");

        let before = builds.get();
        let _ = cache.get_or_build("oldest", build);
        assert_eq!(
            builds.get(),
            before + 1,
            "the oldest untouched router was evicted"
        );
    }

    /// A token that no longer validates reaches no cached router and drops it.
    #[tokio::test]
    async fn a_revoked_token_forgets_its_cached_router() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (token, jti) = mint_jwt(&state, json!({"label": "editor", "scopes": ["acp"]})).await;
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": 1}});

        let response = router(state.clone())
            .oneshot(acp_post(&token, None, initialize.clone()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(state.acp_http.len(), 1, "one router for the token");

        let (status, _) = call(
            state.clone(),
            delete(&format!("/v1/tokens/{jti}"), Some("global-token")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = call(state.clone(), acp_post(&token, None, initialize)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            state.acp_http.len(),
            0,
            "a revoked token's cached router is forgotten"
        );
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
