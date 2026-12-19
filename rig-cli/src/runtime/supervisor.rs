use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::paths::Paths;
use crate::core::root::cwd;
use crate::core::version::RUNTIME_VERSION;
use crate::runtime::binary::{self, ResolveConfig};
use crate::runtime::certs;
use crate::runtime::client::{Health, RuntimeClient};
use crate::runtime::connect::{self, RuntimeConnectFile};
use crate::runtime::endpoint::{self, RuntimeEndpoint};
use rig_nix::bin::which_on_path;

#[derive(Debug, Clone)]
pub struct EnsureResult {
    pub started: bool,
    pub url: String,
    pub connect_path: PathBuf,
}

pub fn runtime_version_matches(health: &Option<Health>, want: &str) -> bool {
    matches!(health, Some(h) if h.ok && h.service.as_deref() == Some("rig-runtime") && h.version.as_deref() == Some(want))
}

fn program_basename(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
}

/// Parse a pid file of the form `<pid> <program>` (program optional for legacy files).
fn parse_pid_file(text: &str) -> Option<(i32, Option<String>)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match text.split_once(char::is_whitespace) {
        Some((pid, program)) => {
            let program = program.trim();
            let program = if program.is_empty() {
                None
            } else {
                Some(program.to_string())
            };
            pid.parse::<i32>().ok().map(|pid| (pid, program))
        }
        None => text.parse::<i32>().ok().map(|pid| (pid, None)),
    }
}

/// Whether the recorded program basename appears anywhere in the process argv.
fn cmdline_contains_program(cmdline: &str, program: &str) -> bool {
    let base = program_basename(program);
    cmdline
        .split('\0')
        .any(|arg| !arg.is_empty() && program_basename(arg) == base)
}

/// Decide whether it is safe to signal `pid`. On Linux, refuse when `/proc` is
/// readable and does not mention the recorded program. Fall back to killing when
/// identity cannot be determined (gone, empty, non-Linux, or legacy pid file).
fn pid_identity_matches(pid: i32, program: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        let path = format!("/proc/{pid}/cmdline");
        match std::fs::read(&path) {
            Ok(bytes) if !bytes.is_empty() => {
                let cmdline = String::from_utf8_lossy(&bytes);
                cmdline_contains_program(&cmdline, program)
            }
            _ => true,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pid, program);
        true
    }
}

struct Prepared {
    endpoint: RuntimeEndpoint,
    connect: RuntimeConnectFile,
    connect_path: PathBuf,
    env: Vec<(String, String)>,
}

fn prepare(paths: &Paths, port: Option<u16>, token: Option<String>) -> Result<Prepared, RigError> {
    let port = port
        .or_else(|| {
            crate::core::env::env_first(&["RIG_RUNTIME_PORT", "KIT_RUNTIME_PORT"])
                .and_then(|p| p.parse().ok())
        })
        .unwrap_or(7443);
    let token = admin_secret(
        token,
        crate::core::env::env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]),
    )?;
    // A composed dev stack (pot, devenv) may run the runtime in plain HTTP and
    // point the CLI at it with RIG_RUNTIME_URL. Keep the auto-start path
    // consistent with that: plain means no certs and an http URL.
    let plain = matches!(
        crate::core::env::env_first(&["RIG_RUNTIME_PLAIN", "KIT_RUNTIME_PLAIN"]).as_deref(),
        Some("1") | Some("true")
    );

    let mut env = vec![
        ("RIG_RUNTIME_TOKEN".into(), token.clone()),
        ("RIG_RUNTIME_PORT".into(), port.to_string()),
        ("KIT_RUNTIME_TOKEN".into(), token.clone()),
        ("KIT_RUNTIME_PORT".into(), port.to_string()),
    ];

    if !plain {
        let cert_from_env = crate::core::env::env_first(&["RIG_TLS_CERT", "KIT_TLS_CERT"]);
        let key_from_env = crate::core::env::env_first(&["RIG_TLS_KEY", "KIT_TLS_KEY"]);
        let (cert, key) = match (cert_from_env, key_from_env) {
            (Some(cert), Some(key)) => (cert, key),
            _ => {
                let generated = certs::generate_dev_certs(&paths.cert_dir(), false)?;
                (
                    generated.cert.to_string_lossy().into_owned(),
                    generated.key.to_string_lossy().into_owned(),
                )
            }
        };
        env.push(("RIG_TLS_CERT".into(), cert.clone()));
        env.push(("RIG_TLS_KEY".into(), key.clone()));
        env.push(("KIT_TLS_CERT".into(), cert));
        env.push(("KIT_TLS_KEY".into(), key));
    } else {
        env.push(("RIG_RUNTIME_PLAIN".into(), "1".into()));
        env.push(("KIT_RUNTIME_PLAIN".into(), "1".into()));
    }

    let scheme = if plain { "http" } else { "https" };
    let url = format!("{scheme}://127.0.0.1:{port}");
    let connect = RuntimeConnectFile {
        url: url.clone(),
        token: token.clone(),
        insecure_tls: if plain { None } else { Some(true) },
        port: Some(port),
    };
    let connect_path = paths.runtime_connect_path();
    connect::write(paths, &connect)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", connect_path.display())))?;

    Ok(Prepared {
        endpoint: RuntimeEndpoint {
            base_url: url,
            token,
            insecure_tls: !plain,
        },
        connect,
        connect_path,
        env,
    })
}

