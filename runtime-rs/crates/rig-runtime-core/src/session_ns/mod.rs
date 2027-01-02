//! Who a session process runs as, and the namespaces a session's processes
//! share.
//!
//! # Identity
//!
//! A runtime that runs as root (the hosted runtime's pod) never starts a
//! session process as root: the sandbox helper drops to the session's uid and
//! gid (and clears supplementary groups) before it executes bwrap, so bwrap runs
//! unprivileged, puts the process in a user namespace it owns, and drops every
//! capability. Every session gets a uid of its own, gid the same, from
//! `RIG_SESSION_UID_BASE` (default 2^30) on, `RIG_SESSION_UID_COUNT` of them
//! (default 65536). The allocation is kept in `<data>/session-uids.json`, keyed
//! by the session dir relative to the data dir (`sessions/<id>`,
//! `trigger-homes/<uuid>`), or by the workdir when it is a persistent one under
//! the data dir (`workdirs/<name>`), so sessions that share a workdir share its
//! owner. Nothing about a path's owner picks the uid. A runtime that is not
//! root (a laptop, a rig box) already runs bwrap unprivileged; nothing changes
//! uid there.
//!
//! The session's files (home, workdir under the data dir, nix overlay, the
//! secret-guard socket) are chowned to that identity before any process of the
//! session starts ([`own_session_files`]), walking descriptors with
//! `O_NOFOLLOW` so a link or rename the session makes meanwhile cannot point
//! the walk elsewhere. The record files beside the home (`meta.json`,
//! `dev-env.json`, …) stay the runtime's.
//!
//! # One PID and IPC namespace per session
//!
//! Each session has a holder: an unprivileged bwrap with `--unshare-user
//! --unshare-pid --unshare-ipc` whose command is this binary blocking on a pipe
//! the runtime keeps open (`__rig-sandbox hold`). bwrap's own init is PID 1 of
//! the namespace and reaps orphans. Every other process of the session enters
//! with `bwrap --userns FD --pidns FD`, so execs, shells, SSH channels, the
//! harness, MCP servers and triggers see one another and nothing else: a
//! `nohup … &` started by one exec is still there, and visible, in the next
//! one. A root runtime's helper also joins the holder's IPC namespace before it
//! drops root (joining one needs `CAP_SYS_ADMIN` where the helper is), so SysV
//! IPC is shared within the session and with no other; elsewhere each process
//! gets `--unshare-ipc`. Services add `--unshare-pid` on top, a child namespace
//! of the session's, so stopping one still kills its whole tree.
//!
//! The holder lives until the session stops, parks, or the runtime exits
//! (the pipe closes with the process, on a crash too): closing it ends the
//! hold, bwrap's init exits, and the kernel kills everything left in the
//! namespace. A runtime restart therefore ends every session process, as it
//! already did for services.
//!
//! The helper is this binary (`/proc/self/exe __rig-sandbox …`), enabled by the
//! `rig-runtime` main ([`enable_helper`]). Without it (unit tests) or with a
//! bwrap that lacks `--userns`/`--pidns`, every process gets its own
//! `--unshare-pid --unshare-ipc` instead: still isolated from the runtime and
//! other sessions, but an exec's background processes end with it.

use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::OnceLock;

mod entry;
mod helper;
mod holder;
mod identity;
mod ownership;
mod users;

pub use entry::net_exec_argv;
pub use helper::{helper_main, scrub_process_env};
pub use holder::{
    has_session_namespace, holder_argv, session_namespace, session_net, session_net_owner,
    stop_session_namespace, stop_session_namespace_within, wrap, wrap_net,
};
pub use identity::{
    host_workdir_refusal, identity_at, release_identity, session_identity, uid_range, UidRange,
    DEFAULT_UID_BASE, DEFAULT_UID_COUNT, MAX_SESSION_UID_END, MIN_SESSION_UID,
};
pub(crate) use ownership::open_beneath;
pub use ownership::{grant_search, own_new_dir, own_session_files, own_session_files_as};
pub use users::{user_files, UserFiles};

/// First argument that turns the runtime binary into the sandbox helper.
pub const HELPER_ARG: &str = "__rig-sandbox";

/// What the hold writes on stderr once it runs.
const HOLD_READY: &str = "rig-sandbox: holding";
/// Owner marker beside the home: the identity the last full chown applied.
const OWNER_MARKER: &str = ".rig-owner";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    pub gid: u32,
}

