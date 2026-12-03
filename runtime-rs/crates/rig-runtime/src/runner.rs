//! What a runner says about itself, and how a CLI logs in to it.
//!
//! `GET /.well-known/rig` names the runner (its `did:key`) and the key an
//! overlay is encrypted to. The device grant (`/v1/device/*`) is how
//! `rig runner add` gets a durable token without anyone pasting a secret: the
//! CLI shows a code, an administrator approves it on `/device`, and the poll
//! receives the token. Both sit outside the bearer layer: the first is public
//! by design, the second's secret is the device code.

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rig_runtime_core::tokens::{scope, DevicePoll, TokenSpec};
use rig_runtime_core::version::{runtime_version, SERVICE};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;

pub(crate) fn well_known_body(state: &AppState) -> rig_core::runner::WellKnown {
    let identity = state.registry.identity();
    rig_core::runner::WellKnown {
        v: "rig1".into(),
        did: identity.did(),
        ssh_public_key: identity.ssh_public_key(),
        service: SERVICE.into(),
        version: runtime_version().to_string(),
        https: public_url(),
        ssh: crate::ssh_server::advertised(),
    }
}

/// `GET /.well-known/rig`.
pub(crate) async fn well_known(State(state): State<AppState>) -> Response {
    Json(well_known_body(&state)).into_response()
}

fn public_url() -> Option<String> {
    std::env::var("RIG_PUBLIC_URL")
        .ok()
        .map(|url| url.trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
}

/// The origin a browser reaches this runtime at: `RIG_PUBLIC_URL`, else the
/// request's own host, with the scheme a proxy reported.
pub(crate) fn request_origin(headers: &HeaderMap, plain: bool) -> String {
    if let Some(url) = public_url() {
        return url;
    }
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1");
    let scheme = match headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
    {
        Some(proto) => proto.to_string(),
        None if plain => "http".into(),
        None => "https".into(),
    };
    format!("{scheme}://{host}")
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuthorizeBody {
    /// Scopes the CLI asks for. Empty asks for administrative access.
    #[serde(default)]
    scopes: Vec<String>,
    /// Who is asking, shown on the approval page (`rig on laptop`).
    #[serde(default)]
    client: Option<String>,
}

/// `POST /v1/device/authorize` (RFC 8628 §3.1, JSON).
pub(crate) async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<AuthorizeBody>>,
) -> Response {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let scopes = if body.scopes.is_empty() {
        vec![scope::ALL.to_string()]
    } else {
        body.scopes
    };
    if let Some(unknown) = scopes
        .iter()
        .find(|s| s.as_str() != scope::ALL && !scope::KNOWN.contains(&s.as_str()))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_scope", "error_description": format!("unknown scope {unknown}") })),
        )
            .into_response();
    }
    let client = body.client.unwrap_or_else(|| "rig".into());
    let (device_code, request) = match state.device.start(scopes, &client) {
        Ok(started) => started,
        Err(err) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({ "error": "slow_down", "error_description": err.message })),
            )
                .into_response()
        }
    };
    let origin = request_origin(&headers, state.plain);
    Json(json!({
        "deviceCode": device_code,
        "userCode": request.user_code,
        "verificationUri": format!("{origin}/device"),
        "verificationUriComplete": format!("{origin}/device?code={}", request.user_code),
        "expiresIn": rig_runtime_core::tokens::DeviceFlow::TTL_MS / 1000,
        "interval": rig_runtime_core::tokens::DeviceFlow::INTERVAL_S,
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TokenBody {
    device_code: String,
}

/// `POST /v1/device/token` (RFC 8628 §3.4). Errors use the RFC's codes.
pub(crate) async fn token(State(state): State<AppState>, Json(body): Json<TokenBody>) -> Response {
    let error =
        |code: &str| (StatusCode::BAD_REQUEST, Json(json!({ "error": code }))).into_response();
    match state.device.poll(&body.device_code) {
        DevicePoll::Pending => error("authorization_pending"),
        DevicePoll::SlowDown => error("slow_down"),
        DevicePoll::Denied => error("access_denied"),
        DevicePoll::Expired => error("expired_token"),
        DevicePoll::Approved(minted) => Json(json!({
            "token": minted.token,
            "scopes": minted.record.scopes,
            "expiresAt": minted.record.expires_at,
            "runner": well_known_body(&state),
        }))
        .into_response(),
    }
}

/// Approve or deny a code for the administrator holding `approver`. The token
/// carries the requested scopes; nobody approves more than they hold.
pub(crate) fn settle(
    state: &AppState,
    approver: &rig_runtime_core::tokens::Token,
    user_code: &str,
    approve: bool,
) -> Result<Option<rig_runtime_core::tokens::DeviceRequest>, String> {
    let Some(request) = state.device.pending(user_code) else {
        return Err(
            "That code is not waiting for approval. It may have expired; run the login again."
                .into(),
        );
    };
    if !approve {
        state.device.settle(user_code, None);
        return Ok(None);
    }
    if !request.scopes.iter().all(|s| approver.allows(s)) {
        return Err("You cannot grant scopes you do not hold.".into());
    }
    let minted = state
        .tokens
        .mint_durable(
            TokenSpec {
                session_id: None,
                scopes: request.scopes.clone(),
                ttl_ms: 0,
                one_time: false,
            },
            &request.client,
        )
        .map_err(|e| e.message)?;
    state.device.settle(user_code, Some(minted));
    Ok(Some(request))
}

#[derive(Deserialize)]
pub(crate) struct SshKeyBody {
    key: String,
    #[serde(default)]
    label: Option<String>,
}

/// `POST /v1/ssh-keys { key, label? }`: let an SSH public key log in to the
/// built-in SSH server as the presenting durable token, with its scopes.
pub(crate) async fn add_ssh_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SshKeyBody>,
) -> Response {
    let Some(secret) = crate::presented_credential(&headers) else {
        return crate::reject::unauthorized();
    };
    let label = body.label.as_deref().unwrap_or("ssh key");
    match state.tokens.bind_ssh_key(&secret, &body.key, label) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "only a durable token (a runner login) can hold an SSH key"
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.message })),
        )
            .into_response(),
    }
}

/// `GET /v1/tokens` (administrative): durable tokens, never their secrets.
pub(crate) async fn list_tokens(State(state): State<AppState>) -> Response {
    let tokens: Vec<serde_json::Value> = state
        .tokens
        .durable_tokens()
        .into_iter()
        .map(|(id, entry)| {
            json!({
                "id": id,
                "label": entry.label,
                "scopes": entry.scopes,
                "createdAt": entry.created_at,
                "expiresAt": entry.expires_at,
            })
        })
        .collect();
    Json(json!({ "tokens": tokens })).into_response()
}

/// `DELETE /v1/tokens/{id}` (administrative).
pub(crate) async fn revoke_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.tokens.revoke_durable(&id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            format!("no single token matches '{id}'\n"),
        )
            .into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response(),
    }
}
