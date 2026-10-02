use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::paths::Paths;
use crate::core::version::RUNTIME_VERSION;
use crate::runtime::binary::{self, ResolveConfig};
use crate::runtime::certs;
use crate::runtime::client::{Health, RuntimeClient};
use crate::runtime::connect::{self, RuntimeConnectFile};
use crate::runtime::endpoint::{self, RuntimeEndpoint};

#[derive(Debug, Clone)]
pub struct EnsureResult {
    pub started: bool,
    pub url: String,
    pub connect_path: PathBuf,
}

pub fn runtime_version_matches(health: &Option<Health>, want: &str) -> bool {
    matches!(health, Some(h) if h.ok && h.service.as_deref() == Some("rig-runtime") && h.version.as_deref() == Some(want))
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
    let token = token
        .or_else(|| crate::core::env::env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]))
        .unwrap_or_else(|| "dev".to_string());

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

    let url = format!("https://127.0.0.1:{port}");
    let connect = RuntimeConnectFile {
        url: url.clone(),
        token: token.clone(),
        insecure_tls: Some(true),
        port: Some(port),
    };
    let connect_path = paths.runtime_connect_path();
    connect::write(paths, &connect)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", connect_path.display())))?;

    let env = vec![
        ("RIG_TLS_CERT".into(), cert.clone()),
        ("RIG_TLS_KEY".into(), key.clone()),
        ("RIG_RUNTIME_TOKEN".into(), token.clone()),
        ("RIG_RUNTIME_PORT".into(), port.to_string()),
        ("KIT_TLS_CERT".into(), cert),
        ("KIT_TLS_KEY".into(), key),
        ("KIT_RUNTIME_TOKEN".into(), token.clone()),
        ("KIT_RUNTIME_PORT".into(), port.to_string()),
    ];
    Ok(Prepared {
        endpoint: RuntimeEndpoint {
            base_url: url,
            token,
            insecure_tls: true,
        },
        connect,
        connect_path,
        env,
    })
}

fn probe(endpoint: &RuntimeEndpoint) -> Option<Health> {
    let client = RuntimeClient::new(endpoint.clone()).ok()?;
    block_on(client.healthz()).ok()
}

fn launcher(paths: &Paths) -> Result<binary::RuntimeLauncher, RigError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cfg = ResolveConfig {
        env_bin: crate::core::env::env_first(&["RIG_RUNTIME_BIN"]).map(PathBuf::from),
        cwd: cwd.clone(),
        version: RUNTIME_VERSION.to_string(),
        cache_dir: paths.cache_dir().join("runtime"),
        bun_available: which("bun"),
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

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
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

fn write_pid(paths: &Paths, pid: u32) {
    let path = paths.runtime_pid_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let _ = std::fs::write(path, format!("{pid}\n"));
}

pub fn background(
    paths: &Paths,
    port: Option<u16>,
    token: Option<String>,
) -> Result<EnsureResult, RigError> {
    let prepared = prepare(paths, port, token)?;
    if runtime_version_matches(&probe(&prepared.endpoint), RUNTIME_VERSION) {
        return Ok(EnsureResult {
            started: false,
            url: prepared.connect.url,
            connect_path: prepared.connect_path,
        });
    }
    let _ = stop(paths);
    let launcher = launcher(paths)?;
    let child = spawn(paths, &launcher, &prepared, false)?;
    write_pid(paths, child.id());
    let health = wait_healthy(&prepared.endpoint, Duration::from_secs(12));
    if !runtime_version_matches(&health, RUNTIME_VERSION) {
        let _ = Command::new("kill").arg(child.id().to_string()).status();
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

/// Block (bounded) until the endpoint stops answering `/healthz`.
fn wait_unhealthy(endpoint: &RuntimeEndpoint, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if probe(endpoint).is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn restart_background(paths: &Paths, port: Option<u16>) -> Result<EnsureResult, RigError> {
    let existing = endpoint::resolve(paths);
    let _ = stop(paths);
    wait_unhealthy(&existing, Duration::from_secs(5));
    background(paths, port, None)
}

pub fn stop(paths: &Paths) -> Result<(), RigError> {
    let path = paths.runtime_pid_path();
    let pid_text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => return Ok(()),
    };
    if let Ok(pid) = pid_text.trim().parse::<i32>() {
        if pid > 0 {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

pub fn foreground(paths: &Paths, port: Option<u16>) -> Result<i32, RigError> {
    let prepared = prepare(paths, port, None)?;
    let launcher = launcher(paths)?;
    let mut child = spawn(paths, &launcher, &prepared, true)?;
    write_pid(paths, child.id());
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
