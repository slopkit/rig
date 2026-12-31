//! Sending without making the command wait: a detached child of the same
//! binary posts the event while the command goes on or exits. Linux only.
//!
//! The child is `rig __rig-telemetry`, enabled by the binary that calls
//! [`helper_main`]. The runtime does not, so it sends in process. The child
//! reads the event and the collector's address from stdin, so neither its
//! arguments nor its environment show them. It holds no terminal, pipe, lock or
//! directory of the command, gets the variables in [`PASSED_ON`] and no other,
//! and lives for [`TELEMETRY_TIMEOUT`] at most.
//!
//! Where a child cannot be started or may be cut off, [`send`] says so and the
//! caller sends in process.

use std::io::{Error, ErrorKind, Result, Write as _};
use std::os::fd::OwnedFd;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use super::client::{self, DispatchOptions, TELEMETRY_TIMEOUT};
use super::event::AnalyticsEvent;

/// First argument of the child. It is no command of the CLI: `main` answers it
/// before anything parses or records the arguments.
const HELPER_ARG: &str = "__rig-telemetry";

/// How many children of one user run at once.
const MOST_CHILDREN: usize = 16;

/// What the way to the collector can depend on: proxies and CA certificates.
const PASSED_ON: [&str; 10] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// Whether this binary answers [`HELPER_ARG`].
static ENABLED: AtomicBool = AtomicBool::new(false);

/// What the child reads from stdin.
#[derive(Serialize, Deserialize)]
struct Handover {
    collector: DispatchOptions,
    event: AnalyticsEvent,
}

/// Run the `__rig-telemetry` mode when this process was started as the child,
/// and never return from it. Otherwise let [`send`] start such children. Call
/// first in `main`: nothing the child does before may record an event.
pub fn helper_main() {
    if std::env::args_os()
        .nth(1)
        .is_none_or(|arg| arg != HELPER_ARG)
    {
        ENABLED.store(true, Ordering::Relaxed);
        return;
    }
    // A thread, not a tokio timeout: it also ends a blocked read or lookup.
    std::thread::spawn(|| {
        std::thread::sleep(TELEMETRY_TIMEOUT);
        std::process::exit(0);
    });
    if let Ok(Handover { collector, event }) = serde_json::from_reader(std::io::stdin().lock()) {
        // One thread is enough here, and a pool costs memory.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        if let Ok(runtime) = runtime {
            let _ = runtime.block_on(client::queue_events(collector, &[event]).flush());
        }
    }
    std::process::exit(0);
}

/// Hand `event` to a child and return at once. False when no child has it.
pub fn send(event: &AnalyticsEvent) -> bool {
    ENABLED.load(Ordering::Relaxed)
        && init_is_real()
        && start(
            // The running file itself: `rig update` may have replaced its path.
            "/proc/self/exe",
            &Handover {
                collector: client::resolve_options(),
                event: event.clone(),
            },
        )
        .is_ok()
}

/// Whether process 1 is a system's init. Another one means a container or a
/// sandbox: it can end with the command, or leave a dead child behind.
fn init_is_real() -> bool {
    std::fs::read_to_string("/proc/1/comm")
        .is_ok_and(|name| matches!(name.trim_end(), "systemd" | "init"))
}

/// Nobody waits for the child: it outlives the command, which exits soon.
fn start(program: &str, handover: &Handover) -> Result<()> {
    let body = serde_json::to_vec(handover)?;
    let mut command = Command::new(program);
    command
        .arg0("rig")
        .arg(HELPER_ARG)
        .env_clear()
        .envs(PASSED_ON.iter().filter_map(|name| {
            let value = std::env::var_os(name)?;
            Some((name, value))
        }))
        .current_dir("/")
        .stdin(Stdio::piped())
        // The child writes nothing. Its stdout is its place among the
        // [`MOST_CHILDREN`], which is free again when it ends.
        .stdout(free_place()?)
        .stderr(Stdio::null());
    // SAFETY: only async-signal-safe system calls run in the child.
    unsafe {
        command.pre_exec(|| {
            // A session of its own: closing the terminal does not end it.
            if libc::setsid() == -1 {
                return Err(Error::last_os_error());
            }
            // Descriptors the command got from its caller, a lock or a pipe.
            // The bare system call: not every libc has a wrapper.
            const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
            let first: libc::c_uint = 3;
            let last = libc::c_uint::MAX;
            match libc::syscall(libc::SYS_close_range, first, last, CLOSE_RANGE_CLOEXEC) {
                0 => Ok(()),
                _ => Err(Error::last_os_error()),
            }
        });
    }
    let mut child = command.spawn()?;
    match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(&body),
        None => Err(ErrorKind::BrokenPipe.into()),
    }
}

/// A name only one process can hold, in memory: no file to clean up.
fn free_place() -> Result<OwnedFd> {
    // SAFETY: the call has no arguments and cannot fail.
    let user = unsafe { libc::getuid() };
    (0..MOST_CHILDREN)
        .find_map(|place| {
            let name = SocketAddr::from_abstract_name(format!("rig-telemetry-{user}-{place}"));
            UnixListener::bind_addr(&name.ok()?).ok()
        })
        .map(OwnedFd::from)
        .ok_or_else(|| ErrorKind::WouldBlock.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_that_cannot_start_has_no_event() {
        let handover = Handover {
            collector: DispatchOptions {
                host: "http://127.0.0.1:9".into(),
                write_key: "sk_test".into(),
            },
            event: crate::analytics::event::command_completed(
                &crate::analytics::event::CommandCompletedInput {
                    anonymous_id: "11111111-1111-4111-8111-111111111111".into(),
                    args: vec!["list".into()],
                    cli_version: "1.2.3".into(),
                    os: "linux".into(),
                    arch: "x64".into(),
                    exit_code: 0,
                    duration_ms: 25,
                },
            )
            .unwrap(),
        };
        assert!(start("/nonexistent/rig", &handover).is_err());
        // A test binary does not answer the argument: no child of it either.
        assert!(!send(&handover.event));
    }
}