/// The administrative secret a runtime this CLI starts runs with: the
/// caller's, else `RIG_RUNTIME_TOKEN`, else `dev`. A JWT there is a client's
/// scoped token (T3's on a rig box), never a runtime's secret: starting a
/// runtime with it would hand it administrative rights and overwrite
/// `runtime.json`. That happens only when the runtime it belongs to is down.
fn admin_secret(given: Option<String>, env: Option<String>) -> Result<String, RigError> {
    match given.or(env) {
        Some(token) if token.starts_with("rigjwt1.") => Err(RigError::with_hint(
            "the runtime is not answering, and RIG_RUNTIME_TOKEN holds a scoped token \
             (rigjwt1.…), which cannot start one",
            "start the runtime it belongs to (on a rig box: `systemctl status rig-box-runtime` \
             or `systemctl --user status rig-runtime`)",
        )),
        Some(token) => Ok(token),
        None => Ok("dev".to_string()),
    }
}

fn probe(endpoint: &RuntimeEndpoint) -> Option<Health> {
    let client = RuntimeClient::new(endpoint.clone()).ok()?;
    block_on(client.healthz()).ok()
}

fn launcher(paths: &Paths) -> Result<binary::RuntimeLauncher, RigError> {
    let cwd = cwd();
    let cfg = ResolveConfig {
        env_bin: crate::core::env::env_first(&["RIG_RUNTIME_BIN"]).map(PathBuf::from),
        cwd: cwd.clone(),
        version: RUNTIME_VERSION.to_string(),
        cache_dir: paths.cache_dir().join("runtime"),
        bun_available: which_on_path("bun").is_some(),
    };
    match binary::resolve(&cfg) {
        Ok(launcher) => Ok(launcher),
        Err(err) => {
            let dev_checkout = cfg.bun_available && cwd.join("runtime/src/server.ts").exists();
            if cfg.env_bin.is_some() || dev_checkout {
                return Err(err);
            }
            let base = crate::core::env::env_first(&["RIG_RUNTIME_DOWNLOAD_URL"])
                .unwrap_or_else(|| binary::default_download_base(&cfg.version));
            let url = binary::download_url(&base, &cfg.version);
            let dest = cfg
                .cache_dir
                .join(&cfg.version)
                .join(binary::artifact_name());
            block_on(binary::download(&url, &dest))?;
            binary::resolve(&cfg)
        }
    }
}

