use std::time::Duration;

use serde::Deserialize;

use crate::core::error::RigError;
use crate::core::url::encode_path_segment as encode;
use crate::runtime::endpoint::RuntimeEndpoint;
use rig_core::session_wire::{AttachInfo, CreateSessionRequest, SessionView};

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Health {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceGranted {
    pub token: String,
    pub runner: rig_core::runner::WellKnown,
}

pub struct RuntimeClient {
    http: reqwest::Client,
    /// No total deadline: a streamed turn lasts as long as the agent works.
    stream: reqwest::Client,
    endpoint: RuntimeEndpoint,
}

/// How a streamed turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEnd {
    /// The runtime's `stopReason` (`end_turn`, `cancelled`, `max_tokens`, …).
    Stopped(String),
    /// The turn failed; the runtime's message.
    Failed(String),
}

impl RuntimeClient {
    pub fn endpoint(&self) -> &RuntimeEndpoint {
        &self.endpoint
    }

    pub fn new(endpoint: RuntimeEndpoint) -> Result<Self, RigError> {
        let http = crate::core::tls::with_extra_roots(reqwest::Client::builder())
            .danger_accept_invalid_certs(endpoint.insecure_tls)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| RigError::new(format!("cannot build HTTP client: {e}")))?;
        let stream = crate::core::tls::with_extra_roots(reqwest::Client::builder())
            .danger_accept_invalid_certs(endpoint.insecure_tls)
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| RigError::new(format!("cannot build HTTP client: {e}")))?;
        Ok(Self {
            http,
            stream,
            endpoint,
        })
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

    /// The runtime's answer decoded as `T`, or the failure it carried.
    ///
    /// A converted route answers one of two ways: a 2xx with a JSON body, or a
    /// non-2xx whose text is the runtime's own explanation. `failed` and
    /// `invalid` name the route in those two messages, so the status check and
    /// the body read live here instead of at each call site. `find` and
    /// `get_by_name` decide the 404 case before they hand the response over.
    ///
    /// The routes that answer a third way keep their own handling: `get` falls
    /// back to `by-name`, `create_login_ticket` turns any failure into `None`,
    /// `healthz` and `get_info` report the status with no body, and
    /// `upload_file` / `redeem_connect_ticket` keep the text because they read
    /// the JSON themselves.
    async fn decoded<T: serde::de::DeserializeOwned>(
        response: reqwest::Response,
        failed: &str,
        invalid: &str,
    ) -> Result<T, RigError> {
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!("{failed}: {status} {body}")));
        }
        response
            .json::<T>()
            .await
            .map_err(|e| RigError::new(format!("{invalid}: {e}")))
    }

    pub async fn list(&self) -> Result<Vec<SessionView>, RigError> {
        self.list_include(None).await
    }

    pub async fn list_include(&self, include: Option<&str>) -> Result<Vec<SessionView>, RigError> {
        let path = format!("/v1/sessions{}", include_query(include));
        let response = self
            .authed(reqwest::Method::GET, &path)
            .send()
            .await
            .map_err(connect_error)?;
        #[derive(Deserialize)]
        struct Body {
            #[serde(default)]
            sessions: Vec<SessionView>,
        }
        let body = Self::decoded::<Body>(
            response,
            "list sessions failed",
            "invalid sessions response",
        )
        .await?;
        Ok(body.sessions)
    }

    pub async fn gc(&self) -> Result<serde_json::Value, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/gc")
            .send()
            .await
            .map_err(connect_error)?;
        Self::decoded::<serde_json::Value>(response, "gc failed", "invalid gc response").await
    }

    pub async fn get_by_name(&self, name: &str) -> Result<SessionView, RigError> {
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
        Self::decoded::<SessionView>(response, "get session failed", "invalid session response")
            .await
    }

    /// `GET /v1/sessions/:id`, falling back to `by-name`.
    pub async fn get(&self, id_or_name: &str) -> Result<SessionView, RigError> {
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
                .json::<SessionView>()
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
    pub async fn find(&self, id_or_name: &str) -> Result<Option<SessionView>, RigError> {
        for path in [
            format!("/v1/sessions/{}", encode(id_or_name)),
            format!("/v1/sessions/by-name/{}", encode(id_or_name)),
        ] {
            let response = self
                .authed(reqwest::Method::GET, &path)
                .send()
                .await
                .map_err(connect_error)?;
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                continue;
            }
            return Self::decoded::<SessionView>(
                response,
                "get session failed",
                "invalid session response",
            )
            .await
            .map(Some);
        }
        Ok(None)
    }

    pub async fn create_session(
        &self,
        body: &CreateSessionRequest,
    ) -> Result<SessionView, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/sessions")
            .json(body)
            .send()
            .await
            .map_err(connect_error)?;
        Self::decoded::<SessionView>(
            response,
            "create session failed",
            "invalid session response",
        )
        .await
    }

    /// `POST /v1/sessions/:id/prompt`: run one turn, handing each streamed ACP
    /// update to `on_update` as it arrives. Dropping the future closes the
    /// response, which cancels the turn on the runtime.
    pub async fn prompt_stream(
        &self,
        id: &str,
        prompt: &str,
        mut on_update: impl FnMut(&serde_json::Value),
    ) -> Result<TurnEnd, RigError> {
        let mut response = self
            .stream
            .post(self.url(&format!("/v1/sessions/{}/prompt", encode(id))))
            .bearer_auth(&self.endpoint.token)
            .json(&serde_json::json!({ "prompt": prompt }))
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Err(text_failure(response, "prompt failed", None).await);
        }
        let mut lines = NdjsonLines::default();
        loop {
            let chunk = response
                .chunk()
                .await
                .map_err(|e| RigError::new(format!("the turn stream broke: {e}")))?;
            let Some(chunk) = chunk else {
                return Err(RigError::new(
                    "the runtime closed the turn stream before the turn ended",
                ));
            };
            for value in lines.push(&chunk) {
                if let Some(update) = value.get("update") {
                    on_update(update);
                } else if let Some(result) = value.get("result") {
                    let reason = result
                        .get("stopReason")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("end_turn");
                    return Ok(TurnEnd::Stopped(reason.to_string()));
                } else if let Some(error) = value.get("error") {
                    let message = error
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("the turn failed");
                    return Ok(TurnEnd::Failed(message.to_string()));
                }
            }
        }
    }

    /// Stream a session's overlay parts (`POST /v1/sessions/{id}/export`)
    /// into `sink`, which returns false to stop.
    pub async fn export_overlay(
        &self,
        id_or_name: &str,
        now: bool,
        mut sink: impl FnMut(Vec<u8>) -> bool,
    ) -> Result<(), RigError> {
        let session = self.get(id_or_name).await?;
        let mut response = self
            .stream
            .post(self.url(&format!("/v1/sessions/{}/export", encode(&session.id))))
            .bearer_auth(&self.endpoint.token)
            .json(&serde_json::json!({ "now": now }))
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Err(
                text_failure(
                    response,
                    "export failed",
                    Some(
                        "this runtime cannot export sessions; update it (`rig runtime restart` for a local one)",
                    ),
                )
                .await,
            );
        }
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| RigError::new(format!("the export stream broke: {e}")))?
        {
            if !sink(chunk.to_vec()) {
                break;
            }
        }
        Ok(())
    }

    /// `POST /v1/sessions/import`: start a new session from a plain overlay
    /// parts stream. The body streams; nothing of it is buffered here.
    pub async fn import_overlay(
        &self,
        name: Option<&str>,
        body: reqwest::Body,
    ) -> Result<SessionView, RigError> {
        let query = name
            .map(|name| format!("?name={}", encode(name)))
            .unwrap_or_default();
        let response = self
            .stream
            .post(self.url(&format!("/v1/sessions/import{query}")))
            .bearer_auth(&self.endpoint.token)
            .header(reqwest::header::CONTENT_TYPE, "application/x-tar")
            .body(body)
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Err(
                text_failure(
                    response,
                    "import failed",
                    Some(
                        "this runtime cannot import sessions; update it (`rig runtime restart` for a local one)",
                    ),
                )
                .await,
            );
        }
        response
            .json::<SessionView>()
            .await
            .map_err(|e| RigError::new(format!("invalid session response: {e}")))
    }

    /// `POST /v1/store/missing`: which of `paths` the runner's store lacks.
    pub async fn store_missing(&self, paths: &[String]) -> Result<Vec<String>, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/store/missing")
            .json(&serde_json::json!({ "paths": paths }))
            .send()
            .await
            .map_err(connect_error)?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(RigError::new(
                "this runner cannot take a closure push; update it",
            ));
        }
        let body: serde_json::Value = response.json().await.unwrap_or_default();
        if !status.is_success() {
            return Err(RigError::new(format!(
                "the runner refused the closure push: {status} {}",
                body.get("error").and_then(|e| e.as_str()).unwrap_or("")
            )));
        }
        Ok(body
            .get("missing")
            .and_then(|m| m.as_array())
            .map(|m| {
                m.iter()
                    .filter_map(|p| p.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// `POST /v1/images`: an image file holding the layers the runner lacks.
    pub async fn push_image(&self, body: reqwest::Body) -> Result<serde_json::Value, RigError> {
        let response = self
            .stream
            .post(self.url("/v1/images"))
            .bearer_auth(&self.endpoint.token)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/vnd.oci.image.layout.v1+tar",
            )
            .body(body)
            .send()
            .await
            .map_err(connect_error)?;
        let status = response.status();
        let body: serde_json::Value = response.json().await.unwrap_or_default();
        if !status.is_success() {
            return Err(RigError::new(format!(
                "the runner refused the image: {status} {}",
                body.get("error").and_then(|e| e.as_str()).unwrap_or("")
            )));
        }
        Ok(body)
    }

    /// `POST /v1/sessions/import` with a sealed overlay file, for the runner
    /// to open with its own key.
    pub async fn import_sealed_overlay(
        &self,
        name: Option<&str>,
        file: &std::path::Path,
    ) -> Result<SessionView, RigError> {
        let query = name
            .map(|name| format!("?name={}", encode(name)))
            .unwrap_or_default();
        let handle = tokio::fs::File::open(file)
            .await
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", file.display())))?;
        let stream = futures_util::stream::unfold(handle, |mut handle| async move {
            use tokio::io::AsyncReadExt;
            let mut buf = vec![0u8; 256 * 1024];
            match handle.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok::<_, std::io::Error>(buf), handle))
                }
                Err(e) => Some((Err(e), handle)),
            }
        });
        let response = self
            .stream
            .post(self.url(&format!("/v1/sessions/import{query}")))
            .bearer_auth(&self.endpoint.token)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/vnd.oci.image.layout.v1+tar",
            )
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Err(text_failure(response, "import failed", None).await);
        }
        response
            .json::<SessionView>()
            .await
            .map_err(|e| RigError::new(format!("invalid session response: {e}")))
    }

    /// `DELETE /v1/sessions/:id`.
    pub async fn delete(&self, id: &str) -> Result<(), RigError> {
        let response = self
            .authed(
                reqwest::Method::DELETE,
                &format!("/v1/sessions/{}", encode(id)),
            )
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            return Err(text_failure(response, "delete failed", None).await);
        }
        Ok(())
    }

    /// `GET /.well-known/rig`: the runner's DID and age recipient. Public.
    /// `POST /v1/ssh-keys`: let `key` log in to the built-in SSH server as
    /// this client's token.
    pub async fn add_ssh_key(&self, key: &str, label: &str) -> Result<(), RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/ssh-keys")
            .json(&serde_json::json!({ "key": key, "label": label }))
            .send()
            .await
            .map_err(connect_error)?;
        if response.status().is_success() {
            return Ok(());
        }
        let status = response.status();
        let body: serde_json::Value = response.json().await.unwrap_or_default();
        Err(RigError::new(format!(
            "{status} {}",
            body.get("error").and_then(|e| e.as_str()).unwrap_or("")
        )))
    }

    pub async fn well_known(&self) -> Result<rig_core::runner::WellKnown, RigError> {
        let response = self
            .http
            .get(self.url("/.well-known/rig"))
            .send()
            .await
            .map_err(connect_error)?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(RigError::new(format!(
                "{} has no runner identity; update it",
                self.endpoint.base_url
            )));
        }
        if !response.status().is_success() {
            return Err(RigError::new(format!(
                "{}/.well-known/rig answered {}",
                self.endpoint.base_url,
                response.status()
            )));
        }
        response
            .json()
            .await
            .map_err(|e| RigError::new(format!("invalid /.well-known/rig: {e}")))
    }

    /// `POST /v1/device/authorize`: start a device login. Public.
    pub async fn device_authorize(&self, client: &str) -> Result<DeviceStart, RigError> {
        let response = self
            .http
            .post(self.url("/v1/device/authorize"))
            .json(&serde_json::json!({ "client": client }))
            .send()
            .await
            .map_err(connect_error)?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(RigError::new(format!(
                "{} cannot log devices in; update it, or pass --token",
                self.endpoint.base_url
            )));
        }
        if !response.status().is_success() {
            return Err(text_failure(response, "device login failed", None).await);
        }
        response
            .json()
            .await
            .map_err(|e| RigError::new(format!("invalid device login response: {e}")))
    }

    /// `POST /v1/device/token`: one poll. `Ok(None)` while it waits.
    pub async fn device_token(&self, device_code: &str) -> Result<Option<DeviceGranted>, RigError> {
        let response = self
            .http
            .post(self.url("/v1/device/token"))
            .json(&serde_json::json!({ "deviceCode": device_code }))
            .send()
            .await
            .map_err(connect_error)?;
        if response.status().is_success() {
            return response
                .json()
                .await
                .map(Some)
                .map_err(|e| RigError::new(format!("invalid device token response: {e}")));
        }
        let body: serde_json::Value = response.json().await.unwrap_or_default();
        match body["error"].as_str().unwrap_or_default() {
            "authorization_pending" | "slow_down" => Ok(None),
            "access_denied" => Err(RigError::new("the login was denied")),
            "expired_token" => Err(RigError::new(
                "the login code expired before it was approved; run it again",
            )),
            other => Err(RigError::new(format!("device login failed: {other}"))),
        }
    }

    /// One `/v1/tokens…` call: the JSON it answered (`None` for a 204), or the
    /// runtime's `error` text.
    pub async fn tokens_call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, RigError> {
        let mut request = self.authed(method, path);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(connect_error)?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let message = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| text.trim().to_string());
            return Err(RigError::new(format!("{status}: {message}")));
        }
        if text.trim().is_empty() {
            return Ok(None);
        }
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| RigError::new(format!("invalid token response: {e}")))
    }

    /// `GET /v1/tokens` with this client's token: the listing when the runtime
    /// accepts the token (a JWT sees itself first, then what it minted),
    /// `None` when it answers 401 (revoked, expired, another runner's, or
    /// not a token at all).
    pub async fn own_tokens(&self) -> Result<Option<Vec<serde_json::Value>>, RigError> {
        let response = self
            .authed(reqwest::Method::GET, "/v1/tokens")
            .send()
            .await
            .map_err(connect_error)?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Ok(None);
        }
        let body: serde_json::Value =
            Self::decoded(response, "token listing failed", "invalid token listing").await?;
        Ok(Some(body["tokens"].as_array().cloned().unwrap_or_default()))
    }

    /// `DELETE /v1/tokens/{id}`.
    pub async fn revoke_token(&self, id: &str) -> Result<bool, RigError> {
        let response = self
            .authed(
                reqwest::Method::DELETE,
                &format!("/v1/tokens/{}", encode(id)),
            )
            .send()
            .await
            .map_err(connect_error)?;
        Ok(response.status().is_success())
    }

    pub async fn stop(&self, id_or_name: &str) -> Result<SessionView, RigError> {
        self.post_session_action(id_or_name, "stop").await
    }

    pub async fn suspend(&self, id_or_name: &str) -> Result<SessionView, RigError> {
        self.post_session_action(id_or_name, "suspend").await
    }

    pub async fn resume(&self, id_or_name: &str) -> Result<SessionView, RigError> {
        self.post_session_action(id_or_name, "resume").await
    }

    async fn post_session_action(
        &self,
        id_or_name: &str,
        action: &str,
    ) -> Result<SessionView, RigError> {
        let session = self.get(id_or_name).await?;
        let response = self
            .authed(
                reqwest::Method::POST,
                &format!("/v1/sessions/{}/{action}", encode(&session.id)),
            )
            .send()
            .await
            .map_err(connect_error)?;
        Self::decoded::<SessionView>(
            response,
            &format!("{action} failed"),
            "invalid session response",
        )
        .await
    }

    /// Poll until the session leaves `creating`, reporting each change.
    pub async fn wait_for_session(
        &self,
        id_or_name: &str,
        mut on_progress: impl FnMut(&SessionView),
    ) -> Result<SessionView, RigError> {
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

/// Splits a byte stream into JSON lines; a line split across chunks is held
/// until its newline arrives, and a line that is not JSON is skipped.
#[derive(Default)]
pub struct NdjsonLines {
    buffer: Vec<u8>,
}

impl NdjsonLines {
    pub fn push(&mut self, chunk: &[u8]) -> Vec<serde_json::Value> {
        self.buffer.extend_from_slice(chunk);
        let mut values = Vec::new();
        while let Some(at) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=at).collect();
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) {
                values.push(value);
            }
        }
        values
    }
}