/// A session's namespaces as the holder created them: the holder's PID (in the
/// runtime's namespace) and the inode numbers that guard against PID reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NsRef {
    pub pid: u32,
    pub user_ino: u64,
    pub pid_ino: u64,
    pub ipc_ino: u64,
    /// The session's network namespace, `0` when it shares the runtime's (a
    /// runtime that is not root).
    pub net_ino: u64,
}

impl NsRef {
    fn arg(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}",
            self.pid, self.user_ino, self.pid_ino, self.ipc_ino, self.net_ino
        )
    }

    fn parse(text: &str) -> Option<Self> {
        let parts: Vec<u64> = text
            .split(':')
            .map(|p| p.parse::<u64>().ok())
            .collect::<Option<_>>()?;
        let [pid, user_ino, pid_ino, ipc_ino, net_ino] = parts[..] else {
            return None;
        };
        Some(Self {
            pid: u32::try_from(pid).ok()?,
            user_ino,
            pid_ino,
            ipc_ino,
            net_ino,
        })
    }

    /// Only the network namespace: what a process joins that must not see
    /// the session's other processes (secretGuard's privileged ones).
    pub fn net_only(&self) -> Option<NetRef> {
        (self.net_ino != 0).then_some(NetRef {
            pid: self.pid,
            ino: self.net_ino,
        })
    }
}

/// A session's network namespace: the holder's PID and the namespace inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetRef {
    pub pid: u32,
    pub ino: u64,
}

impl NetRef {
    fn arg(&self) -> String {
        format!("{}:{}", self.pid, self.ino)
    }

    fn parse(text: &str) -> Option<Self> {
        let (pid, ino) = text.split_once(':')?;
        Some(Self {
            pid: pid.parse().ok()?,
            ino: ino.parse().ok()?,
        })
    }

    /// `/proc/<pid>/ns/net`, opened and checked to still be the session's.
    pub fn open(&self) -> std::io::Result<std::fs::File> {
        let path = format!("/proc/{}/ns/net", self.pid);
        let file = std::fs::File::open(&path)?;
        if file.metadata()?.ino() != self.ino {
            return Err(std::io::Error::other(format!(
                "{path} is not the session's network namespace any more"
            )));
        }
        Ok(file)
    }

    /// Move the calling thread into the namespace (`CAP_SYS_ADMIN` needed).
    pub fn enter(&self) -> std::io::Result<()> {
        let file = self.open()?;
        // SAFETY: setns on a namespace descriptor this thread holds open.
        if unsafe { libc::setns(file.as_raw_fd(), libc::CLONE_NEWNET) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

static HELPER: OnceLock<String> = OnceLock::new();
/// The data dir's owner, when the runtime named its data dir
/// ([`set_data_dir`]): no session may get that uid or gid.
static DATA_OWNER: OnceLock<(u32, u32)> = OnceLock::new();

/// Name the data dir before [`uid_range`] is first read, so the range check
/// refuses a range that holds the data dir's (the volume's) owner.
pub fn set_data_dir(data_dir: &Path) {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
    if let Ok(meta) = std::fs::metadata(data_dir) {
        let _ = DATA_OWNER.set((meta.uid(), meta.gid()));
    }
}

static DATA_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();

/// The runtime's data dir, once `main` set it ([`set_data_dir`]).
pub fn data_dir() -> Option<&'static Path> {
    DATA_DIR.get().map(|dir| dir.as_path())
}

/// Let session processes enter through this binary's `__rig-sandbox` mode.
/// Only a binary whose `main` calls [`helper_main`] first may call this.
pub fn enable_helper() {
    enable_helper_at("/proc/self/exe");
}

/// [`enable_helper`] with another binary that runs [`helper_main`] (tests use
/// the built `rig-runtime`). The first call wins.
pub fn enable_helper_at(path: impl Into<String>) {
    let _ = HELPER.set(path.into());
}

/// The helper program, when enabled (`RIG_SANDBOX_HELPER` names one for tests).
pub fn helper() -> Option<String> {
    if let Some(helper) = HELPER.get() {
        return Some(helper.clone());
    }
    rig_core::core::env::var("RIG_SANDBOX_HELPER")
        .ok()
        .filter(|value| !value.is_empty())
}

pub fn runtime_is_root() -> bool {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() == 0 }
}

/// How long the processes left in a session's namespace have to exit once its
/// hold ends: a service may still finish its work.
const END_GRACE: std::time::Duration = std::time::Duration::from_secs(30);
