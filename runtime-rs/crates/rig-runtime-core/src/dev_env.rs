//! The workspace's own development environment, applied to every process a
//! session starts.
//!
//! A workdir that carries `devenv.nix`, a `flake.nix`, `shell.nix` or
//! `default.nix` (in that order; an `.envrc` that says `use devenv|flake|nix`
//! picks the same) is evaluated once per fingerprint of those files, when the
//! session starts. The evaluation runs `devenv print-dev-env --json` or
//! `nix print-dev-env --json` inside an eval sandbox: the host's `/nix` and
//! the workdir are visible, `$RIG_DATA_DIR` (every other session's home and
//! secrets) and the runtime's `$HOME` are empty tmpfs, the environment is
//! cleared, and the network stays (substituters, flake inputs). The store
//! paths the variables name are then copied into `$RIG_DATA_DIR/store`, which
//! every session root mounts as `/nix/store`.
//!
//! A root runtime evaluates differently ([`session_sandbox_argv`]): an
//! impure expression reads what the evaluator can read, so the evaluator is
//! the session's user, through the sandbox helper, in a user namespace with
//! every capability dropped. It sees the store read-only, the workdir
//! read-only, the host's TLS and resolver files, and the socket of the nix
//! daemon ([`crate::nix_daemon`]) that does every store write, sandboxed.
//! Nothing else of the host is there: no `/`, no `/var/run/secrets`, no
//! `/root`. Without the daemon a root runtime evaluates nothing.
//!
//! The result lives beside the session, never in its home (the agent can write
//! there): `sessions/<id>/dev-env.json` and `sessions/<id>/dev-env-hook.sh`.
//! [`crate::bwrap::bwrap_enter_args`] reads them for every process, so the
//! harness, services, MCP servers, hooks, `rig shell`, exec and triggers all
//! see one environment. The workspace wins over the agent's root (`PATH`
//! comes first); runtime-owned variables (`HOME`, `TMPDIR`, `XDG_*`, `TERM`,
//! TLS, layer secrets, `CI_*`) are set after it, and the agent's own command
//! is resolved to its absolute path in the root, so a devshell that ships its
//! own `opencode` never replaces the harness.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use rig_core::core::error::RigError;

/// Which tool describes the workspace's environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Devenv,
    Flake,
    ShellNix,
    DefaultNix,
}

/// Files whose contents decide the environment. A change to any of them is a
/// new fingerprint and a new evaluation.
const INPUTS: [&str; 8] = [
    "devenv.nix",
    "devenv.yaml",
    "devenv.lock",
    "flake.nix",
    "flake.lock",
    "shell.nix",
    "default.nix",
    ".envrc",
];

/// Variables a dev shell exports that describe the shell's own derivation or
/// the builder's machinery, not the environment a tool expects.
const SKIPPED: [&str; 28] = [
    "HOME",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "TMP",
    "TMPDIR",
    "TEMP",
    "TEMPDIR",
    "TERM",
    "SHELL",
    "USER",
    "LOGNAME",
    "HOSTNAME",
    "NIX_BUILD_TOP",
    "NIX_BUILD_CORES",
    "NIX_LOG_FD",
    "NIX_STORE",
    "out",
    "outputs",
    "builder",
    "name",
    "system",
    "stdenv",
    "shell",
    "shellHook",
    // A workspace must not reach into the loader of every process, the
    // secret-guard wrap included.
    "LD_PRELOAD",
    "LD_AUDIT",
    "BASH_ENV",
];

/// What a session applies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevEnv {
    pub kind: Option<Kind>,
    pub fingerprint: String,
    pub vars: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_hook: Option<String>,
}