pub fn include_query(include: Option<&str>) -> String {
    match include {
        Some(value) if !value.is_empty() => format!("?include={value}"),
        _ => String::new(),
    }
}

fn connect_error(e: reqwest::Error) -> RigError {
    RigError::with_hint(e.to_string(), "is the runtime up? run `rig runtime start`")
}

/// The runtime's plain-text failure for `response`: `<failed>: <status> <body>`,
/// or `missing_hint` when a 404 carries an empty body and the caller has one.
async fn text_failure(
    response: reqwest::Response,
    failed: &str,
    missing_hint: Option<&str>,
) -> RigError {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::NOT_FOUND && text.trim().is_empty() {
        if let Some(hint) = missing_hint {
            return RigError::new(hint);
        }
    }
    RigError::new(format!("{failed}: {status} {}", text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndjson_lines_survive_any_chunking() {
        let mut lines = NdjsonLines::default();
        assert!(lines.push(b"{\"update\":{\"a\"").is_empty());
        let values = lines.push(b":1}}\nnot json\n{\"result\":{}}\n{\"x\"");
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["update"]["a"], 1);
        assert!(values[1].get("result").is_some());
        assert_eq!(lines.push(b":2}\n")[0]["x"], 2);
    }

    #[test]
    fn include_query_params() {
        assert_eq!(include_query(None), "");
        assert_eq!(include_query(Some("all")), "?include=all");
    }

    #[test]
    fn session_view_parses_todays_response_and_tolerates_an_unknown_work_key() {
        let session: SessionView = serde_json::from_value(serde_json::json!({
            "id": "s1",
            "name": "one",
            "agent": "echo",
            "backend": "nix",
            "status": "idle",
            "createdAt": "2026-12-01T00:00:00.000Z",
            "work": {"prompt": "hi", "context": {"mr": 7}, "futureField": true},
            "workdir": {"kind": "clone", "url": "https://gitlab.com/a/b.git", "ref": "main"},
            "fs": {
                "homeDir": "/data/sessions/s1/home",
                "workdirHostPath": "/data/sessions/s1/workdir",
                "guestWorkdir": "/home/dev/project",
                "rootStorePath": "/nix/store/x",
                "nixUpper": "/ignored/nix-upper"
            }
        }))
        .unwrap();
        assert_eq!(session.id, "s1");
        assert_eq!(session.name.as_deref(), Some("one"));
        assert_eq!(session.agent, "echo");
        assert_eq!(session.backend, "nix");
        assert_eq!(session.status, "idle");
        assert_eq!(session.created_at, "2026-12-01T00:00:00.000Z");
        let work = serde_json::to_value(session.work.as_ref().expect("work")).unwrap();
        assert_eq!(work["prompt"], serde_json::json!("hi"));
        assert_eq!(work["context"], serde_json::json!({"mr": 7}));
        let workdir = serde_json::to_value(session.workdir.as_ref().expect("workdir")).unwrap();
        assert_eq!(
            workdir,
            serde_json::json!({"kind": "clone", "url": "https://gitlab.com/a/b.git", "ref": "main"})
        );
        let fs = session.fs.as_ref().expect("fs");
        assert_eq!(fs.home_dir, "/data/sessions/s1/home");
        assert_eq!(fs.workdir_host_path, "/data/sessions/s1/workdir");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/home/dev/project"));
        assert_eq!(fs.nix_upper.as_deref(), Some("/ignored/nix-upper"));
    }
}
