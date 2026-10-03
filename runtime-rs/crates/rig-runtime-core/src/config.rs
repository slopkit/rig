//! Runtime process configuration, from `RIG_*`/`KIT_*` environment variables.

use std::path::PathBuf;

use rig_core::core::env::env_first;

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub token: String,
    pub port: u16,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub plain: bool,
    pub data_dir: PathBuf,
}

impl RuntimeConfig {
    /// Read config from the environment. Returns a human-readable error when a
    /// required value is missing or malformed.
    pub fn from_env() -> Result<Self, String> {
        let token = env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]).unwrap_or_default();
        let port = env_first(&["RIG_RUNTIME_PORT", "KIT_RUNTIME_PORT"])
            .map(|value| {
                value
                    .parse::<u16>()
                    .map_err(|e| format!("invalid port '{value}': {e}"))
            })
            .transpose()?
            .unwrap_or(7443);
        let tls_cert = env_first(&["RIG_TLS_CERT", "KIT_TLS_CERT"]).map(PathBuf::from);
        let tls_key = env_first(&["RIG_TLS_KEY", "KIT_TLS_KEY"]).map(PathBuf::from);
        let plain = matches!(
            env_first(&["RIG_RUNTIME_PLAIN", "KIT_RUNTIME_PLAIN"]).as_deref(),
            Some("1") | Some("true")
        );
        let data_dir = data_dir();
        Ok(Self {
            token,
            port,
            tls_cert,
            tls_key,
            plain,
            data_dir,
        })
    }

    /// TLS is mandatory unless `RIG_RUNTIME_PLAIN` is set. Returns an error
    /// describing the missing pieces otherwise.
    pub fn validate(&self) -> Result<(), String> {
        if self.token.is_empty() {
            return Err("RIG_RUNTIME_TOKEN is required".to_string());
        }
        if !self.plain && (self.tls_cert.is_none() || self.tls_key.is_none()) {
            return Err(
                "TLS requires RIG_TLS_CERT and RIG_TLS_KEY (or set RIG_RUNTIME_PLAIN=1)"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// `$RIG_DATA_DIR`/`$KIT_DATA_DIR`, else `$XDG_DATA_HOME/rig`, else
/// `~/.local/share/rig` — matching the TypeScript `kitDataDir()`.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = env_first(&["RIG_DATA_DIR", "KIT_DATA_DIR"]) {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("rig");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/rig");
    }
    PathBuf::from(".local/share/rig")
}
