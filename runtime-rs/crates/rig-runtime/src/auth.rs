//! Credential parsing and the middleware that guards the administrative routes.
//!
//! Every credential the runtime accepts is read here: the `Authorization:
//! Bearer` header, the web UI's token cookie, and the query keys a WebSocket
//! upgrade or browser navigation may carry. One [`authenticate`] resolves a
//! presented secret through the token store, so no surface compares secrets of
//! its own; a route authorizes by asking it for a [`Token`] and checking
//! scopes. [`require_bearer`] is the shared guard of every administrative route
//! group, and [`allows_unbound_scope`] is the one "administrative token, or a
//! session-unbound token carrying this scope" decision used by session creation
//! and closure push.

use axum::extract::State;
use axum::http::{header, HeaderMap};
use axum::middleware::Next;
use axum::response::Response;
use rig_runtime_core::tokens::{scope, Token};

use crate::reject::{self, not_found};
use crate::ws;
use crate::AppState;

pub(crate) async fn require_bearer(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let Some(token) = authenticate(&state, request.headers()) else {
        return reject::unauthorized();
    };
    if token.is_administrative() {
        return next.run(request).await;
    }
    // A token minted with `manages` lists, reads, stops and deletes the
    // sessions of its tenants, and enters none of them.
    if !token.manages.is_empty() {
        return match manage_route(request.method(), request.uri().path()) {
            Some(ManageRoute::List) => next.run(request).await,
            Some(ManageRoute::Session(target)) => match state.registry.resolve(&target) {
                Ok(Some(session)) if token.manages_session(&session) => next.run(request).await,
                _ => not_found("session", &target),
            },
            Some(ManageRoute::ByName(name)) => match state.registry.get_by_name(&name) {
                Ok(Some(session)) if token.manages_session(&session) => next.run(request).await,
                _ => not_found("session", &name),
            },
            None => reject::unauthorized(),
        };
    }
    // What `rig shell <session>` and `rig shell .` call, for a token that may
    // enter the session (`ws::may_enter`). One it may not enter reads as
    // missing, as on the ACP transport.
    match enter_route(request.method(), request.uri().path()) {
        Some(EnterRoute::List) if token.allows(scope::ACP) => next.run(request).await,
        Some(EnterRoute::Session(target)) if token.allows(scope::ACP) => {
            match state.registry.resolve(&target) {
                Ok(Some(session)) if ws::may_enter(&token, &session) => next.run(request).await,
                _ => not_found("session", &target),
            }
        }
        // What a program in a personal home deletes: a session its owner
        // reaches. Any other token leaves deleting to the administrator.
        Some(EnterRoute::Delete(target))
            if token.delegate_of().is_some() && token.allows(scope::ACP) =>
        {
            match state.registry.resolve(&target) {
                Ok(Some(session))
                    if ws::may_enter(&token, &session)
                        && !state.registry.homes().is_home(&session) =>
                {
                    next.run(request).await
                }
                _ => not_found("session", &target),
            }
        }
        // Checked on the record the handler serves: by name, not id first.
        Some(EnterRoute::ByName(name)) if token.allows(scope::ACP) => {
            match state.registry.get_by_name(&name) {
                Ok(Some(session)) if ws::may_enter(&token, &session) => next.run(request).await,
                _ => not_found("session", &name),
            }
        }
        _ => reject::unauthorized(),
    }
}

/// An administrative route a token that may enter a session also reaches.
#[derive(Debug, PartialEq)]
enum EnterRoute {
    /// `GET /v1/sessions`, answered with the sessions the token may enter.
    List,
    /// A read, the shell info or a resume of one session (id or name).
    Session(String),
    /// `DELETE /v1/sessions/{id}`.
    Delete(String),
    /// `GET /v1/sessions/by-name/{name}`.
    ByName(String),
}

