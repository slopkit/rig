//! The nix daemon a root runtime's workspace evaluations talk to.
//!
//! A root runtime never evaluates a workspace as root: the evaluation runs as
//! the session's user ([`crate::dev_env`]) with the store read-only, and every
//! store write (a substitution, a build, a `builtins.path`) goes through this
//! daemon. The runtime starts it on first use, as root, with the nix sandbox
//! on and no fallback, builds under the `nixbld` build users, and only root
//! trusted, so a session can neither turn the sandbox off nor run a build as
//! root or outside it. A daemon already listening on the socket is the host's
//! and is used as it is configured.
//!
//! Without a daemon (no `nix-daemon`, no `nixbld` group, or one that does not
//! come up) a root runtime evaluates nothing: the session starts without the
//! workspace's environment and its log says why.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;

use crate::log::runtime_log;

/// Where nix clients look for the daemon unless `NIX_DAEMON_SOCKET_PATH` says.
pub const DEFAULT_SOCKET: &str = "/nix/var/nix/daemon-socket/socket";
/// The group whose users run builds.
pub const BUILD_USERS_GROUP: &str = "nixbld";
const START_TIMEOUT: Duration = Duration::from_secs(15);

static STARTED: Mutex<bool> = Mutex::new(false);

pub fn socket_path() -> PathBuf {
    rig_core::core::env::var("NIX_DAEMON_SOCKET_PATH")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET))
}

/// The daemon's socket, starting the daemon when none listens.
pub fn ensure() -> Result<PathBuf, RigError> {
    let socket = socket_path();
    if UnixStream::connect(&socket).is_ok() {
        return Ok(socket);
    }
    let mut started = STARTED.lock().expect("nix daemon");
    if UnixStream::connect(&socket).is_ok() {
        return Ok(socket);
    }
    if *started {
        return Err(RigError::new(format!(
            "the nix daemon the runtime started no longer listens on {}",
            socket.display()
        )));
    }
    if !group_exists(BUILD_USERS_GROUP) {
        return Err(RigError::new(format!(
            "there is no `{BUILD_USERS_GROUP}` group for nix builds, so a root runtime runs no nix daemon and evaluates no workspace"
        )));
    }
    let daemon = daemon_binary()?;
    spawn(&daemon)?;
    *started = true;
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        if UnixStream::connect(&socket).is_ok() {
            runtime_log(format!(
                "nix daemon {} listens on {}",
                daemon.display(),
                socket.display()
            ));
            return Ok(socket);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(RigError::new(format!(
        "the nix daemon did not come up on {} within {}s",
        socket.display(),
        START_TIMEOUT.as_secs()
    )))
}

/// The settings the runtime starts its daemon with.
pub fn daemon_args() -> Vec<String> {
    [
        ("sandbox", "true"),
        ("sandbox-fallback", "false"),
        ("build-users-group", BUILD_USERS_GROUP),
        ("trusted-users", "root"),
        ("allowed-users", "*"),
    ]
    .into_iter()
    .flat_map(|(name, value)| ["--option".to_string(), name.to_string(), value.to_string()])
    .collect()
}

fn spawn(daemon: &Path) -> Result<(), RigError> {
    use std::os::unix::process::CommandExt as _;
    let mut command = std::process::Command::new(daemon);
    command
        .args(daemon_args())
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    for key in [
        "PATH",
        "HOME",
        "NIX_CONFIG",
        "NIX_CONF_DIR",
        "NIX_SSL_CERT_FILE",
        "SSL_CERT_FILE",
        "NIX_DAEMON_SOCKET_PATH",
    ] {
        if let Ok(value) = rig_core::core::env::var(key) {
            command.env(key, value);
        }
    }
    // SAFETY: prctl is async-signal-safe; it only arranges a signal for when
    // the thread that forked (the waiter below, which lives as long as the
    // runtime) exits.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("nix-daemon".into())
        .spawn(move || match command.spawn() {
            Ok(mut child) => {
                let _ = tx.send(Ok(()));
                let status = child.wait();
                runtime_log(format!("nix daemon exited: {status:?}"));
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        })
        .map_err(|e| RigError::new(format!("cannot start the nix daemon thread: {e}")))?;
    rx.recv()
        .map_err(|_| RigError::new("the nix daemon thread ended"))?
        .map_err(|e| RigError::new(format!("cannot start {}: {e}", daemon.display())))
}

/// `nix-daemon` beside the runtime's nix, or on `PATH`.
fn daemon_binary() -> Result<PathBuf, RigError> {
    if let Ok(nix) = rig_nix::bin::resolve_nix() {
        if let Ok(real) = std::fs::canonicalize(&nix) {
            let sibling = real.with_file_name("nix-daemon");
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }
    rig_nix::bin::which_on_path("nix-daemon").ok_or_else(|| {
        RigError::new("nix-daemon is not beside nix nor on PATH; a root runtime evaluates no workspace without it")
    })
}

fn group_exists(name: &str) -> bool {
    std::fs::read_to_string("/etc/group").is_ok_and(|text| {
        text.lines()
            .any(|line| line.split(':').next() == Some(name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_keeps_its_sandbox_and_its_trust() {
        let joined = daemon_args().join(" ");
        assert!(joined.contains("--option sandbox true"));
        assert!(joined.contains("--option sandbox-fallback false"));
        assert!(joined.contains("--option build-users-group nixbld"));
        assert!(joined.contains("--option trusted-users root"));
    }
}
