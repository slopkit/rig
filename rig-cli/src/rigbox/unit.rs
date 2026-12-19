//! The systemd user unit that keeps a box's runtime up, and the token it runs
//! with.
//!
//! Same convention as the NixOS module (`nix/rig-box/module.nix`): plain HTTP
//! on `127.0.0.1:<port>` (`RIG_RUNTIME_PLAIN=1`, `RIG_RUNTIME_PORT`, default
//! 7443), the administrative token generated once into
//! `~/.config/rig/box-runtime-token` (64 hex characters, mode 0600) and passed
//! as `RIG_RUNTIME_TOKEN`. `rig runtime start --foreground` then writes the
//! CLI's `runtime.json` (`url`, `token`, `port`) itself. T3's server gets
//! `RIG_RUNTIME_URL` and `RIG_RUNTIME_TOKEN` in its environment, so the
//! `rig acp` it starts per thread uses this runtime.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::core::paths::Paths;

pub const UNIT_NAME: &str = "rig-runtime.service";

/// The box runtime's port, as in the NixOS module's `runtime.port`.
pub const DEFAULT_PORT: u16 = 7443;

/// `$RIG_RUNTIME_PORT` when the shell that runs setup sets one, else 7443.
pub fn port() -> u16 {
    crate::core::env::env_first(&["RIG_RUNTIME_PORT"])
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// `http://127.0.0.1:<port>`.
pub fn runtime_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// `<config dir>/box-runtime-token` (`~/.config/rig/box-runtime-token`).
pub fn token_path(paths: &Paths) -> PathBuf {
    paths.config_dir().join("box-runtime-token")
}

/// The token in `path`, when the file holds one.
pub fn read_token(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// Read the token, or generate one (32 random bytes as hex, mode 0600) when
/// the file is missing or empty. Returns the token and whether it is new.
pub fn ensure_token(path: &Path) -> std::io::Result<(String, bool)> {
    if let Some(token) = read_token(path) {
        return Ok((token, false));
    }
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let token = hex::encode(bytes);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::core::atomic::write(path, &token)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok((token, true))
}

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
/// restarts the service. The token is read from `token_file` when the service
/// starts, so it never appears in the unit. `env` is copied as `Environment=`
/// lines (PATH, so `nix` and `bwrap` in `~/.local/bin` resolve; the `RIG_*`
/// directories when the operator moved them).
pub fn render(
    rig: &Path,
    version: &str,
    token_file: &Path,
    port: u16,
    env: &[(String, String)],
) -> String {
    let mut text = String::new();
    text.push_str("# Written by `rig box setup`. Rerun it to update; edits are replaced.\n");
    text.push_str(&format!("# rig runtime {version}\n"));
    text.push_str("[Unit]\n");
    text.push_str("Description=SlopKit Rig runtime (rig box)\n");
    text.push_str("After=network-online.target\n");
    text.push_str("Wants=network-online.target\n\n");
    text.push_str("[Service]\n");
    text.push_str("Type=simple\n");
    text.push_str(&format!("Environment={}\n", quote("RIG_RUNTIME_PLAIN=1")));
    text.push_str(&format!(
        "Environment={}\n",
        quote(&format!("RIG_RUNTIME_PORT={port}"))
    ));
    for (key, value) in env {
        text.push_str(&format!(
            "Environment={}\n",
            quote(&format!("{key}={value}"))
        ));
    }
    // `$$` is systemd's literal `$`; the paths are the script's $0 and $1.
    text.push_str(&format!(
        "ExecStart=/bin/sh -c {} {} {}\n",
        quote("RIG_RUNTIME_TOKEN=\"$$(cat \"$$0\")\" && export RIG_RUNTIME_TOKEN && exec \"$$1\" runtime start --foreground"),
        quote(&token_file.to_string_lossy()),
        quote(&rig.to_string_lossy())
    ));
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

    fn unit(rig: &str, version: &str) -> String {
        render(
            Path::new(rig),
            version,
            Path::new("/home/me/.config/rig/box-runtime-token"),
            7443,
            &[("PATH".into(), "/home/me/.local/bin:/usr/bin".into())],
        )
    }

    #[test]
    fn the_unit_runs_a_plain_loopback_runtime_with_the_token_file() {
        let text = unit("/home/me/my bin/rig", "0.5.17");
        assert!(text.contains("# rig runtime 0.5.17\n"));
        assert!(text.contains("Environment=\"RIG_RUNTIME_PLAIN=1\"\n"));
        assert!(text.contains("Environment=\"RIG_RUNTIME_PORT=7443\"\n"));
        assert!(text.contains("Environment=\"PATH=/home/me/.local/bin:/usr/bin\"\n"));
        assert!(text.contains(
            "ExecStart=/bin/sh -c \"RIG_RUNTIME_TOKEN=\\\"$$(cat \\\"$$0\\\")\\\" && export RIG_RUNTIME_TOKEN && exec \\\"$$1\\\" runtime start --foreground\" \"/home/me/.config/rig/box-runtime-token\" \"/home/me/my bin/rig\"\n"
        ), "{text}");
        assert!(
            !text.contains("Environment=\"RIG_RUNTIME_TOKEN"),
            "no token value in the unit"
        );
        assert!(text.contains("WantedBy=default.target"));
    }

    #[test]
    fn quoting_escapes_systemd_specials() {
        assert_eq!(quote(r#"a"b\c%d"#), r#""a\"b\\c%%d""#);
    }

    #[test]
    fn another_version_is_another_unit() {
        assert_ne!(unit("/r", "1"), unit("/r", "2"));
    }

    #[test]
    fn the_token_is_generated_once_and_private() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rig/box-runtime-token");
        let (token, new) = ensure_token(&path).expect("token");
        assert!(new);
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        let (again, new) = ensure_token(&path).expect("token");
        assert!(!new);
        assert_eq!(again, token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
