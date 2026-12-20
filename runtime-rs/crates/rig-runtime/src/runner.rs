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
    let Some(secret) = crate::auth::presented_credential(&headers) else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router;
    use crate::test_support::{call, get, post, test_state};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn the_runner_names_itself_at_the_well_known_path() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, body) = call(state.clone(), get("/.well-known/rig", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["v"], "rig1");
        let did = body["did"].as_str().unwrap();
        assert!(did.starts_with("did:key:z6Mk"));
        assert_eq!(
            rig_core::runner::did_ssh_public_key(did).unwrap(),
            body["sshPublicKey"].as_str().unwrap()
        );
        // The same key across restarts of the same data directory.
        let again = test_state(dir.path());
        let (_, body) = call(again, get("/.well-known/rig", None)).await;
        assert_eq!(body["did"].as_str().unwrap(), did);
    }

    #[tokio::test]
    async fn only_a_durable_token_binds_an_ssh_key_to_itself() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExampleExample me@laptop";
        let body = serde_json::json!({ "key": key, "label": "laptop" }).to_string();
        let durable = state
            .tokens
            .mint_durable(TokenSpec::session("s1", &[scope::ACP], 0), "rig on laptop")
            .unwrap();
        let session = state
            .tokens
            .mint(TokenSpec::session("s1", &[scope::ACP], 60_000));

        let (status, _) = call(state.clone(), post("/v1/ssh-keys", None, &body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(
            state.clone(),
            post("/v1/ssh-keys", Some(&session.token), &body),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(
            state.clone(),
            post("/v1/ssh-keys", Some(&durable.token), r#"{"key":"hello"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            state.clone(),
            post("/v1/ssh-keys", Some(&durable.token), &body),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let token = state.tokens.ssh_key_token(key).unwrap();
        assert_eq!(token.session_id.as_deref(), Some("s1"));
        assert_eq!(token.scopes, vec![scope::ACP.to_string()]);
    }

    #[tokio::test]
    async fn a_device_login_yields_a_durable_token_once_an_administrator_approves() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path());
        let (status, started) = call(
            state.clone(),
            post(
                "/v1/device/authorize",
                None,
                r#"{"client":"rig on laptop"}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let device_code = started["deviceCode"].as_str().unwrap().to_string();
        let user_code = started["userCode"].as_str().unwrap().to_string();
        assert!(started["verificationUri"]
            .as_str()
            .unwrap()
            .ends_with("/device"));
        let poll = format!(r#"{{"deviceCode":"{device_code}"}}"#);
        let (status, pending) = call(state.clone(), post("/v1/device/token", None, &poll)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(pending["error"], "authorization_pending");

        // Without the administrative cookie nothing is approved.
        let form = format!("code={user_code}&decision=approve");
        let approve = |cookie: Option<&str>, origin: &str| {
            let mut builder = Request::builder()
                .method("POST")
                .uri("/device")
                .header(header::HOST, "rig.test")
                .header(header::ORIGIN, origin)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if let Some(cookie) = cookie {
                builder = builder.header(header::COOKIE, cookie);
            }
            builder.body(Body::from(form.clone())).unwrap()
        };
        let response = router(state.clone())
            .oneshot(approve(None, "https://rig.test"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let cookie = format!("{}=global-token", rig_runtime_core::web::TOKEN_COOKIE);
        let response = router(state.clone())
            .oneshot(approve(Some(&cookie), "https://evil.example"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let response = router(state.clone())
            .oneshot(approve(Some(&cookie), "https://rig.test"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let (status, granted) = call(state.clone(), post("/v1/device/token", None, &poll)).await;
        assert_eq!(status, StatusCode::OK, "{granted}");
        let token = granted["token"].as_str().unwrap().to_string();
        assert_eq!(
            granted["runner"]["did"],
            call(state.clone(), get("/.well-known/rig", None)).await.1["did"]
        );
        let (status, _) = call(state.clone(), get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        // One use of the device code.
        let (_, again) = call(state.clone(), post("/v1/device/token", None, &poll)).await;
        assert_eq!(again["error"], "expired_token");

        // It survives a restart, and revoking it ends it.
        let restarted = test_state(dir.path());
        let (status, _) = call(restarted.clone(), get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::OK);
        let (_, listed) = call(restarted.clone(), get("/v1/tokens", Some("global-token"))).await;
        assert_eq!(listed["tokens"][0]["label"], "rig on laptop");
        let id = listed["tokens"][0]["id"].as_str().unwrap();
        let response = router(restarted.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/v1/tokens/{id}"))
                    .header(header::AUTHORIZATION, "Bearer global-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let (status, _) = call(restarted, get("/v1/sessions", Some(&token))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}
