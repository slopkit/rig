//! Bubblewrap argv construction — the session sandbox boundary.
//!
//! Ported verbatim from `runtime/src/bwrap.ts`. Exact flag order matters: the
//! argv tests lock it. Environment isolation defaults to `--clearenv`, so host
//! tokens, SSH agent sockets, and CI credentials never reach agent processes.

use std::path::{Path, PathBuf};

use rig_core::core::env::env_first;
use rig_core::core::error::RigError;

/// Guest path the session home is bound onto.
pub const GUEST_HOME: &str = "/home/agent";
/// Guest working directory — the bind of the session's workdir.
pub const GUEST_WORKDIR: &str = "/home/agent/workdir";

const TLS_CA_BUNDLE: &str = "/etc/ssl/certs/ca-bundle.crt";

/// TLS env for the CA bundle shipped by the base layer (`pkgs.cacert`). Git
/// and libcurl ignore `SSL_CERT_FILE`, so point them at the bundle explicitly —
/// without these, `git fetch` fails with "unable to get local issuer
/// certificate" inside the sandbox.
pub fn session_tls_env() -> [(&'static str, &'static str); 5] {
    [
        ("SSL_CERT_FILE", TLS_CA_BUNDLE),
        ("NIX_SSL_CERT_FILE", TLS_CA_BUNDLE),
        ("NODE_EXTRA_CA_CERTS", TLS_CA_BUNDLE),
        ("GIT_SSL_CAINFO", TLS_CA_BUNDLE),
        ("CURL_CA_BUNDLE", TLS_CA_BUNDLE),
    ]
}

/// Host directory that bwrap binds onto `/nix/store`.
pub fn nix_store_source(root_store_path: &str) -> String {
    let marker = "/nix/store/";
    match root_store_path.find(marker) {
        Some(i) => root_store_path[..i + marker.len() - 1].to_string(),
        None => "/nix/store".to_string(),
    }
}

/// Join an absolute guest path onto a host session-root directory.
fn path_in_root(root: &str, guest_path: &str) -> PathBuf {
    let mut path = PathBuf::from(root);
    for segment in guest_path.split('/').filter(|s| !s.is_empty()) {
        path.push(segment);
    }
    path
}

/// True when the command at `abs_path` resolves inside the session root,
/// including store-absolute symlinks.
fn command_resolves_in_root(root: &str, abs_path: &str) -> bool {
    let candidate = path_in_root(root, abs_path);
    let Ok(meta) = std::fs::symlink_metadata(&candidate) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        let Ok(target) = std::fs::read_link(&candidate) else {
            return false;
        };
        let target = target.to_string_lossy();
        if !target.starts_with('/') {
            let base = candidate.parent().unwrap_or_else(|| Path::new("."));
            return base.join(target.as_ref()).exists();
        }
        if path_in_root(root, &target).exists() {
            return true;
        }
        if let Some(rest) = target.strip_prefix("/nix/store/") {
            return Path::new(&nix_store_source(root)).join(rest).exists();
        }
        return false;
    }
    meta.is_file()
}

/// Bind the host command over a dangling store symlink in the session root.
pub fn host_command_overlay(command: &[String], root_store_path: Option<&str>) -> Vec<String> {
    let Some(requested) = command.first() else {
        return Vec::new();
    };
    if !requested.starts_with('/') {
        return Vec::new();
    }
    if let Some(root) = root_store_path {
        if command_resolves_in_root(root, requested) {
            return Vec::new();
        }
    }
    let name = requested.rsplit('/').next().unwrap_or(requested);
    let source = if Path::new(requested).exists() {
        Some(requested.clone())
    } else {
        which(name)
    };
    let Some(source) = source else {
        return Vec::new();
    };
    let resolved = std::fs::canonicalize(&source)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or(source);
    vec!["--ro-bind".to_string(), resolved.clone(), resolved]
}