fn wait_healthy(endpoint: &RuntimeEndpoint, timeout: Duration) -> Option<Health> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(health) = probe(endpoint) {
            return Some(health);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn(
    paths: &Paths,
    launcher: &binary::RuntimeLauncher,
    prepared: &Prepared,
    foreground: bool,
) -> Result<std::process::Child, RigError> {
    let log_path = paths.runtime_log_path();
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let mut cmd = Command::new(&launcher.program);
    cmd.args(&launcher.args)
        .envs(prepared.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .stdin(if foreground {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    if foreground {
        cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", log_path.display())))?;
        cmd.stdout(Stdio::from(
            log.try_clone().map_err(|e| RigError::new(e.to_string()))?,
        ))
        .stderr(Stdio::from(log));
    }
    cmd.spawn().map_err(|e| {
        RigError::new(format!(
            "cannot spawn runtime ({}): {e}",
            launcher.program.display()
        ))
    })
}

fn write_pid(paths: &Paths, pid: u32, program: &Path) {
    let path = paths.runtime_pid_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let _ = std::fs::write(path, format!("{pid} {}\n", program.display()));
}

pub fn background(
    paths: &Paths,
    port: Option<u16>,
    token: Option<String>,
) -> Result<EnsureResult, RigError> {
    background_with(paths, port, token, false)
}

/// As [`background`], but `force` recycles a runtime that still has sessions
/// running. That is what an explicit `rig runtime restart` asks for.
pub fn background_with(
    paths: &Paths,
    port: Option<u16>,
    token: Option<String>,
    force: bool,
) -> Result<EnsureResult, RigError> {
    // A composed dev stack can pre-start the runtime and point the CLI at it
    // with RIG_RUNTIME_URL. Probe that endpoint first: if it answers, it is the
    // runtime this call would ensure, so never replace it or download another.
    // Only an explicit override counts: a saved default runner that happens to
    // live on localhost is not the background runtime.
    let overridden = crate::core::env::env_first(&["RIG_RUNTIME_URL", "KIT_RUNTIME_URL"]).is_some();
    let resolved = endpoint::resolve(paths);
    if overridden && endpoint::is_local_url(&resolved.base_url) && probe(&resolved).is_some() {
        return Ok(EnsureResult {
            started: false,
            url: resolved.base_url,
            connect_path: paths.runtime_connect_path(),
        });
    }

    // A rig box (`rig box setup`, the NixOS module) runs the runtime as a
    // service on plain loopback HTTP and records it in the connect file. A
    // shell there may not export RIG_RUNTIME_URL; that runtime is still the
    // one to use, and preparing a TLS one would overwrite its record.
    if !overridden && port.is_none() && token.is_none() {
        if let Some(found) = recorded_plain_runtime(paths) {
            return Ok(found);
        }
    }

    let prepared = prepare(paths, port, token)?;
    let first = probe(&prepared.endpoint);
    if runtime_version_matches(&first, RUNTIME_VERSION) {
        return Ok(EnsureResult {
            started: false,
            url: prepared.connect.url,
            connect_path: prepared.connect_path,
        });
    }
    if let Some(health) = &first {
        let busy = if force {
            0
        } else {
            live_session_count(&prepared.endpoint)
        };
        match recycle_decision(&first, RUNTIME_VERSION, busy, force) {
            Recycle::Keep => {}
            Recycle::Busy => {
                // Recycling kills whatever is running in that runtime. A
                // version mismatch is not a reason to interrupt an agent
                // mid-task: keep the old runtime and let the operator decide.
                eprintln!(
                    "rig: background runtime version {} ≠ {} — {busy} session(s) still running; \
                     leaving it alone (rig runtime restart to force)",
                    health.version.as_deref().unwrap_or("(none)"),
                    RUNTIME_VERSION
                );
                return Ok(EnsureResult {
                    started: false,
                    url: prepared.connect.url,
                    connect_path: prepared.connect_path,
                });
            }
            Recycle::Restart => {
                eprintln!(
                    "rig: background runtime version {} ≠ {} — restarting it",
                    health.version.as_deref().unwrap_or("(none)"),
                    RUNTIME_VERSION
                );
                stop_and_wait(paths, &prepared.endpoint);
            }
        }
    }
    if runtime_version_matches(&probe(&prepared.endpoint), RUNTIME_VERSION) {
        return Ok(EnsureResult {
            started: false,
            url: prepared.connect.url,
            connect_path: prepared.connect_path,
        });
    }
    let launcher = launcher(paths)?;
    let mut child = spawn(paths, &launcher, &prepared, false)?;
    write_pid(paths, child.id(), &launcher.program);
    let health = wait_healthy(&prepared.endpoint, Duration::from_secs(20));
    if !runtime_version_matches(&health, RUNTIME_VERSION) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(paths.runtime_pid_path());
        return Err(RigError::new(format!(
            "background runtime did not become healthy (see {})",
            paths.runtime_log_path().display()
        )));
    }
    Ok(EnsureResult {
        started: true,
        url: prepared.connect.url,
        connect_path: prepared.connect_path,
    })
}

/// The runtime the connect file names, when it is a plain `http://` loopback
/// URL answering with this CLI's runtime version.
fn recorded_plain_runtime(paths: &Paths) -> Option<EnsureResult> {
    let recorded = connect::read(paths)?;
    if !recorded.url.starts_with("http://") || !endpoint::is_local_url(&recorded.url) {
        return None;
    }
    let endpoint = RuntimeEndpoint {
        base_url: recorded.url.clone(),
        token: recorded.token.clone(),
        insecure_tls: false,
    };
    runtime_version_matches(&probe(&endpoint), RUNTIME_VERSION).then(|| EnsureResult {
        started: false,
        url: recorded.url,
        connect_path: paths.runtime_connect_path(),
    })
}

/// Block (bounded) until the endpoint stops answering `/healthz`. Returns
/// whether it went away inside the budget.
fn wait_unhealthy(endpoint: &RuntimeEndpoint, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if probe(endpoint).is_none() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    probe(endpoint).is_none()
}

pub fn restart_background(paths: &Paths, port: Option<u16>) -> Result<EnsureResult, RigError> {
    let existing = endpoint::resolve(paths);
    stop_and_wait(paths, &existing);
    background_with(paths, port, None, true)
}

/// Stop the recorded runtime and wait for it to actually exit.
///
/// `SIGTERM` starts a drain that can take `RIG_SHUTDOWN_TURN_GRACE_MS` plus
/// `RIG_SHUTDOWN_GRACE_MS` (85s by default). Spawning a replacement after a
/// fixed 5s loses the bind to the old process and leaves an unmanaged runtime
/// behind, so wait out the drain, then SIGKILL whatever ignored it.
pub fn stop_and_wait(paths: &Paths, endpoint: &RuntimeEndpoint) {
    // `stop` removes the pid file, so remember the process it names first: the
    // SIGKILL fallback below has nothing else to go on.
    let recorded = pid_record(paths);
    let _ = stop(paths);
    let timeout = stop_timeout();
    if !wait_unhealthy(endpoint, timeout) {
        eprintln!(
            "rig: background runtime did not exit within {}s — killing it",
            timeout.as_secs()
        );
        if let Some((pid, program)) = recorded {
            signal(pid, program.as_deref(), "-9");
        }
        let _ = wait_unhealthy(endpoint, Duration::from_secs(5));
    }
}

/// The pid file's `(pid, program)` when it parses.
fn pid_record(paths: &Paths) -> Option<(i32, Option<String>)> {
    std::fs::read_to_string(paths.runtime_pid_path())
        .ok()
        .and_then(|text| parse_pid_file(&text))
        .filter(|(pid, _)| *pid > 0)
}

/// `kill <signal> <pid>`, refusing a pid whose `/proc` entry no longer names the
/// recorded program (a recycled pid must not be killed).
fn signal(pid: i32, program: Option<&str>, signal: &str) {
    let identity_ok = match program {
        Some(program) => pid_identity_matches(pid, program),
        None => true,
    };
    if identity_ok {
        let _ = Command::new("kill")
            .args([signal, &pid.to_string()])
            .status();
    }
}

fn stop_timeout() -> Duration {
    let ms = crate::core::env::env_first(&["RIG_STOP_TIMEOUT_MS"])
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(90_000);
    Duration::from_millis(ms)
}

/// What to do with a runtime that is already answering `/healthz`.
#[derive(Debug, PartialEq, Eq)]
enum Recycle {
    /// It is the runtime this CLI expects.
    Keep,
    /// A different version with nothing running: replace it.
    Restart,
    /// A different version, but sessions are running: keep it.
    Busy,
}

fn recycle_decision(health: &Option<Health>, want: &str, busy: usize, force: bool) -> Recycle {
    if runtime_version_matches(health, want) {
        return Recycle::Keep;
    }
    if busy > 0 && !force {
        return Recycle::Busy;
    }
    Recycle::Restart
}

/// Sessions this runtime reports as `running` or `creating`. A recycle would
/// kill them mid-turn.
fn live_session_count(endpoint: &RuntimeEndpoint) -> usize {
    let Ok(client) = RuntimeClient::new(endpoint.clone()) else {
        return 0;
    };
    match block_on(client.list()) {
        Ok(sessions) => sessions
            .iter()
            .filter(|session| matches!(session.status.as_str(), "running" | "creating"))
            .count(),
        Err(_) => 0,
    }
}

/// SIGTERM the recorded runtime and drop the pid file. The drain it starts can
/// outlive this call; [`stop_and_wait`] is what waits for it.
pub fn stop(paths: &Paths) -> Result<(), RigError> {
    if let Some((pid, program)) = pid_record(paths) {
        signal(pid, program.as_deref(), "-TERM");
    }
    let _ = std::fs::remove_file(paths.runtime_pid_path());
    Ok(())
}

pub fn foreground(paths: &Paths, port: Option<u16>) -> Result<i32, RigError> {
    let prepared = prepare(paths, port, None)?;
    let launcher = launcher(paths)?;
    let mut child = spawn(paths, &launcher, &prepared, true)?;
    write_pid(paths, child.id(), &launcher.program);
    let status = child.wait().map_err(|e| RigError::new(e.to_string()))?;
    let _ = stop(paths);
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::client::Health;

    #[test]
    fn recycles_on_version_mismatch_or_missing_service() {
        let want = "0.4.50";
        assert!(!runtime_version_matches(&None, want));
        assert!(!runtime_version_matches(
            &Some(Health {
                ok: false,
                service: None,
                version: Some(want.into())
            }),
            want
        ));
        assert!(runtime_version_matches(
            &Some(Health {
                ok: true,
                service: Some("rig-runtime".into()),
                version: Some(want.into())
            }),
            want
        ));
        assert!(!runtime_version_matches(
            &Some(Health {
                ok: true,
                service: Some("rig-runtime".into()),
                version: Some("0.4.49".into())
            }),
            want
        ));
    }

    #[test]
    fn a_scoped_token_never_starts_a_runtime() {
        assert_eq!(admin_secret(None, None).unwrap(), "dev");
        assert_eq!(admin_secret(None, Some("hex".into())).unwrap(), "hex");
        assert_eq!(
            admin_secret(Some("given".into()), Some("env".into())).unwrap(),
            "given"
        );
        let err = admin_secret(None, Some("rigjwt1.abcd.sealed".into())).unwrap_err();
        assert!(err.message.contains("scoped token"), "{}", err.message);
    }

    #[test]
    fn parses_pid_file_with_and_without_program() {
        assert_eq!(
            parse_pid_file("123 /usr/bin/bun\n"),
            Some((123, Some("/usr/bin/bun".into())))
        );
        assert_eq!(parse_pid_file("123\n"), Some((123, None)));
        assert_eq!(parse_pid_file("  \n"), None);
        assert_eq!(parse_pid_file("notapid /bin/x"), None);
    }

    #[test]
    fn matches_recorded_program_in_cmdline() {
        let cmdline = "/usr/bin/bun\0run\0/app/runtime/src/server.ts\0";
        assert!(cmdline_contains_program(cmdline, "/usr/local/bin/bun"));
        assert!(!cmdline_contains_program(cmdline, "/usr/bin/node"));
    }

    #[test]
    fn keeps_a_matching_runtime_and_recycles_a_mismatched_one() {
        let want = "0.4.50";
        let matching = Some(Health {
            ok: true,
            service: Some("rig-runtime".into()),
            version: Some(want.into()),
        });
        let mismatched = Some(Health {
            ok: true,
            service: Some("rig-runtime".into()),
            version: Some("0.4.49".into()),
        });
        assert_eq!(recycle_decision(&matching, want, 3, false), Recycle::Keep);
        assert_eq!(recycle_decision(&None, want, 0, false), Recycle::Restart);
        assert_eq!(
            recycle_decision(&mismatched, want, 0, false),
            Recycle::Restart
        );
        // A busy runtime is left alone unless the operator forces it.
        assert_eq!(recycle_decision(&mismatched, want, 2, false), Recycle::Busy);
        assert_eq!(
            recycle_decision(&mismatched, want, 2, true),
            Recycle::Restart
        );
    }

    #[test]
    fn stop_timeout_defaults_to_cover_a_full_drain() {
        assert_eq!(stop_timeout(), Duration::from_millis(90_000));
    }

    #[test]
    fn wait_unhealthy_returns_when_endpoint_is_unreachable() {
        let endpoint = RuntimeEndpoint {
            base_url: "https://127.0.0.1:1".into(),
            token: "dev".into(),
            insecure_tls: true,
        };
        let start = Instant::now();
        wait_unhealthy(&endpoint, Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
