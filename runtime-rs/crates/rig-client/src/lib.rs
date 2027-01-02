//! The client for programs that talk to a Rig runtime: sessions, transcripts
//! and, with the feature `acp`, agents over `/v1/acp`. What the routes and
//! messages mean is in rig's `docs/architecture/sessions.md` and `acp.md`.

#[cfg(feature = "acp")]
mod acp;
mod error;

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::{RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

#[cfg(feature = "acp")]
pub use acp::Acp;
pub use error::{Error, Result};

const TIMEOUT: Duration = Duration::from_secs(60);

/// Install ring as the process's rustls provider unless there is one already.
/// reqwest is built without a provider, so this comes before the first client.
pub fn install_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // rustls 0.23.48 deprecates ring's provider (no post-quantum key exchange); SlopKit stays on ring by choice.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        // Fails when another thread was first, which is fine.
        let _ = provider.install_default();
    }
}

/// A runtime and the token to use there. Cheap to clone. It has no `Debug`,
/// because it holds the token.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    url: String,
    token: String,
    timeout: Duration,
    max_body: u64,
}

impl Client {
    /// `url` is the runtime's base URL, `https://…`. HTTP/1.1 only, because a
    /// WebSocket cannot start on HTTP/2.
    pub fn new(url: &str, token: &str) -> Result<Self> {
        install_crypto_provider();
        let http = reqwest::Client::builder()
            .http1_only()
            .build()
            .map_err(Error::connect)?;
        Ok(Self::with_http(http, url, token))
    }

    /// The same over an HTTP client the program has already. An empty token is
    /// not sent. [`Client::acp`] needs an `http` built with `http1_only`.
    pub fn with_http(http: reqwest::Client, url: &str, token: &str) -> Self {
        Self {
            http,
            url: url.trim_end_matches('/').to_string(),
            token: token.to_string(),
            timeout: TIMEOUT,
            max_body: u64::MAX,
        }
    }

    /// How long a request may take, from the connection to the last byte.
    /// 60 seconds unless set.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Refuse an answer larger than this many bytes.
    pub fn with_max_body(mut self, bytes: u64) -> Self {
        self.max_body = bytes;
        self
    }

    /// `GET /v1/sessions/{id}`.
    pub async fn session(&self, id: &str) -> Result<Option<Session>> {
        self.found(&format!("sessions/{}", encode(id))).await
    }

    /// `GET /v1/sessions/by-name/{name}`.
    pub async fn session_by_name(&self, name: &str) -> Result<Option<Session>> {
        self.found(&format!("sessions/by-name/{}", encode(name)))
            .await
    }

    /// `GET /v1/sessions`: the sessions the token reaches.
    pub async fn sessions(&self) -> Result<Vec<Session>> {
        #[derive(Deserialize)]
        struct Listing {
            sessions: Vec<Session>,
        }
        let listing: Listing = self.read(self.http.get(self.at("sessions"))).await?;
        Ok(listing.sessions)
    }

    /// `POST /v1/sessions`. The answer comes while the session is `creating`.
    pub async fn create_session(&self, session: &CreateSession) -> Result<Session> {
        self.read(self.http.post(self.at("sessions")).json(session))
            .await
    }

    /// `POST /v1/sessions/{id}/token`: a short-lived token for this session
    /// alone, which a browser may have.
    pub async fn mint_session_token(&self, id: &str) -> Result<SessionToken> {
        let to = self.at(&format!("sessions/{}/token", encode(id)));
        self.read(self.http.post(to).json(&json!({}))).await
    }

    /// `POST /v1/sessions/{id}/files`: write a file below `$HOME/uploads` in
    /// the session. Status 404 while the session has no files yet.
    pub async fn upload(&self, id: &str, path: &str, bytes: Vec<u8>) -> Result<()> {
        let to = format!("sessions/{}/files?path={}", encode(id), encode(path));
        self.answer(self.http.post(self.at(&to)).body(bytes))
            .await
            .map(|_| ())
    }

    /// `GET /v1/transcripts/{id}`: all a session's updates with their times,
    /// also for a while after it was deleted. `None` when there is none.
    pub async fn transcript(&self, id: &str) -> Result<Option<Transcript>> {
        self.found(&format!("transcripts/{}", encode(id))).await
    }

    /// `POST /v1/sessions/{id}/acp`: one ACP request without a connection. The
    /// answer's `result`.
    pub async fn acp_request(&self, id: &str, method: &str, params: Value) -> Result<Value> {
        let to = self.at(&format!("sessions/{}/acp", encode(id)));
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        error::outcome(self.read(self.http.post(to).json(&request)).await?)
    }

    fn at(&self, path: &str) -> String {
        format!("{}/v1/{path}", self.url)
    }

    fn authorized(&self, request: RequestBuilder) -> RequestBuilder {
        if self.token.is_empty() {
            return request;
        }
        request.bearer_auth(&self.token)
    }

    /// A successful answer. Any other is [`Error::Status`].
    async fn answer(&self, request: RequestBuilder) -> Result<Response> {
        let request = self.authorized(request).timeout(self.timeout);
        let response = request.send().await.map_err(Error::connect)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = self.body(response).await.unwrap_or_default();
        Err(Error::Status {
            status: status.as_u16(),
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }

    async fn body(&self, mut response: Response) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(Error::broken)? {
            if (body.len() + chunk.len()) as u64 > self.max_body {
                return Err(Error::TooLarge(self.max_body));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    async fn read<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let response = self.answer(request).await?;
        let body = self.body(response).await?;
        serde_json::from_slice(&body).map_err(|e| Error::Unreadable(e.to_string()))
    }

    async fn found<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>> {
        match self.read(self.http.get(self.at(path))).await {
            Ok(found) => Ok(Some(found)),
            Err(Error::Status { status, .. }) if status == StatusCode::NOT_FOUND => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// A session as the runtime shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub name: Option<String>,
    pub agent: String,
    /// `creating`, `running`, `idle`, `failed`, …
    pub status: String,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A turn the runtime runs again after a restart of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_turn: Option<Value>,
    /// Everything else, as it came.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSession {
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<Workdir>,
    /// The path the session sees its workdir at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Workdir {
    Clone {
        url: String,
        #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
        git_ref: Option<String>,
    },
}

/// Has no `Debug`, because it is a credential.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToken {
    pub token: String,
    pub session_id: String,
    pub scopes: Vec<String>,
    /// Milliseconds since 1970.
    pub expires_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    /// The session's. A deleted one is `stopped`.
    pub status: String,
    pub deleted_at: Option<String>,
    pub updates: Vec<TranscriptUpdate>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TranscriptUpdate {
    /// When the runtime received it, RFC 3339.
    pub at: String,
    /// The `update` of an ACP `session/update`.
    pub update: Value,
}

/// `value` as one part of a path or query.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_stays_one_part_of_the_path() {
        assert_eq!(encode("a b/c?ü"), "a%20b%2Fc%3F%C3%BC");
    }

    /// Real HTTPS through ring and the platform verifier:
    /// `cargo test -p rig-client -- --ignored`.
    #[tokio::test]
    #[ignore = "needs network"]
    async fn https_is_verified_against_the_systems_roots() {
        let answer = |url| async move { Client::new(url, "").unwrap().sessions().await };
        let known = answer("https://gitlab.techtailors.net").await;
        assert!(matches!(known, Err(Error::Status { .. })), "{known:?}");
        let untrusted = answer("https://untrusted-root.badssl.com").await;
        assert!(matches!(untrusted, Err(Error::Connect(_))), "{untrusted:?}");
    }
}