/// Set when the sandbox should keep the host environment for debugging.
pub fn bwrap_keep_host_env() -> bool {
    matches!(
        env_first(&["RIG_BWRAP_KEEP_ENV", "KIT_BWRAP_KEEP_ENV"]).as_deref(),
        Some("1")
    )
}

/// Overlay host resolver files onto session-root placeholders.
pub fn host_resolver_binds() -> Vec<String> {
    let mut out = Vec::new();
    for path in ["/etc/resolv.conf", "/etc/hosts"] {
        if Path::new(path).exists() {
            out.push("--ro-bind".to_string());
            out.push(path.to_string());
            out.push(path.to_string());
        }
    }
    out
}

/// Bind the Nix store that contains this root (shared `/data/store` or host).
pub fn nix_store_bind(root_store_path: &str) -> Vec<String> {
    vec![
        "--ro-bind".to_string(),
        nix_store_source(root_store_path),
        "/nix/store".to_string(),
    ]
}

/// Resolve the host bubblewrap binary (`RIG_BWRAP`/`KIT_BWRAP`, PATH, or
/// nix-portable's static bwrap).
pub fn resolve_bwrap() -> Result<String, RigError> {
    let override_bin = env_first(&["RIG_BWRAP", "KIT_BWRAP"]);
    if let Some(value) = override_bin {
        if !value.is_empty() {
            return Ok(value);
        }
    }
    if let Some(found) = which("bwrap") {
        return Ok(found);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let np_root = env_first(&["NP_LOCATION"])
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| home.clone());
    let candidates = [
        Path::new(&home).join(".local/bin/bwrap"),
        Path::new(&np_root).join(".nix-portable/bin/bwrap"),
        Path::new(&np_root).join("bin/bwrap"),
    ];
    for candidate in candidates {
        if candidate.exists() {
            return Ok(candidate.to_string_lossy().into_owned());
        }
    }
    Err(RigError::new(
        "bubblewrap (bwrap) is not on PATH — install.sh links nix-portable's static bwrap, or set RIG_BWRAP=/path/to/bwrap",
    ))
}

/// Hint when nix-portable bwrap cannot create a user namespace (Ubuntu 24.04 AppArmor).
pub fn format_bwrap_spawn_hint(stderr: &str) -> String {
    if !stderr
        .to_ascii_lowercase()
        .contains("setting up uid map: permission denied")
    {
        return String::new();
    }
    " AppArmor is blocking unprivileged user namespaces (Ubuntu 24.04+). \
     Run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0"
        .to_string()
}

