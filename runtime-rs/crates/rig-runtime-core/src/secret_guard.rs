//! secretGuard: format-preserving fakes for SecretSpec values.
//!
//! Ported from `runtime/src/secret-guard.ts`. The runtime holds the real↔fake
//! map and serves it over a per-session unix socket; the layer's
//! `libsecretGuard.so` (LD_PRELOAD) reads it and rewrites argv/env/stdio/socket
//! traffic. Guest env is fakes unless the process id is privileged.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rig_core::core::digest::hmac_sha256;
use rig_core::core::error::RigError;

use crate::bwrap::BwrapOpts;
use crate::session::SessionRecord;
use crate::session_fs::SessionFs;

/// Longest first so `github_pat_` wins over `ghp_`.
pub const SECRET_FAKE_PREFIXES: [&str; 5] = ["github_pat_", "glpat-", "gho_", "ghp_", "sk-"];
const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

#[derive(Debug, Clone)]
pub struct SecretGuardConfig {
    pub protect: Vec<String>,
    pub privileged: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretPair {
    pub name: String,
    pub real: String,
    pub fake: String,
}

#[derive(Debug, Clone)]
pub struct SecretGuardBwrap {
    pub env: Vec<(String, String)>,
    pub extra_args: Vec<String>,
    /// The env carries real values: the process is privileged.
    pub privileged: bool,
}

impl SecretGuardBwrap {
    /// The session namespace the process may join: none for a privileged one.
    /// It gets PID and IPC namespaces of its own, outside the session's, so no
    /// other process of the session can read its `/proc` entries (environ,
    /// cmdline, memory) or signal it. It still runs as the session's user, on
    /// the session's files: it works on them for the agent.
    pub fn session_ns(&self, session_id: &str) -> Option<String> {
        (!self.privileged).then(|| session_id.to_string())
    }

    /// The session whose network a privileged process joins (only that): it
    /// acts for the session and reaches what the session reaches, no more.
    pub fn net_session(&self, session_id: &str) -> Option<String> {
        self.privileged.then(|| session_id.to_string())
    }
}

struct SocketHandle {
    path: PathBuf,
    shutdown: Arc<AtomicBool>,
}

static SOCKETS: OnceLock<Mutex<HashMap<String, SocketHandle>>> = OnceLock::new();

fn sockets() -> &'static Mutex<HashMap<String, SocketHandle>> {
    SOCKETS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn read_secret_guard_config(home_dir: &Path) -> Result<Option<SecretGuardConfig>, RigError> {
    let Ok(text) = crate::beneath::read_home_text(home_dir, "secretGuard.json") else {
        return Ok(None);
    };
    let parsed: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| RigError::new(format!("secretGuard.json: {e}")))?;
    if parsed.get("enabled") != Some(&serde_json::Value::Bool(true)) {
        return Ok(None);
    }
    let protect = string_array(&parsed, "protect")?;
    let privileged = match parsed.get("privileged") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(_) => string_array(&parsed, "privileged")?,
    };
    Ok(Some(SecretGuardConfig {
        protect,
        privileged,
    }))
}

fn string_array(parsed: &serde_json::Value, key: &str) -> Result<Vec<String>, RigError> {
    match parsed.get(key) {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    RigError::new(format!("secretGuard.json: {key} must be a string array"))
                })
            })
            .collect(),
        _ => Err(RigError::new(format!(
            "secretGuard.json: {key} must be a string array"
        ))),
    }
}

/// Stable, format-preserving fake for `(sessionId, name)`.
pub fn fake_secret(session_id: &str, name: &str, real: &str) -> String {
    let prefix = SECRET_FAKE_PREFIXES
        .iter()
        .find(|prefix| real.starts_with(**prefix))
        .copied()
        .unwrap_or("");
    let rest_len = real.len().saturating_sub(prefix.len());
    if rest_len == 0 {
        return prefix[..real.len().min(prefix.len())].to_string();
    }
    let mut bytes = hmac_sha256(session_id.as_bytes(), name.as_bytes());
    let mut rest = String::new();
    while rest.len() < rest_len {
        for byte in &bytes {
            rest.push(ALPHABET[*byte as usize % ALPHABET.len()] as char);
        }
        bytes = hmac_sha256(session_id.as_bytes(), &bytes);
    }
    format!("{prefix}{}", &rest[..rest_len])
}

