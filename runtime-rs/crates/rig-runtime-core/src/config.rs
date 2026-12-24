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
    pub session_idle_timeout_ms: u64,
    pub session_recycle_after_ms: u64,
    /// `RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS`: how long a stopped session
    /// stays stopped before the reaper archives it.
    pub session_stopped_archive_after_ms: u64,
    pub lifecycle_tick_ms: u64,
    pub gc_max_concurrency: usize,
    pub gc_grace_ms: u64,
    pub recycle_retention_ms: u64,
    /// How long a deleted session's transcript stays readable at
    /// `GET /v1/transcripts/{id}`. `0` deletes it with the session.
    pub transcript_retention_ms: u64,
    /// Secrets that may read `GET /v1/transcripts/{id}` and nothing else.
    pub transcript_tokens: Vec<String>,
    /// How long an ACP session created without an agent may stay unbound
    /// before the reaper deletes it (`RIG_UNBOUND_SESSION_TTL_MS`).
    pub unbound_session_ttl_ms: u64,
}

fn env_u64(names: &[&str], default: u64) -> Result<u64, String> {
    match env_first(names) {
        Some(v) => v
            .parse::<u64>()
            .map_err(|e| format!("invalid {}: {e}", names[0])),
        None => Ok(default),
    }
}

/// Shortest secret `RIG_TRANSCRIPT_TOKENS` accepts.
pub const MIN_TRANSCRIPT_TOKEN_LEN: usize = 32;

/// `RIG_TRANSCRIPT_TOKENS`: comma-separated, surrounding blanks and empty
/// entries dropped.
pub fn parse_transcript_tokens(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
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
            session_idle_timeout_ms: env_u64(
                &["RIG_SESSION_IDLE_TIMEOUT_MS", "KIT_SESSION_IDLE_TIMEOUT_MS"],
                900000,
            )?,
            session_recycle_after_ms: env_u64(
                &[
                    "RIG_SESSION_RECYCLE_AFTER_MS",
                    "KIT_SESSION_RECYCLE_AFTER_MS",
                ],
                82800000,
            )?,
            session_stopped_archive_after_ms: env_u64(
                &["RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS"],
                crate::sessions::DEFAULT_STOPPED_ARCHIVE_AFTER_MS,
            )?,
            lifecycle_tick_ms: env_u64(&["RIG_LIFECYCLE_TICK_MS", "KIT_LIFECYCLE_TICK_MS"], 60000)?,
            gc_max_concurrency: usize::try_from(env_u64(
                &["RIG_GC_MAX_CONCURRENCY", "KIT_GC_MAX_CONCURRENCY"],
                1,
            )?)
            .unwrap_or(usize::MAX),
            gc_grace_ms: env_u64(&["RIG_GC_GRACE_MS", "KIT_GC_GRACE_MS"], 3600000)?,
            recycle_retention_ms: env_u64(
                &["RIG_RECYCLE_RETENTION_MS", "KIT_RECYCLE_RETENTION_MS"],
                0,
            )?,
            transcript_retention_ms: env_u64(&["RIG_TRANSCRIPT_RETENTION_MS"], 0)?,
            transcript_tokens: parse_transcript_tokens(
                env_first(&["RIG_TRANSCRIPT_TOKENS"]).as_deref(),
            ),
            unbound_session_ttl_ms: env_u64(
                &["RIG_UNBOUND_SESSION_TTL_MS"],
                crate::sessions::DEFAULT_UNBOUND_TTL_MS,
            )?,
        })
    }

    #[cfg(test)]
    pub fn defaults_for_test() -> Self {
        Self {
            token: "t".into(),
            port: 7443,
            tls_cert: None,
            tls_key: None,
            plain: true,
            data_dir: PathBuf::from("/tmp"),
            session_idle_timeout_ms: 900000,
            session_recycle_after_ms: 82800000,
            session_stopped_archive_after_ms: 3600000,
            lifecycle_tick_ms: 60000,
            gc_max_concurrency: 1,
            gc_grace_ms: 3600000,
            recycle_retention_ms: 0,
            transcript_retention_ms: 0,
            transcript_tokens: Vec::new(),
            unbound_session_ttl_ms: crate::sessions::DEFAULT_UNBOUND_TTL_MS,
        }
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
        for (i, token) in self.transcript_tokens.iter().enumerate() {
            // Name the entry, never the secret.
            if token.len() < MIN_TRANSCRIPT_TOKEN_LEN {
                return Err(format!(
                    "RIG_TRANSCRIPT_TOKENS entry {} is shorter than {MIN_TRANSCRIPT_TOKEN_LEN} characters",
                    i + 1
                ));
            }
            if *token == self.token {
                return Err(format!(
                    "RIG_TRANSCRIPT_TOKENS entry {} is the runtime token; use a separate secret",
                    i + 1
                ));
            }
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
    if let Some(xdg) = rig_core::core::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("rig");
    }
    if let Some(home) = rig_core::core::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/share/rig");
    }
    PathBuf::from(".local/share/rig")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_defaults() {
        let cfg = RuntimeConfig::defaults_for_test();
        assert_eq!(cfg.session_idle_timeout_ms, 900000);
        assert_eq!(cfg.session_recycle_after_ms, 82800000);
        assert_eq!(cfg.session_stopped_archive_after_ms, 3600000);
        assert_eq!(cfg.lifecycle_tick_ms, 60000);
        assert_eq!(cfg.gc_max_concurrency, 1);
        assert_eq!(cfg.gc_grace_ms, 3600000);
        assert_eq!(cfg.recycle_retention_ms, 0);
    }

    #[test]
    fn transcript_retention_is_off_by_default() {
        let cfg = RuntimeConfig::defaults_for_test();
        assert_eq!(cfg.transcript_retention_ms, 0);
        assert!(cfg.transcript_tokens.is_empty());
    }

    #[test]
    fn transcript_tokens_split_on_commas_and_drop_blanks() {
        assert!(parse_transcript_tokens(None).is_empty());
        assert!(parse_transcript_tokens(Some(" , ")).is_empty());
        assert_eq!(parse_transcript_tokens(Some(" a ,,b,")), ["a", "b"]);
    }

    #[test]
    fn a_transcript_token_is_long_and_not_the_runtime_token() {
        let mut cfg = RuntimeConfig::defaults_for_test();
        cfg.transcript_tokens = vec!["tiny".into()];
        let err = cfg.validate().unwrap_err();
        assert_eq!(
            err,
            "RIG_TRANSCRIPT_TOKENS entry 1 is shorter than 32 characters"
        );
        assert!(!err.contains("tiny"), "an error never names the secret");

        let runtime = "r".repeat(32);
        cfg.token = runtime.clone();
        cfg.transcript_tokens = vec!["x".repeat(40), runtime];
        assert_eq!(
            cfg.validate().unwrap_err(),
            "RIG_TRANSCRIPT_TOKENS entry 2 is the runtime token; use a separate secret"
        );

        cfg.token = "t".into();
        assert!(cfg.validate().is_ok());
    }
}