/// Writable per-session Nix store: an overlay of the shared store (lower) with
/// a session-private upper/work, the session store DB state bound at
/// `/nix/var/nix`, and the `nix` bin dir to prepend to `PATH`.
#[derive(Debug, Clone, Default)]
pub struct NixStoreMount {
    /// Shared store directory used as the overlay lower (`…/nix/store`).
    pub lower: String,
    /// Per-session overlay upper (host path).
    pub upper: String,
    /// Per-session overlay work dir (host path, same filesystem as `upper`).
    pub work: String,
    /// Per-session state dir, bound at `/nix/var/nix`.
    pub state: String,
    /// Extra PATH entry holding the runtime-provided `nix` (`/nix/store/…/bin`).
    pub nix_bin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BwrapOpts {
    pub root_store_path: String,
    pub home_dir: String,
    pub workdir_host_path: String,
    pub command: Vec<String>,
    pub clear_env: Option<bool>,
    /// Extra variables to set inside the sandbox (values are literal), in order.
    pub env: Vec<(String, String)>,
    pub unshare_pid: bool,
    pub die_with_parent: bool,
    /// Extra bwrap args inserted before the command (secretGuard socket bind).
    pub extra_args: Vec<String>,
    /// When set, `/nix/store` is a writable per-session overlay.
    pub nix_store: Option<NixStoreMount>,
}

/// Full `bwrap ...` argv for entering a session root.
pub fn bwrap_enter_args(opts: &BwrapOpts) -> Result<Vec<String>, RigError> {
    let bwrap = resolve_bwrap()?;
    Ok(build_argv(&bwrap, bwrap_keep_host_env(), opts))
}

fn build_argv(bwrap: &str, keep_host_env: bool, opts: &BwrapOpts) -> Vec<String> {
    let clear_env = opts.clear_env.unwrap_or(true) && !keep_host_env;
    let overlay = host_command_overlay(&opts.command, Some(&opts.root_store_path));
    let mut command: Vec<String> = if overlay.len() == 3 {
        std::iter::once(overlay[1].clone())
            .chain(opts.command.iter().skip(1).cloned())
            .collect()
    } else {
        opts.command.clone()
    };
    for part in command.iter_mut() {
        if let Some(rest) = part.strip_prefix("./") {
            *part = format!("{GUEST_HOME}/{rest}");
        }
    }

    let mut argv: Vec<String> = Vec::new();
    argv.push(bwrap.to_string());
    if clear_env {
        argv.push("--clearenv".to_string());
    }
    if opts.unshare_pid {
        argv.push("--unshare-pid".to_string());
    }
    if opts.die_with_parent {
        argv.push("--die-with-parent".to_string());
    }
    argv.push("--ro-bind".to_string());
    argv.push(opts.root_store_path.clone());
    argv.push("/".to_string());
    argv.extend(host_resolver_binds());
    for value in ["/home", GUEST_HOME] {
        argv.push("--dir".to_string());
        argv.push(value.to_string());
    }
    argv.push("--tmpfs".to_string());
    argv.push("/tmp".to_string());
    match &opts.nix_store {
        Some(m) => {
            for value in ["/dev", "/proc"] {
                argv.push("--dir".to_string());
                argv.push(value.to_string());
            }
            // `/nix` must be writable: the session root carries `/nix/store` as
            // a read-only directory, so a plain `--dir /nix` leaves the parent
            // read-only and bwrap cannot create `/nix/var/nix` (EROFS). A tmpfs
            // gives the overlay mount point and the state dir a writable parent.
            argv.push("--tmpfs".to_string());
            argv.push("/nix".to_string());
            // Writable per-session store: overlay the shared store (lower) with
            // a session-private upper so `nix` builds/substitutes copy-up.
            argv.push("--overlay-src".to_string());
            argv.push(m.lower.clone());
            argv.push("--overlay".to_string());
            argv.push(m.upper.clone());
            argv.push(m.work.clone());
            argv.push("/nix/store".to_string());
            // Writable store state (DB seeded from the shared store).
            argv.push("--dir".to_string());
            argv.push("/nix/var/nix".to_string());
            argv.push("--bind".to_string());
            argv.push(m.state.clone());
            argv.push("/nix/var/nix".to_string());
        }
        None => {
            for value in ["/dev", "/proc", "/nix", "/nix/store"] {
                argv.push("--dir".to_string());
                argv.push(value.to_string());
            }
            argv.extend(nix_store_bind(&opts.root_store_path));
        }
    }
    argv.push("--bind".to_string());
    argv.push(opts.home_dir.clone());
    argv.push(GUEST_HOME.to_string());
    argv.push("--dir".to_string());
    argv.push(GUEST_WORKDIR.to_string());
    argv.push("--bind".to_string());
    argv.push(opts.workdir_host_path.clone());
    argv.push(GUEST_WORKDIR.to_string());
    for value in ["/dev", "/proc"] {
        argv.push(if value == "/dev" { "--dev" } else { "--proc" }.to_string());
        argv.push(value.to_string());
    }
    argv.push("--chdir".to_string());
    argv.push(GUEST_WORKDIR.to_string());
    let mut setenv = |key: &str, value: &str| {
        argv.push("--setenv".to_string());
        argv.push(key.to_string());
        argv.push(value.to_string());
    };
    setenv("HOME", GUEST_HOME);
    let mut path = "/bin:/usr/bin".to_string();
    if let Some(bin) = opts.nix_store.as_ref().and_then(|m| m.nix_bin.as_deref()) {
        path.push(':');
        path.push_str(bin);
    }
    setenv("PATH", &path);
    setenv("TMPDIR", "/tmp");
    setenv("XDG_CACHE_HOME", &format!("{GUEST_HOME}/.cache"));
    setenv("XDG_STATE_HOME", &format!("{GUEST_HOME}/.local/state"));
    setenv("XDG_DATA_HOME", &format!("{GUEST_HOME}/.local/share"));
    for (key, value) in session_tls_env() {
        setenv(key, value);
    }
    if clear_env {
        let term = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".to_string());
        setenv("TERM", &term);
    }
    for (key, value) in &opts.env {
        setenv(key, value);
    }
    argv.extend(opts.extra_args.iter().cloned());
    argv.extend(overlay);
    argv.extend(command);
    argv
}

fn which(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> BwrapOpts {
        BwrapOpts {
            root_store_path: "/nix/store/abc-root".into(),
            home_dir: "/data/sessions/s1/home".into(),
            workdir_host_path: "/host/project".into(),
            command: vec!["/bin/bash".into(), "-i".into()],
            ..Default::default()
        }
    }

    /// Mirrors the TS `BINDS` fixture (without the leading binary/clearenv).
    fn binds() -> Vec<String> {
        let mut expected = vec![
            "--ro-bind".to_string(),
            "/nix/store/abc-root".to_string(),
            "/".to_string(),
        ];
        expected.extend(host_resolver_binds());
        for value in ["/home", "/home/agent"] {
            expected.push("--dir".into());
            expected.push(value.into());
        }
        expected.push("--tmpfs".into());
        expected.push("/tmp".into());
        for value in ["/dev", "/proc", "/nix", "/nix/store"] {
            expected.push("--dir".into());
            expected.push(value.into());
        }
        expected.extend(nix_store_bind("/nix/store/abc-root"));
        expected.extend(
            [
                "--bind",
                "/data/sessions/s1/home",
                "/home/agent",
                "--dir",
                "/home/agent/workdir",
                "--bind",
                "/host/project",
                "/home/agent/workdir",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--chdir",
                "/home/agent/workdir",
                "--setenv",
                "HOME",
                "/home/agent",
                "--setenv",
                "PATH",
                "/bin:/usr/bin",
                "--setenv",
                "TMPDIR",
                "/tmp",
                "--setenv",
                "XDG_CACHE_HOME",
                "/home/agent/.cache",
                "--setenv",
                "XDG_STATE_HOME",
                "/home/agent/.local/state",
                "--setenv",
                "XDG_DATA_HOME",
                "/home/agent/.local/share",
            ]
            .map(String::from),
        );
        for (key, value) in session_tls_env() {
            expected.extend(["--setenv".to_string(), key.to_string(), value.to_string()]);
        }
        expected
    }

    fn overlay() -> Vec<String> {
        host_command_overlay(&["/bin/bash".to_string()], None)
    }

    #[test]
    fn builds_argv_with_session_root_binds_and_command() {
        let opts = BwrapOpts {
            clear_env: Some(false),
            ..session()
        };
        let ov = overlay();
        let mut expected = vec!["/custom/bin/bwrap".to_string()];
        expected.extend(binds());
        expected.extend(ov.clone());
        expected.push(ov[1].clone());
        expected.push("-i".into());
        assert_eq!(build_argv("/custom/bin/bwrap", false, &opts), expected);
    }

    #[test]
    fn clears_env_by_default_and_sets_term() {
        std::env::set_var("TERM", "xterm-kitty");
        let opts = session();
        let ov = overlay();
        let mut expected = vec!["/custom/bin/bwrap".to_string(), "--clearenv".into()];
        expected.extend(binds());
        expected.extend(["--setenv".to_string(), "TERM".into(), "xterm-kitty".into()]);
        expected.extend(ov.clone());
        expected.push(ov[1].clone());
        expected.push("-i".into());
        assert_eq!(build_argv("/custom/bin/bwrap", false, &opts), expected);
        std::env::remove_var("TERM");
    }

    #[test]
    fn resolves_dot_slash_paths_against_home() {
        let opts = BwrapOpts {
            command: vec!["bash".into(), "./harness/opencode/acp.sh".into()],
            ..session()
        };
        let argv = build_argv("/custom/bin/bwrap", false, &opts);
        assert_eq!(
            &argv[argv.len() - 2..],
            [
                "bash".to_string(),
                "/home/agent/harness/opencode/acp.sh".to_string()
            ]
        );
        assert!(!argv.iter().any(|arg| arg == "./harness/opencode/acp.sh"));
    }

    #[test]
    fn binds_the_store_that_contains_the_root() {
        let opts = BwrapOpts {
            root_store_path: "/data/store/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-root".into(),
            ..session()
        };
        let argv = build_argv("/custom/bin/bwrap", false, &opts);
        let i = argv
            .iter()
            .position(|a| a == "/data/store/nix/store")
            .unwrap();
        assert!(i > 0);
        assert_eq!(
            &argv[i - 1..i + 2],
            ["--ro-bind", "/data/store/nix/store", "/nix/store"]
        );
    }

    #[test]
    fn writable_store_overlay_needs_a_writable_nix_parent() {
        let opts = BwrapOpts {
            nix_store: Some(NixStoreMount {
                lower: "/data/store/nix/store".into(),
                upper: "/data/sessions/s1/nix/upper".into(),
                work: "/data/sessions/s1/nix/work".into(),
                state: "/data/sessions/s1/nix/state".into(),
                nix_bin: None,
            }),
            ..session()
        };
        let argv = build_argv("/custom/bin/bwrap", false, &opts);
        let args: Vec<&str> = argv.iter().map(String::as_str).collect();
        // `/nix` is a tmpfs, not a plain `--dir`: the session root carries
        // `/nix/store` read-only, so `--dir /nix` would make `/nix/var/nix`
        // uncreatable (EROFS on bwrap 0.11+).
        assert!(args.windows(2).any(|w| w == ["--tmpfs", "/nix"]));
        assert!(!args.windows(2).any(|w| w == ["--dir", "/nix"]));
        assert!(args.windows(7).any(|w| {
            w == [
                "--tmpfs",
                "/nix",
                "--overlay-src",
                "/data/store/nix/store",
                "--overlay",
                "/data/sessions/s1/nix/upper",
                "/data/sessions/s1/nix/work",
            ]
        }));
        assert!(args.windows(5).any(|w| {
            w == [
                "--dir",
                "/nix/var/nix",
                "--bind",
                "/data/sessions/s1/nix/state",
                "/nix/var/nix",
            ]
        }));
    }

    #[test]
    fn keeps_host_env_when_asked() {
        let opts = session();
        let argv = build_argv("/custom/bin/bwrap", true, &opts);
        assert!(!argv.iter().any(|a| a == "--clearenv"));
        let mut expected = vec!["/custom/bin/bwrap".to_string()];
        expected.extend(binds());
        expected.extend(overlay());
        let ov = overlay();
        expected.push(ov[1].clone());
        expected.push("-i".into());
        assert_eq!(argv, expected);
    }

    #[test]
    fn apparmor_hint_only_for_uid_map_denials() {
        assert!(
            format_bwrap_spawn_hint("bwrap: setting up uid map: Permission denied")
                .contains("apparmor_restrict_unprivileged_userns")
        );
        assert_eq!(
            format_bwrap_spawn_hint("flue: missing FLUE_DATABASE_URL"),
            ""
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_overlay_when_root_has_a_working_command() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let store_bin = root
            .path()
            .join("nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bash-interactive/bin");
        std::fs::create_dir_all(&store_bin).unwrap();
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        std::fs::write(store_bin.join("bash"), "").unwrap();
        symlink(
            "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bash-interactive/bin/bash",
            root.path().join("bin/bash"),
        )
        .unwrap();
        let root_str = root.path().to_string_lossy().into_owned();
        assert!(host_command_overlay(&["/bin/bash".to_string()], Some(&root_str)).is_empty());
    }
}
