use std::time::Duration;

use serde::Deserialize;

use crate::core::error::RigError;
use crate::runtime::endpoint::RuntimeEndpoint;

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
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(endpoint.insecure_tls)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| RigError::new(format!("cannot build HTTP client: {e}")))?;
        Ok(Self { http, endpoint })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.endpoint.base_url.trim_end_matches('/'), path)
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
}