/// The tool that describes `workdir`'s environment, if any.
pub fn detect(workdir: &Path) -> Option<Kind> {
    let has = |name: &str| workdir.join(name).is_file();
    if has("devenv.nix") {
        return Some(Kind::Devenv);
    }
    if has("flake.nix") {
        return Some(Kind::Flake);
    }
    if has("shell.nix") {
        return Some(Kind::ShellNix);
    }
    if has("default.nix") {
        return Some(Kind::DefaultNix);
    }
    // An `.envrc` alone names a tool whose files the checks above missed:
    // nothing to evaluate without them.
    None
}

/// The fingerprint of `workdir`'s environment inputs.
pub fn fingerprint(workdir: &Path, kind: Kind) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{kind:?}\0"));
    for name in INPUTS {
        if let Ok(bytes) = std::fs::read(workdir.join(name)) {
            hasher.update(name.as_bytes());
            hasher.update([0]);
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
    }
    hex::encode(hasher.finalize())
}

/// `print-dev-env --json` output → what a session applies.
pub fn from_print_dev_env(json: &[u8], kind: Kind, fingerprint: &str) -> Result<DevEnv, RigError> {
    let value: serde_json::Value = serde_json::from_slice(json)
        .map_err(|e| RigError::new(format!("print-dev-env answered no JSON: {e}")))?;
    let variables = value
        .get("variables")
        .and_then(|v| v.as_object())
        .ok_or_else(|| RigError::new("print-dev-env answered no variables"))?;
    let mut vars = BTreeMap::new();
    let mut shell_hook = None;
    for (name, entry) in variables {
        let kind_of = entry.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let Some(text) = entry.get("value").and_then(|v| v.as_str()) else {
            continue;
        };
        if name == "shellHook" {
            if !text.trim().is_empty() {
                shell_hook = Some(text.to_string());
            }
            continue;
        }
        if kind_of != "exported" || SKIPPED.contains(&name.as_str()) || !valid_name(name) {
            continue;
        }
        vars.insert(name.clone(), text.to_string());
    }
    Ok(DevEnv {
        kind: Some(kind),
        fingerprint: fingerprint.to_string(),
        vars,
        shell_hook,
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `sessions/<id>/dev-env.json`, beside (never inside) the home.
pub fn env_file(home_dir: &Path) -> Option<PathBuf> {
    Some(home_dir.parent()?.join("dev-env.json"))
}

/// `sessions/<id>/dev-env-hook.sh`.
pub fn hook_file(home_dir: &Path) -> Option<PathBuf> {
    Some(home_dir.parent()?.join("dev-env-hook.sh"))
}

/// The environment recorded for the session whose home is `home_dir`.
pub fn load(home_dir: &str) -> Option<DevEnv> {
    let path = env_file(Path::new(home_dir))?;
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Every `/nix/store/<hash>-<name>` a value mentions.
pub fn store_paths(env: &DevEnv) -> Vec<String> {
    let mut found = std::collections::BTreeSet::new();
    let texts = env.vars.values().chain(env.shell_hook.iter());
    for text in texts {
        let mut rest = text.as_str();
        while let Some(at) = rest.find("/nix/store/") {
            let tail = &rest[at + "/nix/store/".len()..];
            let end = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || "+-._?=".contains(c)))
                .unwrap_or(tail.len());
            let base = &tail[..end];
            if base.len() > 33 && base.as_bytes()[32] == b'-' {
                found.insert(format!("/nix/store/{base}"));
            }
            rest = &tail[end..];
        }
    }
    found.into_iter().collect()
}

/// Where cached evaluations live: `$RIG_DATA_DIR/dev-env/<fingerprint>.json`.
fn cache_file(data_dir: &Path, fingerprint: &str) -> PathBuf {
    data_dir.join("dev-env").join(format!("{fingerprint}.json"))
}

/// Evaluate (or reuse) `workdir`'s environment and record it for the session
/// whose home is `home_dir`. `Ok(None)` when the workdir describes none; any
/// record from an earlier workdir state is removed then.
pub fn prepare(
    data_dir: &Path,
    workdir: &Path,
    home_dir: &Path,
) -> Result<Option<DevEnv>, RigError> {
    let (Some(env_path), Some(hook_path)) = (env_file(home_dir), hook_file(home_dir)) else {
        return Ok(None);
    };
    let Some(kind) = detect(workdir) else {
        let _ = std::fs::remove_file(&env_path);
        let _ = std::fs::remove_file(&hook_path);
        return Ok(None);
    };
    let fingerprint = fingerprint(workdir, kind);
    let cached = cache_file(data_dir, &fingerprint);
    let env = match std::fs::read(&cached)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<DevEnv>(&bytes).ok())
    {
        Some(env) => env,
        None => {
            let json = evaluate(data_dir, workdir, home_dir, kind)?;
            let env = from_print_dev_env(&json, kind, &fingerprint)?;
            install_closure(data_dir, &store_paths(&env))?;
            if let Some(dir) = cached.parent() {
                std::fs::create_dir_all(dir)
                    .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
            }
            write(&cached, &serde_json::to_vec_pretty(&env).expect("json"))?;
            env
        }
    };
    write(&env_path, &serde_json::to_vec_pretty(&env).expect("json"))?;
    match &env.shell_hook {
        Some(hook) => write(&hook_path, hook.as_bytes())?,
        None => {
            let _ = std::fs::remove_file(&hook_path);
        }
    }
    Ok(Some(env))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), RigError> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

/// The argv of the evaluation itself, before the sandbox.
pub fn eval_argv(
    nix: &Path,
    devenv: Option<&Path>,
    workdir: &Path,
    kind: Kind,
) -> Result<Vec<String>, RigError> {
    let dir = workdir.to_string_lossy().into_owned();
    Ok(match kind {
        Kind::Devenv => {
            let devenv = devenv.ok_or_else(|| {
                RigError::new(
                    "the workdir is a devenv project and devenv is not on the runtime's PATH",
                )
            })?;
            vec![
                devenv.to_string_lossy().into_owned(),
                "print-dev-env".into(),
                "--json".into(),
            ]
        }
        Kind::Flake => {
            let mut argv = rig_nix::command::prefix(nix);
            // The directory as nix reads it: a git checkout contributes its
            // tracked files only, so a `node_modules` is never copied.
            argv.extend(["print-dev-env".into(), "--json".into(), dir]);
            argv
        }
        Kind::ShellNix | Kind::DefaultNix => {
            let file = if kind == Kind::ShellNix {
                "shell.nix"
            } else {
                "default.nix"
            };
            let mut argv = rig_nix::command::prefix(nix);
            argv.extend([
                "print-dev-env".into(),
                "--json".into(),
                "--file".into(),
                workdir.join(file).to_string_lossy().into_owned(),
            ]);
            argv
        }
    })
}

/// `bwrap` around an evaluation: the host's `/nix` and the workdir, and
/// nothing of the runtime's sessions, secrets or home.
pub fn sandbox_argv(bwrap: &str, data_dir: &Path, workdir: &Path, inner: &[String]) -> Vec<String> {
    let data = data_dir.to_string_lossy().into_owned();
    let work = workdir.to_string_lossy().into_owned();
    let mut argv: Vec<String> = vec![
        bwrap.into(),
        "--die-with-parent".into(),
        "--unshare-pid".into(),
        "--unshare-ipc".into(),
        "--unshare-uts".into(),
        "--clearenv".into(),
        "--ro-bind".into(),
        "/".into(),
        "/".into(),
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--tmpfs".into(),
        "/home".into(),
        "--tmpfs".into(),
        "/root".into(),
    ];
    if let Ok(home) = rig_core::core::env::var("HOME") {
        if !home.is_empty() && home != "/" {
            argv.extend(["--tmpfs".into(), home]);
        }
    }
    // Every session's home, workdir and secrets live under the data dir.
    argv.extend(["--tmpfs".into(), data]);
    // Builds and substitutions write the host store (single-user) or reach
    // the daemon through its socket.
    argv.extend(["--bind-try".into(), "/nix".into(), "/nix".into()]);
    // The workdir is the only session data in view, read-only.
    argv.extend([
        "--ro-bind".into(),
        work.clone(),
        work.clone(),
        "--chdir".into(),
        work,
    ]);
    let path = rig_core::core::env::var("PATH").unwrap_or_default();
    for (key, value) in [
        ("HOME", "/tmp"),
        ("PATH", path.as_str()),
        ("TMPDIR", "/tmp"),
        ("XDG_CACHE_HOME", "/tmp/.cache"),
    ] {
        argv.extend(["--setenv".into(), key.into(), value.into()]);
    }
    for key in [
        "NIX_REMOTE",
        "NIX_CONFIG",
        "NIX_SSL_CERT_FILE",
        "SSL_CERT_FILE",
    ] {
        if let Ok(value) = rig_core::core::env::var(key) {
            argv.extend(["--setenv".into(), key.into(), value]);
        }
    }
    argv.extend(inner.iter().cloned());
    argv
}

/// `bwrap` around a root runtime's evaluation, before the helper drops to
/// the session's user: the store, the daemon's socket, the workdir and a few
/// host files, all read-only. `path` is the evaluator's `PATH`.
pub fn session_sandbox_argv(
    bwrap: &str,
    workdir: &Path,
    socket: &Path,
    path: &str,
    inner: &[String],
) -> Vec<String> {
    let work = workdir.to_string_lossy().into_owned();
    let mut argv: Vec<String> = vec![
        bwrap.into(),
        "--unshare-user".into(),
        "--unshare-pid".into(),
        "--unshare-ipc".into(),
        "--unshare-uts".into(),
        "--unshare-cgroup-try".into(),
        "--die-with-parent".into(),
        "--new-session".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--clearenv".into(),
        "--ro-bind".into(),
        "/nix/store".into(),
        "/nix/store".into(),
        "--ro-bind".into(),
        socket.to_string_lossy().into_owned(),
        crate::nix_daemon::DEFAULT_SOCKET.into(),
    ];
    for file in [
        "/etc/nix",
        "/etc/ssl",
        "/etc/static",
        "/etc/pki",
        "/etc/resolv.conf",
        "/etc/hosts",
        "/etc/nsswitch.conf",
        "/etc/services",
        "/etc/protocols",
    ] {
        argv.extend(["--ro-bind-try".into(), file.into(), file.into()]);
    }
    argv.extend([
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--ro-bind".into(),
        work.clone(),
        work.clone(),
        "--chdir".into(),
        work,
    ]);
    for (key, value) in [
        ("HOME", "/tmp"),
        ("PATH", path),
        ("TMPDIR", "/tmp"),
        ("XDG_CACHE_HOME", "/tmp/.cache"),
        ("NIX_REMOTE", "daemon"),
    ] {
        argv.extend(["--setenv".into(), key.into(), value.into()]);
    }
    for key in ["NIX_CONFIG", "NIX_SSL_CERT_FILE", "SSL_CERT_FILE"] {
        if let Ok(value) = rig_core::core::env::var(key) {
            argv.extend(["--setenv".into(), key.into(), value]);
        }
    }
    argv.extend(inner.iter().cloned());
    argv
}

/// The runtime's `PATH` as the store has it: each directory resolved, and
/// only those in the store kept (a profile's `bin` is a store path).
fn store_path_dirs(path: &str) -> String {
    let mut dirs: Vec<String> = Vec::new();
    for dir in std::env::split_paths(path) {
        if let Ok(real) = std::fs::canonicalize(&dir) {
            let real = real.to_string_lossy().into_owned();
            if real.starts_with("/nix/store/") && !dirs.contains(&real) {
                dirs.push(real);
            }
        }
    }
    dirs.join(":")
}

fn evaluate(
    data_dir: &Path,
    workdir: &Path,
    home_dir: &Path,
    kind: Kind,
) -> Result<Vec<u8>, RigError> {
    let nix = rig_nix::bin::resolve_nix().map_err(|e| RigError::new(e.message))?;
    let devenv = rig_nix::bin::which_on_path("devenv");
    let bwrap = crate::bwrap::resolve_bwrap()?;
    let argv = if crate::session_ns::runtime_is_root() {
        let socket = crate::nix_daemon::ensure()?;
        let identity = crate::session_ns::identity_at(
            &home_dir.to_string_lossy(),
            &workdir.to_string_lossy(),
        )?
        .ok_or_else(|| RigError::new("a root runtime has no session user to evaluate as"))?;
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let nix = real(&nix);
        let devenv = devenv.as_deref().map(real);
        let inner = eval_argv(&nix, devenv.as_deref(), workdir, kind)?;
        let path = store_path_dirs(&rig_core::core::env::var("PATH").unwrap_or_default());
        let argv = session_sandbox_argv(&bwrap, workdir, &socket, &path, &inner);
        crate::session_ns::wrap(argv, Some(identity), None)?
    } else {
        let inner = eval_argv(&nix, devenv.as_deref(), workdir, kind)?;
        sandbox_argv(&bwrap, data_dir, workdir, &inner)
    };
    // `--clearenv` cleans only the evaluation; bwrap, PID 1 of its namespace,
    // would still hold the runtime's environment.
    let output = std::process::Command::new(&argv[0])
        .env_clear()
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| RigError::new(format!("cannot start the eval sandbox ({bwrap}): {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(6).collect();
        return Err(RigError::new(format!(
            "evaluating the workspace environment failed: {}",
            tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
        )));
    }
    Ok(output.stdout)
}

/// Copy `paths` (and their closure) from the host store into the session
/// store, skipping what it already holds.
fn install_closure(data_dir: &Path, paths: &[String]) -> Result<(), RigError> {
    let dest = data_dir.join("store");
    let missing: Vec<&String> = paths
        .iter()
        .filter(|p| !rig_core::registry::local_images::realized_store_path(&dest, p).exists())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let nix = rig_nix::bin::resolve_nix().map_err(|e| RigError::new(e.message))?;
    let mut argv = rig_nix::command::prefix(&nix);
    argv.extend([
        "copy".into(),
        "--no-check-sigs".into(),
        "--to".into(),
        format!("local?root={}", dest.display()),
    ]);
    argv.extend(missing.into_iter().cloned());
    let output = rig_nix::command::run(&argv, &rig_nix::command::cache_dir(), None)
        .map_err(|e| RigError::new(e.message))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "cannot copy the workspace environment into the session store: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devenv_comes_before_a_flake_before_shell_nix() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(detect(dir.path()), None);
        std::fs::write(dir.path().join("default.nix"), "{}").unwrap();
        assert_eq!(detect(dir.path()), Some(Kind::DefaultNix));
        std::fs::write(dir.path().join("shell.nix"), "{}").unwrap();
        assert_eq!(detect(dir.path()), Some(Kind::ShellNix));
        std::fs::write(dir.path().join("flake.nix"), "{}").unwrap();
        assert_eq!(detect(dir.path()), Some(Kind::Flake));
        std::fs::write(dir.path().join("devenv.nix"), "{}").unwrap();
        assert_eq!(detect(dir.path()), Some(Kind::Devenv));
    }

    #[test]
    fn a_changed_lock_is_a_new_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("flake.nix"), "{}").unwrap();
        let before = fingerprint(dir.path(), Kind::Flake);
        assert_eq!(before, fingerprint(dir.path(), Kind::Flake));
        std::fs::write(dir.path().join("flake.lock"), "{\"v\":1}").unwrap();
        assert_ne!(before, fingerprint(dir.path(), Kind::Flake));
        // Other files are not inputs.
        let locked = fingerprint(dir.path(), Kind::Flake);
        std::fs::write(dir.path().join("main.rs"), "fn main() {}").unwrap();
        assert_eq!(locked, fingerprint(dir.path(), Kind::Flake));
    }

    #[test]
    fn only_exported_environment_variables_are_kept() {
        let json = br#"{"variables":{
            "PATH":{"type":"exported","value":"/nix/store/0123456789abcdfghijklmnpqrsvwxyz-hello-2.12/bin:/nix/store/zyxwvsrqpnmlkjihgfdcba9876543210-cargo/bin"},
            "RUST_SRC":{"type":"exported","value":"x"},
            "LD_PRELOAD":{"type":"exported","value":"/evil.so"},
            "out":{"type":"exported","value":"/nix/store/0123456789abcdfghijklmnpqrsvwxyz-shell"},
            "HOME":{"type":"exported","value":"/homeless-shelter"},
            "phases":{"type":"var","value":"buildPhase"},
            "arr":{"type":"array","value":["a"]},
            "shellHook":{"type":"exported","value":"export HOOKED=1"}
        }}"#;
        let env = from_print_dev_env(json, Kind::Flake, "f").unwrap();
        assert_eq!(
            env.vars.keys().collect::<Vec<_>>(),
            vec!["PATH", "RUST_SRC"]
        );
        assert_eq!(env.shell_hook.as_deref(), Some("export HOOKED=1"));
        assert_eq!(
            store_paths(&env),
            vec![
                "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-hello-2.12",
                "/nix/store/zyxwvsrqpnmlkjihgfdcba9876543210-cargo"
            ]
        );
    }

    #[test]
    fn the_eval_sandbox_hides_every_session_and_the_runtime_home() {
        let argv = sandbox_argv(
            "bwrap",
            Path::new("/data"),
            Path::new("/data/workdirs/w1"),
            &["nix".into(), "print-dev-env".into()],
        );
        let joined = argv.join(" ");
        assert!(joined.contains("--clearenv"));
        assert!(joined.contains("--tmpfs /data "), "{joined}");
        assert!(
            joined.contains("--ro-bind /data/workdirs/w1 /data/workdirs/w1"),
            "{joined}"
        );
        // The data dir is hidden before the workdir is put back.
        let hidden = joined.find("--tmpfs /data ").unwrap();
        let shown = joined.find("--ro-bind /data/workdirs/w1").unwrap();
        assert!(hidden < shown);
        assert!(joined.ends_with("nix print-dev-env"));
    }

    #[test]
    fn a_root_runtime_evaluates_without_the_host_in_view() {
        let argv = session_sandbox_argv(
            "bwrap",
            Path::new("/data/workdirs/w1"),
            Path::new("/nix/var/nix/daemon-socket/socket"),
            "/nix/store/abc-nix/bin",
            &["nix".into(), "print-dev-env".into()],
        );
        let joined = argv.join(" ");
        for flag in [
            "--unshare-user",
            "--cap-drop ALL",
            "--clearenv",
            "--setenv NIX_REMOTE daemon",
        ] {
            assert!(joined.contains(flag), "{flag}: {joined}");
        }
        assert!(!joined.contains("--ro-bind / /"), "{joined}");
        assert!(!joined.contains("--bind /nix ") && !joined.contains("--bind-try /nix "));
        assert!(joined.contains("--ro-bind /nix/store /nix/store"));
        assert!(joined.contains(
            "--ro-bind /nix/var/nix/daemon-socket/socket /nix/var/nix/daemon-socket/socket"
        ));
        assert!(joined.contains("--ro-bind /data/workdirs/w1 /data/workdirs/w1"));
        assert!(!joined.contains("/var/run") && !joined.contains("/root"));
        assert!(joined.ends_with("nix print-dev-env"));
    }

    #[test]
    fn the_record_sits_beside_the_home_not_in_it() {
        let home = Path::new("/data/sessions/s1/home");
        assert_eq!(
            env_file(home).unwrap(),
            Path::new("/data/sessions/s1/dev-env.json")
        );
    }
}
