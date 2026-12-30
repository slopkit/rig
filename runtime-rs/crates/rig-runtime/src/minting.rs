//! Token and ticket minting: session tokens, login tickets, connect tickets.
//!
//! `POST /v1/sessions/{id}/token`, `POST /v1/login-tickets` and
//! `POST /v1/connect-tickets` are administrative (bearer-guarded).
//! `POST /v1/connect-tickets/redeem` is public: the one-time ticket is the
//! credential, and redeeming it yields a durable scoped token, never the
//! administrative secret. Relative paths: the entry point nests this group
//! under `/v1`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use axum::Router;
use rig_runtime_core::tokens::{scope, MintedToken, TokenSpec, TokenStore};
use serde::Deserialize;
use serde_json::json;

use crate::reject::{internal, not_found};
use crate::AppState;

/// Scopes a connect ticket redeems into. Enough to create sessions and drive
/// them from an editor; not enough to stop someone else's work or touch GC.
const CONNECT_SCOPES: [&str; 5] = [
    scope::SESSION_CREATE,
    scope::ACP,
    scope::CONTEXT,
    scope::GIT,
    scope::UPLOAD,
];

/// Lifetime of a redeemed connect token (30 days).
const CONNECT_TOKEN_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// The JSON body a minted token answers with: its secret, the session it is
/// bound to when it has one, its scopes and its expiry. The device-token route
/// adds its runner key beside it.
pub(crate) fn minted_token_body(minted: &MintedToken) -> serde_json::Value {
    let mut body = serde_json::Map::new();
    body.insert("token".into(), json!(minted.token));
    if let Some(session_id) = &minted.record.session_id {
        body.insert("sessionId".into(), json!(session_id));
    }
    body.insert("scopes".into(), json!(minted.record.scopes));
    body.insert("expiresAt".into(), json!(minted.record.expires_at));
    serde_json::Value::Object(body)
}

#[derive(Deserialize, Default)]
struct ConnectTicketBody {
    /// A session (id or name) to hand to the token the ticket redeems into:
    /// the session page's "Connect an editor" sends it, so the pinned
    /// `rig acp --session` reaches a session that token did not create.
    #[serde(default)]
    session: Option<String>,
}