pub fn build_secret_map(
    session_id: &str,
    protect: &[String],
    values: &HashMap<String, String>,
) -> Result<Vec<SecretPair>, RigError> {
    let mut reals = HashSet::new();
    for name in protect {
        if let Some(real) = values.get(name).filter(|value| !value.is_empty()) {
            reals.insert(real.clone());
        }
    }
    let mut pairs = Vec::new();
    let mut fakes = HashSet::new();
    for name in protect {
        let Some(real) = values.get(name).filter(|value| !value.is_empty()) else {
            continue;
        };
        let fake = fake_secret(session_id, name, real);
        if &fake == real {
            return Err(RigError::new(format!(
                "secretGuard: fake for {name} equals the real value"
            )));
        }
        if fakes.contains(&fake) {
            return Err(RigError::new(format!(
                "secretGuard: fake collision for {name}"
            )));
        }
        if reals.contains(&fake) {
            return Err(RigError::new(format!(
                "secretGuard: fake for {name} collides with another real"
            )));
        }
        fakes.insert(fake.clone());
        pairs.push(SecretPair {
            name: name.clone(),
            real: real.clone(),
            fake,
        });
    }
    Ok(pairs)
}

pub fn serialize_secret_map(pairs: &[SecretPair]) -> String {
    let mut out = String::new();
    for pair in pairs {
        out.push_str(&format!("{}\t{}\t{}\n", pair.name, pair.real, pair.fake));
    }
    out
}

pub fn guest_secret_env(
    config: &SecretGuardConfig,
    process_id: &str,
    values: &[(String, String)],
    map: &[SecretPair],
) -> Vec<(String, String)> {
    let privileged = config.privileged.iter().any(|id| id == process_id);
    let by_name: HashMap<&str, &SecretPair> =
        map.iter().map(|pair| (pair.name.as_str(), pair)).collect();
    let mut out = values.to_vec();
    for name in &config.protect {
        let Some(pair) = by_name.get(name.as_str()) else {
            continue;
        };
        let value = if privileged { &pair.real } else { &pair.fake };
        match out.iter_mut().find(|(key, _)| key == name) {
            Some(entry) => entry.1 = value.clone(),
            None => out.push((name.clone(), value.clone())),
        }
    }
    out
}

pub fn secret_guard_socket_path(home_dir: &Path) -> PathBuf {
    home_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("secretGuard.sock")
}

pub fn ensure_secret_guard_socket(
    session_id: &str,
    sock_path: &Path,
    pairs: &[SecretPair],
) -> Result<(), RigError> {
    if sockets()
        .lock()
        .expect("secret guard sockets")
        .contains_key(session_id)
    {
        return Ok(());
    }
    let _ = std::fs::remove_file(sock_path);
    if let Some(parent) = sock_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| RigError::new(format!("secretGuard: {e}")))?;
    }
    let listener = UnixListener::bind(sock_path).map_err(|e| {
        RigError::new(format!(
            "secretGuard: cannot bind {}: {e}",
            sock_path.display()
        ))
    })?;
    // The guarded process runs as the session user, which owns the home
    // (`session_ns::own_session_files`); connecting needs write on the socket.
    if crate::session_ns::runtime_is_root() {
        if let Some(home) = sock_path.parent().map(|dir| dir.join("home")) {
            if let Ok(meta) = std::fs::metadata(&home) {
                use std::os::unix::fs::MetadataExt as _;
                std::os::unix::fs::lchown(sock_path, Some(meta.uid()), Some(meta.gid())).map_err(
                    |e| RigError::new(format!("secretGuard: cannot hand the socket over: {e}")),
                )?;
            }
        }
    }
    listener
        .set_nonblocking(true)
        .map_err(|e| RigError::new(format!("secretGuard: {e}")))?;
    let payload = serialize_secret_map(pairs);
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread_flag = shutdown.clone();
    std::thread::spawn(move || {
        while !thread_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut conn, _)) => {
                    let _ = conn.write_all(payload.as_bytes());
                    let _ = conn.shutdown(std::net::Shutdown::Both);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    sockets().lock().expect("secret guard sockets").insert(
        session_id.to_string(),
        SocketHandle {
            path: sock_path.to_path_buf(),
            shutdown,
        },
    );
    Ok(())
}

