//! The systemd user unit that keeps a box's runtime up.
//!
//! The unit runs `rig runtime start --foreground`, the same runtime, port, token
//! and TLS settings the CLI's own auto-start uses, so `rig acp` launched by T3
//! finds a runtime of its own version and never spawns a second one.

use std::path::{Path, PathBuf};

pub const UNIT_NAME: &str = "rig-runtime.service";

/// `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/rig-runtime.service`.
pub fn unit_path() -> PathBuf {
    let config = crate::core::env::env_first(&["XDG_CONFIG_HOME"])
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(crate::core::env::env_first(&["HOME"]).unwrap_or_else(|| "/".into()))
                .join(".config")
        });
    config.join("systemd").join("user").join(UNIT_NAME)
}

/// Quote one word for a systemd command line or `Environment=` assignment:
/// backslash and double quote are escaped, `%` is doubled (specifier), and the
/// word is wrapped in double quotes.
pub fn quote(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('"');
    for ch in word.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The unit text. `version` is the runtime version this rig expects: it is
/// written into the file, so a rig of another version sees a changed unit and
/// restarts the service. `env` is copied as `Environment=` lines (PATH, so
/// `nix` and `bwrap` in `~/.local/bin` resolve; the `RIG_*` directories when
/// the operator moved them).
pub fn render(rig: &Path, version: &str, env: &[(String, String)]) -> String {
    let mut text = String::new();
    text.push_str("# Written by `rig box setup`. Rerun it to update; edits are replaced.\n");
    text.push_str(&format!("# rig runtime {version}\n"));
    text.push_str("[Unit]\n");
    text.push_str("Description=SlopKit Rig runtime (rig box)\n");
    text.push_str("After=network-online.target\n");
    text.push_str("Wants=network-online.target\n\n");
    text.push_str("[Service]\n");
    text.push_str("Type=simple\n");
    text.push_str(&format!(
        "ExecStart={} runtime start --foreground\n",
        quote(&rig.to_string_lossy())
    ));
    for (key, value) in env {
        text.push_str(&format!(
            "Environment={}\n",
            quote(&format!("{key}={value}"))
        ));
    }
    text.push_str("Restart=on-failure\n");
    text.push_str("RestartSec=5\n");
    // The runtime drains sessions on SIGTERM (turn grace + shutdown grace, 85 s
    // by default) before it exits.
    text.push_str("TimeoutStopSec=120\n\n");
    text.push_str("[Install]\n");
    text.push_str("WantedBy=default.target\n");
    text
}

/// The environment the unit carries from the shell that ran `rig box setup`.
pub fn carried_env() -> Vec<(String, String)> {
    let mut env = Vec::new();
    for key in [
        "PATH",
        "RIG_DATA_DIR",
        "RIG_CONFIG_DIR",
        "RIG_CACHE_DIR",
        "RIG_USER_CONFIG",
        "RIG_RUNTIME_PORT",
        "RIG_BWRAP",
        "NP_LOCATION",
    ] {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                env.push((key.to_string(), value));
            }
        }
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_runs_the_foreground_runtime_with_quoted_paths() {
        let text = render(
            Path::new("/home/me/my bin/rig"),
            "0.5.17",
            &[("PATH".into(), "/home/me/.local/bin:/usr/bin".into())],
        );
        assert!(text.contains("# rig runtime 0.5.17\n"));
        assert!(text.contains("ExecStart=\"/home/me/my bin/rig\" runtime start --foreground\n"));
        assert!(text.contains("Environment=\"PATH=/home/me/.local/bin:/usr/bin\"\n"));
        assert!(text.contains("WantedBy=default.target"));
    }

    #[test]
    fn quoting_escapes_systemd_specials() {
        assert_eq!(quote(r#"a"b\c%d"#), r#""a\"b\\c%%d""#);
    }

    #[test]
    fn another_version_is_another_unit() {
        let path = Path::new("/r");
        assert_ne!(render(path, "1", &[]), render(path, "2", &[]));
    }
}