/// `POST /v1/connect-tickets` — mint a one-time ticket an editor link carries.
///
/// A URL ends up in history and logs, so a ticket is the only credential that may
/// travel in one. Redeeming it yields a scoped token, never the administrative
/// secret. With `{ "session": … }` the token also reaches that session.
async fn mint_connect_ticket(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    // No body (what older pages and the CLI send) mints a plain ticket.
    let body: ConnectTicketBody = if body.iter().all(u8::is_ascii_whitespace) {
        ConnectTicketBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(err) => {
                return (StatusCode::BAD_REQUEST, format!("invalid body: {err}\n")).into_response()
            }
        }
    };
    let handed = match body.session.as_deref().filter(|s| !s.is_empty()) {
        Some(session) => match state.registry.resolve(session) {
            Ok(Some(record)) => Some(record.id),
            Ok(None) => return not_found("session", session),
            Err(err) => return internal(err),
        },
        None => None,
    };
    let mut spec = TokenSpec::ticket(&CONNECT_SCOPES, TokenStore::DEFAULT_TICKET_TTL_MS);
    // A ticket is never validated as a reusable token, so the session it
    // names is a note for the redeem, not a binding.
    spec.session_id = handed;
    let minted = state.tokens.mint(spec);
    (
        StatusCode::CREATED,
        Json(json!({
            "ticket": minted.token,
            "expiresAt": minted.record.expires_at,
            "scopes": CONNECT_SCOPES,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct RedeemTicketBody {
    ticket: String,
}

/// `POST /v1/connect-tickets/redeem` — trade a ticket for a scoped token. This
/// route has no bearer requirement: the ticket is the credential, it is good for
/// one use, and it expires.
async fn redeem_connect_ticket(
    State(state): State<AppState>,
    Json(body): Json<RedeemTicketBody>,
) -> Response {
    let Some(ticket) = state.tokens.redeem(&body.ticket) else {
        return (
            StatusCode::UNAUTHORIZED,
            "ticket is invalid or already used\n",
        )
            .into_response();
    };
    let scopes: Vec<&str> = CONNECT_SCOPES
        .into_iter()
        .filter(|scope| ticket.allows(scope))
        .collect();
    if scopes.len() != CONNECT_SCOPES.len() {
        return (StatusCode::UNAUTHORIZED, "ticket is not a connect ticket\n").into_response();
    }
    // Durable: an editor configured from a connect link keeps working across a
    // runtime restart.
    let minted = match state.tokens.mint_durable(
        TokenSpec {
            session_id: None,
            scopes: CONNECT_SCOPES.iter().map(|s| s.to_string()).collect(),
            ttl_ms: CONNECT_TOKEN_TTL_MS,
            one_time: false,
        },
        "editor connect link",
    ) {
        Ok(minted) => minted,
        Err(err) => return internal(err),
    };
    // A ticket from a session's page hands that session to the new token.
    if let (Some(session), Some(id)) = (&ticket.session_id, &minted.record.opaque_id) {
        if let Err(err) = state.registry.hand_to(session, id) {
            return internal(err);
        }
    }
    (StatusCode::CREATED, Json(minted_token_body(&minted))).into_response()
}

/// Request body for minting a session token. Both fields are optional; the
/// scopes default to the ACP transport scope and the TTL to the recommended
/// five minutes (clamped to one hour).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MintTokenBody {
    scopes: Option<Vec<String>>,
    ttl_ms: Option<i64>,
}

/// `POST /v1/sessions/{id}/token` — bearer-authenticated mint of a short-lived,
/// session-scoped opaque token. The token is reusable until it expires and can
/// authorize any transport; revoking the session drops it.
async fn mint_session_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let body: MintTokenBody = if body.is_empty() {
        MintTokenBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => {
                return (StatusCode::BAD_REQUEST, "invalid JSON body\n").into_response();
            }
        }
    };
    let session = match state.registry.resolve(&id) {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session", &id),
        Err(err) => return internal(err),
    };
    let scopes: Vec<String> = body
        .scopes
        .filter(|scopes| !scopes.is_empty())
        .unwrap_or_else(|| {
            vec![
                scope::ACP.to_string(),
                scope::CONTEXT.to_string(),
                scope::GIT.to_string(),
            ]
        });
    // The wildcard belongs to the administrative token that configuration
    // supplies. A caller cannot mint their way into it.
    if scopes.iter().any(|scope| scope == scope::ALL) {
        return (
            StatusCode::BAD_REQUEST,
            format!("the {} scope cannot be minted\n", scope::ALL),
        )
            .into_response();
    }
    let ttl_ms = body
        .ttl_ms
        .unwrap_or(state.tokens.default_ttl_ms())
        .clamp(1_000, TokenStore::MAX_SESSION_TTL_MS);
    let minted = state.tokens.mint(TokenSpec::session(
        &session.id,
        &scope_refs(&scopes),
        ttl_ms,
    ));
    (StatusCode::CREATED, Json(minted_token_body(&minted))).into_response()
}

/// Borrow a `Vec<String>` of scopes as `&[&str]` for [`TokenSpec`]. Minting from
/// names is the common case; the endpoint takes them from a request body.
fn scope_refs(scopes: &[String]) -> Vec<&str> {
    scopes.iter().map(String::as_str).collect()
}

/// `POST /v1/login-tickets` — bearer-authenticated mint of a strictly one-time
/// login ticket for the built-in web UI. The CLI puts it in a session link.
///
/// Deprecated for removal. It exists only for the legacy one-time login flow:
/// the `rig` CLI (`rig session create` → `RuntimeClient::create_login_ticket`)
/// prints it as `?login=<ticket>`, and the hosted web UI redeems it into the
/// `rig-runtime-token` cookie. Remove this endpoint (and the client method) when
/// those callers move to session tokens.
#[deprecated(note = "legacy one-time login link; use a session token instead")]
async fn mint_login_ticket(State(state): State<AppState>) -> Response {
    let minted = state.tokens.mint(TokenSpec::ticket(
        &[scope::WEB],
        TokenStore::DEFAULT_TICKET_TTL_MS,
    ));
    (StatusCode::CREATED, Json(json!({ "token": minted.token }))).into_response()
}

/// The bearer-guarded mints plus the public ticket redemption, which sits
/// outside the bearer layer because the ticket is the credential. Relative
/// paths: the entry point nests this group under `/v1`.
#[allow(deprecated)] // routes the deprecated login-ticket mint for the legacy UI link
pub(crate) fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/sessions/{id}/token", post(mint_session_token))
        .route("/login-tickets", post(mint_login_ticket))
        .route("/connect-tickets", post(mint_connect_ticket))
        .route_layer(middleware::from_fn_with_state(
            state,
            crate::auth::require_bearer,
        ))
        // The ticket is the credential here, so this route sits outside the
        // bearer layer on purpose.
        .merge(Router::new().route("/connect-tickets/redeem", post(redeem_connect_ticket)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{call, get, post, seed_session, test_state};
    use axum::http::StatusCode;
    use serde_json::json;

    #[tokio::test]
    async fn the_wildcard_scope_cannot_be_minted() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);
        let (status, _) = call(
            state,
            post(
                &format!("/v1/sessions/{id}/token"),
                Some("global-token"),
                r#"{"scopes":["*"]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_connect_ticket_redeems_into_a_scoped_token_once() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());

        let (status, body) = call(
            state.clone(),
            post("/v1/connect-tickets", Some("global-token"), ""),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let ticket = body["ticket"].as_str().expect("ticket").to_string();
        assert_eq!(
            body["scopes"],
            json!(["session:create", "acp", "context", "git", "upload"])
        );

        let (status, body) = call(
            state.clone(),
            post(
                "/v1/connect-tickets/redeem",
                None,
                &json!({ "ticket": ticket }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "the ticket is the credential");
        let token = body["token"].as_str().expect("token").to_string();

        // The token creates a session...
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/sessions",
                Some(&token),
                &json!({ "agent": "deepwriter" }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        // ...lists the sessions it may enter (with `acp`, the ones it
        // created)...
        let (status, body) = call(state.clone(), get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sessions"].as_array().map(Vec::len), Some(1));
        // ...and nothing administrative.
        let (status, _) = call(state.clone(), post("/v1/gc", Some(&token), "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // The ticket is spent.
        let (status, _) = call(
            state.clone(),
            post(
                "/v1/connect-tickets/redeem",
                None,
                &json!({ "ticket": ticket }).to_string(),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn mint_endpoints_require_bearer_auth() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);

        let (status, _) = call(state.clone(), post("/v1/login-tickets", None, "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            state.clone(),
            post(&format!("/v1/sessions/{id}/token"), None, ""),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_ticket_is_one_time_at_the_http_layer() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call(
            state.clone(),
            post("/v1/login-tickets", Some("global-token"), ""),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let token = body["token"].as_str().expect("token").to_string();
        assert!(state.tokens.redeem(&token).is_some());
        assert!(!state.tokens.redeem(&token).is_some());
    }

    #[tokio::test]
    async fn mint_returns_a_token_scoped_to_the_session() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);

        let (status, body) = call(
            state.clone(),
            post(
                &format!("/v1/sessions/{id}/token"),
                Some("global-token"),
                "",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["sessionId"].as_str(), Some(id.as_str()));
        assert_eq!(body["scopes"], json!(["acp", "context", "git"]));
        let token = body["token"].as_str().expect("token");
        let minted = state.tokens.validate(token).expect("valid token");
        assert_eq!(minted.session_id.as_deref(), Some(id.as_str()));
        assert!(minted.allows(scope::ACP));

        // Revoking the session drops it.
        assert_eq!(state.tokens.revoke_session(&id), 1);
        assert!(state.tokens.validate(token).is_none());
    }

    #[tokio::test]
    async fn mint_rejects_an_unknown_session() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, _) = call(
            state,
            post(
                "/v1/sessions/does-not-exist/token",
                Some("global-token"),
                "",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn mint_honors_requested_ttl_and_scopes() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = test_state(dir.path());
        let id = seed_session(&state);
        let (status, body) = call(
            state.clone(),
            post(
                &format!("/v1/sessions/{id}/token"),
                Some("global-token"),
                r#"{"scopes":["read"],"ttlMs":3600000}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["scopes"], json!(["read"]));
        let token = body["token"].as_str().expect("token");
        let minted = state.tokens.validate(token).unwrap();
        assert!(!minted.allows(scope::ACP));
        // The requested hour is within the cap.
        assert!(minted.expires_at > chrono::Utc::now().timestamp_millis() + 3_000_000);
    }
}