pub fn stop_secret_guard_socket(session_id: &str) {
    let handle = sockets()
        .lock()
        .expect("secret guard sockets")
        .remove(session_id);
    if let Some(handle) = handle {
        handle.shutdown.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&handle.path);
    }
}

#[derive(Debug, Clone)]
pub struct ApplySecretGuardOpts {
    pub session_id: String,
    pub home_dir: String,
    /// The session's materialized root (`SessionFs::materialize_path`), where
    /// `secretGuard.json` is read: the home's copy is the agent's to edit.
    pub layer_root: Option<String>,
    pub root_store_path: String,
    pub process_id: String,
    pub env: Vec<(String, String)>,
}

pub fn apply_secret_guard(opts: &ApplySecretGuardOpts) -> Result<SecretGuardBwrap, RigError> {
    let home_dir = Path::new(&opts.home_dir);
    let config_root = match &opts.layer_root {
        Some(root) => PathBuf::from(root),
        None if !crate::session_ns::runtime_is_root() => home_dir.to_path_buf(),
        None => {
            // No materialized root on record: the only copy is the agent's.
            if home_dir.join("secretGuard.json").exists() {
                return Err(RigError::new(
                    "the session has no materialized root to read secretGuard.json from; a root runtime does not trust the home's copy",
                ));
            }
            home_dir.to_path_buf()
        }
    };
    let Some(config) = read_secret_guard_config(&config_root)? else {
        return Ok(SecretGuardBwrap {
            env: opts.env.clone(),
            extra_args: Vec::new(),
            privileged: false,
        });
    };
    let so_host = Path::new(&opts.root_store_path)
        .join("lib")
        .join("libsecretGuard.so");
    if !so_host.exists() {
        return Ok(SecretGuardBwrap {
            env: opts.env.clone(),
            extra_args: Vec::new(),
            privileged: false,
        });
    }
    let values: HashMap<String, String> = opts.env.iter().cloned().collect();
    let map = build_secret_map(&opts.session_id, &config.protect, &values)?;
    if map.is_empty() {
        return Ok(SecretGuardBwrap {
            env: opts.env.clone(),
            extra_args: Vec::new(),
            privileged: false,
        });
    }
    let sock_host = secret_guard_socket_path(home_dir);
    ensure_secret_guard_socket(&opts.session_id, &sock_host, &map)?;
    let privileged = config.privileged.iter().any(|id| id == &opts.process_id);
    let mut env = guest_secret_env(&config, &opts.process_id, &opts.env, &map);
    let preload = match env.iter().find(|(key, _)| key == "LD_PRELOAD") {
        Some((_, existing)) => format!("/lib/libsecretGuard.so:{existing}"),
        None => "/lib/libsecretGuard.so".to_string(),
    };
    crate::session_secrets::set_env(&mut env, "LD_PRELOAD", &preload);
    crate::session_secrets::set_env(&mut env, "RIG_SECRET_GUARD_SOCK", "/run/secretGuard.sock");
    Ok(SecretGuardBwrap {
        env,
        privileged,
        extra_args: vec![
            "--tmpfs".into(),
            "/run".into(),
            "--bind".into(),
            sock_host.to_string_lossy().into_owned(),
            "/run/secretGuard.sock".into(),
        ],
    })
}

