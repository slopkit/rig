//! Environment lookup helpers shared across the crate.

/// Return the first key that is set to a non-empty value.
pub fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(value) = var(key) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

/// The process environment as it was at startup, kept in memory once the
/// process environment itself is cleared ([`capture`]).
static CAPTURED: std::sync::OnceLock<
    std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
> = std::sync::OnceLock::new();

/// Copy the whole environment into memory. Call once, before the process
/// clears what it must not hand on; [`var`] and [`var_os`] read the copy for a
/// name that is no longer set.
pub fn capture() {
    CAPTURED.get_or_init(|| std::env::vars_os().collect());
}

/// `std::env::var_os`, falling back to the startup copy ([`capture`]).
pub fn var_os(key: impl AsRef<std::ffi::OsStr>) -> Option<std::ffi::OsString> {
    let key = key.as_ref();
    std::env::var_os(key).or_else(|| CAPTURED.get()?.get(key).cloned())
}

/// `std::env::var`, falling back to the startup copy ([`capture`]).
pub fn var(key: impl AsRef<std::ffi::OsStr>) -> Result<String, std::env::VarError> {
    match var_os(key) {
        Some(value) => value.into_string().map_err(std::env::VarError::NotUnicode),
        None => Err(std::env::VarError::NotPresent),
    }
}

/// Whether a variable stays in the process environment once it is cleared:
/// what the system, TLS, proxies, logging and nix need, and the runtime's own
/// `RIG_*`/`KIT_*` settings unless their name says secret. Everything else
/// (API keys, database URLs, cloud and chat credentials) lives only in the
/// startup copy.
pub fn kept_in_process(name: &str) -> bool {
    const KEEP: [&str; 22] = [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "LANG",
        "LANGUAGE",
        "TZ",
        "TMPDIR",
        "TERM",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "RUST_LOG",
        "RUST_BACKTRACE",
        "DO_NOT_TRACK",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "no_proxy",
    ];
    if KEEP.contains(&name) || name.starts_with("LC_") || name.starts_with("XDG_") {
        return true;
    }
    let upper = name.to_ascii_uppercase();
    if upper.starts_with("NIX_") {
        return !upper.contains("TOKEN");
    }
    let secret = [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "KEY",
        "IDENTITY",
        "CREDENTIAL",
    ]
    .iter()
    .any(|word| upper.contains(word));
    (upper.starts_with("RIG_") || upper.starts_with("KIT_")) && !secret
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_settings_stay_in_the_process_environment() {
        for kept in [
            "PATH",
            "LC_ALL",
            "XDG_DATA_HOME",
            "NIX_CONFIG",
            "RIG_DATA_DIR",
            "RIG_BWRAP",
            "KIT_RUNTIME_PORT",
            "https_proxy",
        ] {
            assert!(kept_in_process(kept), "{kept}");
        }
        for gone in [
            "RIG_RUNTIME_TOKEN",
            "KIT_RUNTIME_TOKEN",
            "RIG_TRANSCRIPT_TOKENS",
            "RIG_REGISTRY_PASSWORD",
            "RIG_AGE_IDENTITY",
            "DEEPSEEK_API_KEY",
            "OPENROUTER_API_KEY",
            "GITLAB_TOKEN",
            "GITLAB_WEBHOOK_TOKEN",
            "SLACK_BOT_TOKEN",
            "SLACK_SIGNING_SECRET",
            "HUNT_TOKEN",
            "DATABASE_URL",
            "FLUE_DATABASE_URL",
            "AWS_SECRET_ACCESS_KEY",
            "NIX_ACCESS_TOKENS",
            "KUBERNETES_SERVICE_HOST",
        ] {
            assert!(!kept_in_process(gone), "{gone}");
        }
    }
}