/// A route a token minted with `manages` reaches.
#[derive(Debug, PartialEq)]
enum ManageRoute {
    /// `GET /v1/sessions`, answered with the sessions it manages.
    List,
    /// `GET` or `DELETE /v1/sessions/{id}`, `POST /v1/sessions/{id}/stop`.
    Session(String),
    /// `GET /v1/sessions/by-name/{name}`.
    ByName(String),
}

/// The decoded segments after `/v1/sessions` (which stays undecoded, like
/// axum's `Path`: a `+` stays a `+`), or `None` for any other path. Both
/// route parsers below read the same path the handler resolves.
fn session_segments(path: &str) -> Option<Vec<String>> {
    let path = path.strip_prefix("/v1").unwrap_or(path);
    let rest = path.strip_prefix("/sessions")?;
    Some(
        rest.split('/')
            .skip(1)
            .map(rig_core::core::url::percent_decode)
            .collect(),
    )
}

/// The raw first segment after `/v1/sessions/`, when `path` is a session route.
/// The segment stays undecoded here: a caller that resolves the session a
/// handler resolves decodes it itself.
pub(crate) fn session_path_segment(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/v1/sessions/")?;
    Some(rest.split('/').next().unwrap_or(""))
}

/// Whether a segment under `/v1/sessions/` names a session id: `by-name` and
/// `import` are sibling routes, not ids.
pub(crate) fn is_session_id_segment(segment: &str) -> bool {
    !segment.is_empty() && segment != "by-name" && segment != "import"
}

fn manage_route(method: &axum::http::Method, path: &str) -> Option<ManageRoute> {
    use axum::http::Method;
    let segments = session_segments(path)?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    match (method, segments.as_slice()) {
        (&Method::GET, []) | (&Method::GET, [""]) => Some(ManageRoute::List),
        (&Method::GET, ["by-name", name]) => Some(ManageRoute::ByName(name.to_string())),
        (&Method::GET, [id]) | (&Method::DELETE, [id]) | (&Method::POST, [id, "stop"])
            if is_session_id_segment(id) =>
        {
            Some(ManageRoute::Session(id.to_string()))
        }
        _ => None,
    }
}

fn enter_route(method: &axum::http::Method, path: &str) -> Option<EnterRoute> {
    use axum::http::Method;
    let segments = session_segments(path)?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    match (method, segments.as_slice()) {
        (&Method::GET, []) | (&Method::GET, [""]) => Some(EnterRoute::List),
        (&Method::GET, ["by-name", name]) => Some(EnterRoute::ByName(name.to_string())),
        (&Method::GET, [id]) | (&Method::GET, [id, "shell"]) | (&Method::POST, [id, "resume"])
            if is_session_id_segment(id) =>
        {
            Some(EnterRoute::Session(id.to_string()))
        }
        (&Method::DELETE, [id]) if is_session_id_segment(id) => {
            Some(EnterRoute::Delete(id.to_string()))
        }
        _ => None,
    }
}

/// The secret presented on this request: `Authorization: Bearer` or the token
/// cookie. Resolving it is [`authenticate`]'s job, not this function's.
pub(crate) fn presented_credential(headers: &HeaderMap) -> Option<String> {
    if let Some(bearer) = bearer_credential(headers) {
        return Some(bearer);
    }
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())?;
    rig_runtime_core::web::read_cookie(Some(cookie), rig_runtime_core::web::TOKEN_COOKIE)
}

/// The `Authorization: Bearer` secret alone, without the cookie fallback.
pub(crate) fn bearer_credential(headers: &HeaderMap) -> Option<String> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())?;
    value
        .strip_prefix("Bearer ")
        .map(|bearer| bearer.trim().to_string())
}

/// The query-string keys a credential may arrive on. A WebSocket upgrade and a
/// browser navigation cannot set an `Authorization` header, so both take the
/// token in the URL; the list lives here so no surface guesses at it.
pub(crate) const CREDENTIAL_QUERY_KEYS: [&str; 2] = ["access_token", "token"];