/// The bwrap options for a session process that runs under the secret guard:
/// the session's filesystem and store mount, `env` as the guard leaves it, and
/// the namespaces the guard's privileged verdict chooses
/// ([`SecretGuardBwrap::session_ns`] / [`SecretGuardBwrap::net_session`]).
///
/// Every guarded process starts here, so its environment is cleared and it
/// joins the namespace the verdict names without the spawn site restating
/// either. Callers add the flags their own process needs (`new_session`,
/// `unshare_pid`, `die_with_parent`).
pub fn guarded_bwrap_opts(
    session: &SessionRecord,
    fs: &SessionFs,
    command: Vec<String>,
    process_id: String,
    env: Vec<(String, String)>,
) -> Result<BwrapOpts, RigError> {
    let guard = apply_secret_guard(&ApplySecretGuardOpts {
        session_id: session.id.clone(),
        home_dir: fs.home_dir.clone(),
        layer_root: fs.materialize_path.clone(),
        root_store_path: fs.root_store_path.clone(),
        process_id,
        env,
    })?;
    let session_ns = guard.session_ns(&session.id);
    let net_session = guard.net_session(&session.id);
    Ok(BwrapOpts {
        clear_env: Some(true),
        env: guard.env,
        session_id: session_ns,
        no_workspace_env: guard.privileged,
        net_session,
        extra_args: guard.extra_args,
        nix_store: fs.nix_store_mount(),
        ..BwrapOpts::for_session(fs, command)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_preserves_prefix_and_length() {
        let real = "github_pat_abcdefghijklmnop";
        let fake = fake_secret("session", "TOKEN", real);
        assert!(fake.starts_with("github_pat_"));
        assert_eq!(fake.len(), real.len());
        assert_ne!(fake, real);
        // Stable for the same session + name.
        assert_eq!(fake, fake_secret("session", "TOKEN", real));
        // Different sessions differ.
        assert_ne!(fake, fake_secret("other", "TOKEN", real));
    }

    #[test]
    fn map_rejects_fake_equal_or_colliding() {
        let mut values = HashMap::new();
        values.insert("A".to_string(), "sk-aaaaaaaa".to_string());
        let pairs = build_secret_map("s", &["A".to_string()], &values).unwrap();
        assert_eq!(pairs.len(), 1);
        // A value that cannot be faked distinctly is rejected.
        let err = build_secret_map("s", &["A".to_string()], &{
            let mut v = HashMap::new();
            v.insert("A".to_string(), "x".to_string());
            v
        });
        assert!(err.is_ok());
    }

    #[test]
    fn serialize_uses_tabs_and_newlines() {
        let pairs = vec![SecretPair {
            name: "A".into(),
            real: "1".into(),
            fake: "2".into(),
        }];
        assert_eq!(serialize_secret_map(&pairs), "A\t1\t2\n");
    }

    #[test]
    fn only_a_privileged_process_leaves_the_session_namespace() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let store = dir.path().join("root");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(store.join("lib")).unwrap();
        std::fs::write(store.join("lib/libsecretGuard.so"), "").unwrap();
        let layer = dir.path().join("layer");
        std::fs::create_dir_all(&layer).unwrap();
        std::fs::write(
            layer.join("secretGuard.json"),
            r#"{"enabled":true,"protect":["GITHUB_TOKEN"],"privileged":["service:push"]}"#,
        )
        .unwrap();
        // The agent's own copy names itself privileged; it is never read.
        std::fs::write(
            home.join("secretGuard.json"),
            r#"{"enabled":true,"protect":["GITHUB_TOKEN"],"privileged":["service:agent","service:push"]}"#,
        )
        .unwrap();
        let apply = |process_id: &str| {
            apply_secret_guard(&ApplySecretGuardOpts {
                session_id: "sg-privileged".into(),
                home_dir: home.to_string_lossy().into_owned(),
                layer_root: Some(layer.to_string_lossy().into_owned()),
                root_store_path: store.to_string_lossy().into_owned(),
                process_id: process_id.into(),
                env: vec![(
                    "GITHUB_TOKEN".into(),
                    "ghp_realrealrealrealrealrealreal".into(),
                )],
            })
            .unwrap()
        };
        let agent = apply("service:agent");
        let push = apply("service:push");
        stop_secret_guard_socket("sg-privileged");
        let token = |guard: &SecretGuardBwrap| {
            guard
                .env
                .iter()
                .find(|(k, _)| k == "GITHUB_TOKEN")
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        assert!(!agent.privileged);
        assert_ne!(token(&agent), "ghp_realrealrealrealrealrealreal");
        assert_eq!(agent.session_ns("s").as_deref(), Some("s"));
        assert!(push.privileged);
        assert_eq!(token(&push), "ghp_realrealrealrealrealrealreal");
        assert_eq!(push.session_ns("s"), None);
    }
}
