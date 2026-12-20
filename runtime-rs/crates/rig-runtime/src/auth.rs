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
use rig_runtime_core::tokens::Token;

use crate::reject;
use crate::AppState;

pub(crate) async fn require_bearer(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if authorized_admin(&state, request.headers()) {
        next.run(request).await
    } else {
        reject::unauthorized()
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
