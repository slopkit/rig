use std::time::Duration;

use serde::Deserialize;

use crate::core::error::RigError;
use crate::runtime::endpoint::RuntimeEndpoint;
use crate::runtime::session::{AttachInfo, CreateSession, RuntimeSession};

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Health {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

pub struct RuntimeClient {
    http: reqwest::Client,
    endpoint: RuntimeEndpoint,
}

impl RuntimeClient {
    pub fn new(endpoint: RuntimeEndpoint) -> Result<Self, RigError> {
        let http = crate::core::tls::with_extra_roots(reqwest::Client::builder())
            .danger_accept_invalid_certs(endpoint.insecure_tls)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| RigError::new(format!("cannot build HTTP client: {e}")))?;
        Ok(Self { http, endpoint })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.endpoint.base_url.trim_end_matches('/'), path)
    }

    pub fn base_url(&self) -> String {
        self.endpoint.base_url.clone()
    }

    pub async fn healthz(&self) -> Result<Health, RigError> {
        let response = self
            .http
            .get(self.url("/healthz"))
            .send()
            .await
            .map_err(|e| {
                RigError::with_hint(e.to_string(), "is the runtime up? run `rig runtime start`")
            })?;
        if !response.status().is_success() {
            return Err(RigError::new(format!(
                "/healthz returned HTTP {}",
                response.status()
            )));
        }
        response
            .json::<Health>()
            .await
            .map_err(|e| RigError::new(format!("invalid /healthz response: {e}")))
    }

    fn authed(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, self.url(path))
            .bearer_auth(&self.endpoint.token)
    }

    pub async fn list(&self) -> Result<Vec<RuntimeSession>, RigError> {
        self.list_include(None).await
    }

    pub async fn list_include(
        &self,
        include: Option<&str>,
    ) -> Result<Vec<RuntimeSession>, RigError> {
        let path = format!("/v1/sessions{}", include_query(include));
        let response = self
            .authed(reqwest::Method::GET, &path)
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!(
                "list sessions failed: {status} {body}"
            )));
        }
        #[derive(Deserialize)]
        struct Body {
            #[serde(default)]
            sessions: Vec<RuntimeSession>,
        }
        response
            .json::<Body>()
            .await
            .map(|body| body.sessions)
            .map_err(|e| RigError::new(format!("invalid sessions response: {e}")))
    }

    pub async fn gc(&self) -> Result<serde_json::Value, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/gc")
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!("gc failed: {status} {body}")));
        }
        response
            .json::<serde_json::Value>()
            .await
            .map_err(|e| RigError::new(format!("invalid gc response: {e}")))
    }

    pub async fn get_by_name(&self, name: &str) -> Result<RuntimeSession, RigError> {
        let response = self
            .authed(
                reqwest::Method::GET,
                &format!("/v1/sessions/by-name/{}", encode(name)),
            )
            .send()
            .await
            .map_err(connect_error)?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(RigError::new(format!("session not found: {name}")));
        }
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!(
                "get session failed: {status} {body}"
            )));
        }
        response
            .json::<RuntimeSession>()
            .await
            .map_err(|e| RigError::new(format!("invalid session response: {e}")))
    }

    /// `GET /v1/sessions/:id`, falling back to `by-name`.
    pub async fn get(&self, id_or_name: &str) -> Result<RuntimeSession, RigError> {
        let response = self
            .authed(
                reqwest::Method::GET,
                &format!("/v1/sessions/{}", encode(id_or_name)),
            )
            .send()
            .await
            .map_err(connect_error)?;
        if response.status().is_success() {
            return response
                .json::<RuntimeSession>()
                .await
                .map_err(|e| RigError::new(format!("invalid session response: {e}")));
        }
        self.get_by_name(id_or_name).await
    }

    /// `GET /v1/sessions/:id`, falling back to `by-name`, with a session that
    /// does not exist reported as `None` instead of an error.
    ///
    /// A token scoped to one session cannot read sessions at all, so it gets an
    /// error here; callers that only need the name the runtime will resolve
    /// themselves treat that as "not my business".
    pub async fn find(&self, id_or_name: &str) -> Result<Option<RuntimeSession>, RigError> {
        for path in [
            format!("/v1/sessions/{}", encode(id_or_name)),
            format!("/v1/sessions/by-name/{}", encode(id_or_name)),
        ] {
            let response = self
                .authed(reqwest::Method::GET, &path)
                .send()
                .await
                .map_err(connect_error)?;
            if response.status().is_success() {
                return response
                    .json::<RuntimeSession>()
                    .await
                    .map(Some)
                    .map_err(|e| RigError::new(format!("invalid session response: {e}")));
            }
            if response.status() != reqwest::StatusCode::NOT_FOUND {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                return Err(RigError::new(format!(
                    "get session failed: {status} {body}"
                )));
            }
        }
        Ok(None)
    }

    pub async fn create_session(&self, body: &CreateSession) -> Result<RuntimeSession, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/sessions")
            .json(body)
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!(
                "create session failed: {status} {text}"
            )));
        }
        response
            .json::<RuntimeSession>()
            .await
            .map_err(|e| RigError::new(format!("invalid session response: {e}")))
    }

    pub async fn suspend(&self, id_or_name: &str) -> Result<RuntimeSession, RigError> {
        self.post_session_action(id_or_name, "suspend").await
    }

    pub async fn resume(&self, id_or_name: &str) -> Result<RuntimeSession, RigError> {
        self.post_session_action(id_or_name, "resume").await
    }

    async fn post_session_action(
        &self,
        id_or_name: &str,
        action: &str,
    ) -> Result<RuntimeSession, RigError> {
        let session = self.get(id_or_name).await?;
        let response = self
            .authed(
                reqwest::Method::POST,
                &format!("/v1/sessions/{}/{action}", encode(&session.id)),
            )
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!("{action} failed: {status} {text}")));
        }
        response
            .json::<RuntimeSession>()
            .await
            .map_err(|e| RigError::new(format!("invalid session response: {e}")))
    }

    /// Poll until the session leaves `creating`, reporting each change.
    pub async fn wait_for_session(
        &self,
        id_or_name: &str,
        mut on_progress: impl FnMut(&RuntimeSession),
    ) -> Result<RuntimeSession, RigError> {
        let timeout = Duration::from_secs(15 * 60);
        let start = std::time::Instant::now();
        let mut last = String::new();
        loop {
            let session = self.get(id_or_name).await?;
            let line = session
                .progress
                .clone()
                .unwrap_or_else(|| session.status.clone());
            if line != last {
                on_progress(&session);
                last = line;
            }
            if session.status != "creating" {
                return Ok(session);
            }
            if start.elapsed() >= timeout {
                return Err(RigError::new(format!(
                    "session {id_or_name} still creating after {}s",
                    timeout.as_secs()
                )));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Trade a one-time connect ticket for a scoped token.
    ///
    /// The ticket is the credential, so no bearer is needed; sending one anyway
    /// is harmless and keeps the call on one code path.
    pub async fn redeem_connect_ticket(&self, ticket: &str) -> Result<String, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/connect-tickets/redeem")
            .json(&serde_json::json!({ "ticket": ticket }))
            .send()
            .await
            .map_err(connect_error)?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(RigError::new(format!(
                "connect ticket rejected ({status}): {}",
                text.trim()
            )));
        }
        let body: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| RigError::new(format!("connect response was not JSON: {e}")))?;
        body.get("token")
            .and_then(|token| token.as_str())
            .map(str::to_string)
            .ok_or_else(|| RigError::new("connect response carried no token"))
    }

    /// Write a file into the session's `$HOME/uploads/`. Returns the guest path
    /// the agent should reference.
    pub async fn upload_file(
        &self,
        id_or_name: &str,
        relative: &str,
        bytes: Vec<u8>,
    ) -> Result<String, RigError> {
        let session = self.get(id_or_name).await?;
        let encoded: String = url::form_urlencoded::byte_serialize(relative.as_bytes()).collect();
        let path = format!("/v1/sessions/{}/files?path={encoded}", session.id);
        let response = self
            .authed(reqwest::Method::POST, &path)
            .body(bytes)
            .send()
            .await
            .map_err(connect_error)?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(RigError::new(format!(
                "upload failed ({status}): {}",
                text.trim()
            )));
        }
        let body: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| RigError::new(format!("upload response was not JSON: {e}")))?;
        body.get("path")
            .and_then(|path| path.as_str())
            .map(str::to_string)
            .ok_or_else(|| RigError::new("upload response carried no path"))
    }

    pub async fn attach_info(&self, id_or_name: &str) -> Result<AttachInfo, RigError> {
        let session = self.get(id_or_name).await?;
        let path = session
            .attach_url
            .clone()
            .unwrap_or_else(|| format!("/v1/sessions/{}/attach", session.id));
        self.get_info(&path).await
    }

    pub async fn shell_info(&self, id_or_name: &str) -> Result<AttachInfo, RigError> {
        let session = self.get(id_or_name).await?;
        let path = format!("/v1/sessions/{}/shell", session.id);
        self.get_info(&path).await
    }

    async fn get_info(&self, path: &str) -> Result<AttachInfo, RigError> {
        let response = self
            .authed(reqwest::Method::GET, path)
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Err(RigError::new(format!(
                "request failed: {}",
                response.status()
            )));
        }
        response
            .json::<AttachInfo>()
            .await
            .map_err(|e| RigError::new(format!("invalid info response: {e}")))
    }

    /// Mint a one-time login ticket (best effort: `None` when unavailable).
    pub async fn create_login_ticket(&self) -> Result<Option<String>, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/login-tickets")
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Ok(None);
        }
        #[derive(Deserialize)]
        struct Body {
            #[serde(default)]
            token: Option<String>,
        }
        let body = response
            .json::<Body>()
            .await
            .map_err(|e| RigError::new(format!("invalid login-ticket response: {e}")))?;
        Ok(body.token.filter(|t| !t.is_empty()))
    }
}

pub fn include_query(include: Option<&str>) -> String {
    match include {
        Some(value) if !value.is_empty() => format!("?include={value}"),
        _ => String::new(),
    }
}

fn encode(value: &str) -> String {
    crate::core::url::encode_path_segment(value)
}

fn connect_error(e: reqwest::Error) -> RigError {
    RigError::with_hint(e.to_string(), "is the runtime up? run `rig runtime start`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_query_params() {
        assert_eq!(include_query(None), "");
        assert_eq!(include_query(Some("all")), "?include=all");
    }
}