/// Read a credential out of a raw query string.
pub(crate) fn query_credential(query: &str) -> Option<&str> {
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if CREDENTIAL_QUERY_KEYS.contains(&key) {
            return Some(value);
        }
    }
    None
}

/// Resolve the credential on this request through the one token store. Every
/// route authorizes by asking this for a [`Token`] and then checking scopes, so
/// there is no second place where a secret is compared.
pub(crate) fn authenticate(state: &AppState, headers: &HeaderMap) -> Option<Token> {
    state.tokens.validate(&presented_credential(headers)?)
}

/// The administrative credential, and only it. A session-bound token never
/// satisfies this, whatever scopes it was minted with.
pub(crate) fn authorized_admin(state: &AppState, headers: &HeaderMap) -> bool {
    authenticate(state, headers).is_some_and(|token| token.is_administrative())
}

/// "The administrative token, or a session-unbound token carrying `scope`."
/// A session-bound token never satisfies this, whatever it was minted with:
/// session creation and closure push both ask this one predicate.
pub(crate) fn allows_unbound_scope(token: &Token, scope: &str) -> bool {
    token.is_administrative() || (token.session_id.is_none() && token.allows(scope))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{call, get, seed_session_with_fs, test_state};
    use axum::http::StatusCode;
    use rig_runtime_core::tokens::TokenSpec;

    /// Every scope against the routes that exist today. The matrix is the guard
    /// for the one-token-model refactor: a route that stops checking a scope, or
    /// a token that starts satisfying one it was not minted with, fails here.
    #[test]
    fn enter_routes_are_the_ones_rig_shell_calls() {
        use axum::http::Method;
        assert_eq!(
            enter_route(&Method::GET, "/sessions"),
            Some(EnterRoute::List)
        );
        assert_eq!(
            enter_route(&Method::GET, "/v1/sessions"),
            Some(EnterRoute::List)
        );
        for (method, path) in [
            (Method::GET, "/sessions/s1"),
            (Method::GET, "/sessions/s1/shell"),
            (Method::POST, "/sessions/s1/resume"),
        ] {
            assert_eq!(
                enter_route(&method, path),
                Some(EnterRoute::Session("s1".to_string())),
                "{method} {path}"
            );
        }
        assert_eq!(
            enter_route(&Method::GET, "/sessions/by-name/s1"),
            Some(EnterRoute::ByName("s1".to_string()))
        );
        assert_eq!(
            enter_route(&Method::GET, "/sessions/by-name/a%20b"),
            Some(EnterRoute::ByName("a b".to_string()))
        );
        // `+` is not a space in a path: the handler sees `a+b`.
        assert_eq!(
            enter_route(&Method::GET, "/sessions/a+b"),
            Some(EnterRoute::Session("a+b".to_string()))
        );
        assert_eq!(
            enter_route(&Method::DELETE, "/v1/sessions/s1"),
            Some(EnterRoute::Delete("s1".to_string()))
        );
        for (method, path) in [
            (Method::DELETE, "/sessions/s1/token"),
            (Method::DELETE, "/sessions"),
            (Method::POST, "/sessions/s1/stop"),
            (Method::POST, "/sessions/s1/export"),
            (Method::GET, "/sessions/s1/attach"),
            (Method::POST, "/sessions/s1/token"),
            (Method::POST, "/sessions/import"),
            (Method::POST, "/gc"),
            (Method::GET, "/tokens"),
        ] {
            assert_eq!(enter_route(&method, path), None, "{method} {path}");
        }
    }

    #[test]
    fn a_managing_token_reaches_reads_stops_and_deletes_only() {
        use axum::http::Method;
        assert_eq!(
            manage_route(&Method::GET, "/v1/sessions"),
            Some(ManageRoute::List)
        );
        for (method, path) in [
            (Method::GET, "/v1/sessions/s1"),
            (Method::DELETE, "/v1/sessions/s1"),
            (Method::POST, "/v1/sessions/s1/stop"),
        ] {
            assert_eq!(
                manage_route(&method, path),
                Some(ManageRoute::Session("s1".to_string())),
                "{method} {path}"
            );
        }
        assert_eq!(
            manage_route(&Method::GET, "/v1/sessions/by-name/a%20b"),
            Some(ManageRoute::ByName("a b".to_string()))
        );
        for (method, path) in [
            (Method::POST, "/v1/sessions"),
            (Method::POST, "/v1/sessions/s1/resume"),
            (Method::POST, "/v1/sessions/s1/acp"),
            (Method::GET, "/v1/sessions/s1/shell"),
            (Method::POST, "/v1/sessions/import"),
            (Method::GET, "/v1/tokens"),
        ] {
            assert_eq!(manage_route(&method, path), None, "{method} {path}");
        }
    }

    /// A home token deletes the sessions its owner owns, and no others; the
    /// owner's own token deletes none.
    #[tokio::test]
    async fn only_a_home_token_deletes_what_it_reaches() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let bags = state.tokens.jwt().unwrap();
        let request = serde_json::from_value(serde_json::json!({
            "label": "owner", "scopes": [scope::ACP],
        }));
        let owner = bags
            .mint(&Token::administrative(), request.unwrap())
            .unwrap();
        let home = bags.mint_delegate(&owner.jti, "home").unwrap();
        let (own, home_jti, home) = (owner.token, home.jti, home.token);
        let owner = owner.jti.as_str();
        let seed = |jti: Option<&str>, is_home: bool| {
            let id = seed_session_with_fs(&state, dir.path(), dir.path(), dir.path());
            let mut record = state.registry.get(&id).unwrap().unwrap();
            record.token_jti = jti.map(str::to_string);
            let store = rig_runtime_core::store::SessionStore::open(dir.path()).unwrap();
            store.upsert(&record).unwrap();
            if is_home {
                store.set_home_token(&id, "secret", &home_jti).unwrap();
            }
            id
        };
        let mine = seed(Some(owner), false);
        let theirs = seed(Some("someone-else"), false);
        let the_home = seed(Some(owner), true);
        let delete = |id: &str, token: &str| {
            call(
                state.clone(),
                axum::http::Request::delete(format!("/v1/sessions/{id}"))
                    .header("authorization", format!("Bearer {token}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
        };
        assert_eq!(delete(&mine, &own).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(delete(&theirs, &home).await.0, StatusCode::NOT_FOUND);
        assert_eq!(delete(&the_home, &home).await.0, StatusCode::NOT_FOUND);
        assert_eq!(delete(&mine, &home).await.0, StatusCode::NO_CONTENT);
        assert!(state.registry.get(&mine).unwrap().is_none());
        assert!(state.registry.get(&theirs).unwrap().is_some());
    }

    /// `rig shell <session>` and `rig shell .` with a token that may enter
    /// the session: its info, the session, the listing, the WebSocket.
    #[tokio::test]
    async fn a_token_that_may_enter_a_session_opens_its_shell() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let id = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let other = seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let acp = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::ACP], 60_000))
            .token;
        let context = state
            .tokens
            .mint(TokenSpec::session(&id, &[scope::CONTEXT], 60_000))
            .token;

        for uri in [
            format!("/v1/sessions/{id}"),
            format!("/v1/sessions/{id}/shell"),
        ] {
            let (status, _) = call(state.clone(), get(&uri, Some(&acp))).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let (status, _) = call(state.clone(), get(&uri, Some(&context))).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        }
        // Another session reads as missing.
        let (status, _) = call(
            state.clone(),
            get(&format!("/v1/sessions/{other}/shell"), Some(&acp)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let query: std::collections::HashMap<String, String> =
            [("access_token".to_string(), acp.clone())].into();
        assert!(ws::enterable_for_test(&state, &id, &query).is_ok());
        assert!(ws::enterable_for_test(&state, &other, &query).is_err());
        let query: std::collections::HashMap<String, String> =
            [("access_token".to_string(), context)].into();
        assert!(ws::enterable_for_test(&state, &id, &query).is_err());
    }
}
