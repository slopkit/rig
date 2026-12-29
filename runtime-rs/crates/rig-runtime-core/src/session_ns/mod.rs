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

use std::collections::BTreeMap;
use std::ffi::{CStr, OsStr};
use std::io::Read as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rig_core::core::error::RigError;

use crate::log::runtime_log;
use crate::session_fs::SessionFs;

mod entry;
mod holder;
mod ownership;

pub use entry::net_exec_argv;
use entry::{enter, net_exec};
pub use holder::{
    has_session_namespace, holder_argv, session_namespace, session_net, session_net_owner,
    stop_session_namespace, stop_session_namespace_within, wrap, wrap_net,
};
pub(crate) use ownership::open_beneath;
pub use ownership::{grant_search, own_new_dir, own_session_files, own_session_files_as};

/// First argument that turns the runtime binary into the sandbox helper.
pub const HELPER_ARG: &str = "__rig-sandbox";
/// First session uid when `RIG_SESSION_UID_BASE` is unset: 2^30, far above
/// the ranges a node hands out on its own (rootless podman's `/etc/subuid`
/// blocks from 100000, the kubelet's user-namespace ranges, 65536-aligned
/// blocks from 65536 up), and itself a multiple of 65536, so a session uid
/// never names a container user of the node. A runtime whose user namespace
/// maps less (rootless podman, a `hostUsers: false` pod) sets it.
///
/// Not 2^31: bwrap writes the uid map with the id as a signed int, and the
/// kernel refuses `setting up uid map: Invalid argument` for any id from 2^31
/// on, so every session failed to start. [`MAX_SESSION_UID_END`] keeps a set
/// range below it too.
pub const DEFAULT_UID_BASE: u32 = 1 << 30;
/// Where a session uid range must end at the latest: `base + count` never
/// passes `i32::MAX`, the largest id bwrap can map.
pub const MAX_SESSION_UID_END: u32 = i32::MAX as u32;
/// Session uids when `RIG_SESSION_UID_COUNT` is unset.
pub const DEFAULT_UID_COUNT: u32 = 65_536;
/// The uid allocation, in the data dir.
const UID_MAP: &str = "session-uids.json";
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

/// The uids sessions get: `[base, base + count)`, never 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UidRange {
    pub base: u32,
    pub count: u32,
}

impl UidRange {
    pub fn contains(&self, uid: u32) -> bool {
        uid >= self.base && uid - self.base < self.count
    }
}

/// `RIG_SESSION_UID_BASE` / `RIG_SESSION_UID_COUNT`, checked once
/// ([`check_uid_range`]). A root runtime refuses to start on an error.
pub fn uid_range() -> Result<UidRange, RigError> {
    static RANGE: OnceLock<Result<UidRange, String>> = OnceLock::new();
    RANGE
        .get_or_init(|| {
            let range = read_uid_range(
                rig_core::core::env::var("RIG_SESSION_UID_BASE")
                    .ok()
                    .as_deref(),
                rig_core::core::env::var("RIG_SESSION_UID_COUNT")
                    .ok()
                    .as_deref(),
            )?;
            let taken = |path: &str| {
                std::fs::read_to_string(path)
                    .map(|text| id_column(&text))
                    .unwrap_or_default()
            };
            let (mut users, mut groups) = (taken("/etc/passwd"), taken("/etc/group"));
            if let Some((uid, gid)) = DATA_OWNER.get() {
                users.push(*uid);
                groups.push(*gid);
            }
            check_uid_range(
                range,
                &id_map("/proc/self/uid_map"),
                &id_map("/proc/self/gid_map"),
                &users,
                &groups,
            )
            .map_err(|e| {
                if DATA_OWNER
                    .get()
                    .is_some_and(|(uid, gid)| range.contains(*uid) || range.contains(*gid))
                {
                    format!("{e} (the data dir's owner)")
                } else {
                    e
                }
            })?;
            Ok(range)
        })
        .clone()
        .map_err(RigError::new)
}

/// Lowest uid a session may get: below it are the system's users.
pub const MIN_SESSION_UID: u32 = 1000;
/// The kernel's overflow uid and gid (`nobody`).
const OVERFLOW_ID: u32 = 65534;

fn read_uid_range(base: Option<&str>, count: Option<&str>) -> Result<UidRange, String> {
    fn read(key: &str, value: Option<&str>, default: u32) -> Result<u32, String> {
        match value.map(|v| v.trim().parse::<u32>()) {
            None => Ok(default),
            Some(Ok(value)) if value > 0 => Ok(value),
            Some(_) => Err(format!("{key} must be a positive number")),
        }
    }
    let base = read("RIG_SESSION_UID_BASE", base, DEFAULT_UID_BASE)?;
    let count = read("RIG_SESSION_UID_COUNT", count, DEFAULT_UID_COUNT)?;
    match base.checked_add(count) {
        Some(end) if end <= MAX_SESSION_UID_END => Ok(UidRange { base, count }),
        _ => Err(format!(
            "RIG_SESSION_UID_BASE {base} + RIG_SESSION_UID_COUNT {count} passes {MAX_SESSION_UID_END}: \
             bwrap cannot map a uid from 2^31 on"
        )),
    }
}

/// `inside outside count` lines of `/proc/self/{uid,gid}_map`.
fn id_map(path: &str) -> Vec<(u32, u32)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace().map(|p| p.parse::<u32>().ok());
            let inside = parts.next()??;
            let _outside = parts.next()??;
            Some((inside, parts.next()??))
        })
        .collect()
}

/// The third column of `/etc/passwd` or `/etc/group`.
fn id_column(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|line| line.split(':').nth(2)?.parse().ok())
        .collect()
}

/// A range is usable when it starts above the system users, holds neither
/// root nor `nobody`, is mapped in the runtime's user namespace (a chown to an
/// unmapped id fails), and names no user or group the system already has
/// (`nixbld*`, a login user): a session must never share a uid with anything
/// else. No fixed floor such as 65536: a Kubernetes pod with `hostUsers:
/// false`, or a rootless container, maps exactly 65536 ids, so the range has
/// to fit below it there.
fn check_uid_range(
    range: UidRange,
    uid_map: &[(u32, u32)],
    gid_map: &[(u32, u32)],
    users: &[u32],
    groups: &[u32],
) -> Result<(), String> {
    let (base, end) = (
        u64::from(range.base),
        u64::from(range.base) + u64::from(range.count),
    );
    let label = format!("session uids {base}..{end} (RIG_SESSION_UID_BASE/RIG_SESSION_UID_COUNT)");
    if range.base < MIN_SESSION_UID {
        return Err(format!("{label} start below {MIN_SESSION_UID}"));
    }
    if (base..end).contains(&u64::from(OVERFLOW_ID)) {
        return Err(format!("{label} hold {OVERFLOW_ID} (nobody)"));
    }
    let mapped = |map: &[(u32, u32)]| {
        map.iter().any(|(inside, count)| {
            let start = u64::from(*inside);
            start <= base && end <= start + u64::from(*count)
        })
    };
    if !mapped(uid_map) || !mapped(gid_map) {
        return Err(format!(
            "{label} are not all mapped in this user namespace (/proc/self/uid_map)"
        ));
    }
    let inside = |id: &u32| (base..end).contains(&u64::from(*id));
    if let Some(id) = users.iter().find(|id| inside(id)) {
        return Err(format!("{label} hold uid {id}, a user in /etc/passwd"));
    }
    if let Some(id) = groups.iter().find(|id| inside(id)) {
        return Err(format!("{label} hold gid {id}, a group in /etc/group"));
    }
    Ok(())
}

/// `<data>/sessions/<id>/home` → `<data>`.
fn data_dir_of(home_dir: &str) -> Option<PathBuf> {
    Some(
        Path::new(home_dir)
            .parent()?
            .parent()?
            .parent()?
            .to_path_buf(),
    )
}

/// The identity a session's processes run as, or `None` when the runtime is
/// not root and they run as the runtime's own user.
pub fn session_identity(fs: &SessionFs) -> Result<Option<Identity>, RigError> {
    identity_at(&fs.home_dir, &fs.workdir_host_path)
}

/// [`session_identity`] from the home and workdir paths alone: allocates the
/// session's uid on first use.
pub fn identity_at(home_dir: &str, workdir_host_path: &str) -> Result<Option<Identity>, RigError> {
    if !runtime_is_root() {
        return Ok(None);
    }
    allocate_identity(home_dir, workdir_host_path, uid_range()?).map(Some)
}

/// The key a session's uid is stored under: the persistent workdir it shares
/// with other sessions, or its own session dir. A workdir inside another
/// session's dir is [`mapped_owner`]'s case and has no key of its own.
fn owner_key(data: &Path, home_dir: &Path, workdir: &Path) -> Option<String> {
    let session_dir = home_dir.parent()?;
    let shared = shared_workdir(data, workdir);
    let owner = if let Some(shared) = &shared {
        shared
    } else if workdir.starts_with(data) && !workdir.starts_with(session_dir) {
        workdir
    } else {
        session_dir
    };
    relative_key(data, owner)
}

/// The persistent workdir (`workdirs/<name>`) `workdir` is or lies in. A session
/// on a project below its owner's `~/workdir` works inside that home's
/// persistent workdir, so it shares the uid that workdir has.
fn shared_workdir(data: &Path, workdir: &Path) -> Option<PathBuf> {
    let root = data.join("workdirs");
    match workdir.strip_prefix(&root).ok()?.components().next()? {
        Component::Normal(name) => Some(root.join(name)),
        _ => None,
    }
}

/// The dir of the session `H` whose tree `workdir` is inside, when that is
/// another session than the one at `home_dir` (a home mapping,
/// `sessions/<H>/home/<rel>`).
fn mapped_owner(data: &Path, home_dir: &Path, workdir: &Path) -> Option<PathBuf> {
    let session_dir = home_dir.parent()?;
    let sessions = session_dir.parent()?;
    if !sessions.starts_with(data) || workdir.starts_with(session_dir) {
        return None;
    }
    let other = workdir.strip_prefix(sessions).ok()?.components().next()?;
    match other {
        Component::Normal(name) => Some(sessions.join(name)),
        _ => None,
    }
}

/// The identity `H`'s own processes run as: what [`own_session_files_as`]
/// recorded in `H`'s owner marker when `H` started. `H` is keyed by its
/// persistent workdir or its session dir, and only `H`'s own start knows
/// which, so the thread reads the record instead of guessing the key. The
/// marker sits in `H`'s session dir, which only the runtime writes.
fn mapped_identity(owner_dir: &Path, range: UidRange) -> Result<Identity, RigError> {
    let marker = owner_dir.join(OWNER_MARKER);
    let refused = |why: &str| {
        RigError::new(format!(
            "{}: {why}; the home session must start before a thread maps its tree",
            owner_dir.display()
        ))
    };
    let stamp = std::fs::read_to_string(&marker).map_err(|_| refused("no owner marker"))?;
    let (uid, gid) = stamp
        .trim()
        .split_once(':')
        .and_then(|(u, g)| Some((u.parse::<u32>().ok()?, g.parse::<u32>().ok()?)))
        .ok_or_else(|| refused("unreadable owner marker"))?;
    if uid != gid || uid < range.base || uid - range.base >= range.count {
        return Err(refused("owner marker outside the session uid range"));
    }
    Ok(Identity { uid, gid })
}

fn relative_key(data: &Path, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(data).ok()?;
    let mut parts = Vec::new();
    for part in rest.components() {
        match part {
            Component::Normal(name) => parts.push(name.to_str()?.to_string()),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn uid_map_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn read_uid_map(path: &Path) -> Result<BTreeMap<String, u32>, RigError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| RigError::new(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(RigError::new(format!("{}: {e}", path.display()))),
    }
}

fn write_uid_map(path: &Path, map: &BTreeMap<String, u32>) -> Result<(), RigError> {
    let err = |e: std::io::Error| RigError::new(format!("{}: {e}", path.display()));
    let body = serde_json::to_vec_pretty(map).map_err(|e| RigError::new(e.to_string()))?;
    rig_core::core::atomic::write_private(path, body).map_err(err)
}

fn allocate_identity(
    home_dir: &str,
    workdir_host_path: &str,
    range: UidRange,
) -> Result<Identity, RigError> {
    let home = Path::new(home_dir);
    let data = data_dir_of(home_dir)
        .ok_or_else(|| RigError::new(format!("{home_dir} is not a session home")))?;
    let workdir = Path::new(workdir_host_path);
    // A thread on another session's tree runs as that session's user, so
    // nothing in that tree changes owner.
    if let Some(owner_dir) = mapped_owner(&data, home, workdir) {
        return mapped_identity(&owner_dir, range);
    }
    let key = owner_key(&data, home, workdir)
        .ok_or_else(|| RigError::new(format!("{home_dir} is not a session home")))?;
    let _guard = uid_map_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = data.join(UID_MAP);
    let mut map = read_uid_map(&path)?;
    let in_range = |uid: u32| uid >= range.base && uid - range.base < range.count;
    if let Some(&uid) = map.get(&key) {
        if in_range(uid) {
            return Ok(Identity { uid, gid: uid });
        }
        map.remove(&key);
    }
    let pick = |map: &BTreeMap<String, u32>| {
        let used: std::collections::HashSet<u32> = map.values().copied().collect();
        (0..range.count)
            .map(|i| range.base + i)
            .find(|uid| !used.contains(uid))
    };
    let uid = match pick(&map) {
        Some(uid) => uid,
        None => {
            // Full: hand back the uids of sessions whose dirs are gone.
            map.retain(|key, _| data.join(key).exists());
            pick(&map).ok_or_else(|| {
                RigError::new(format!(
                    "no free session uid in {}..{} (RIG_SESSION_UID_BASE/RIG_SESSION_UID_COUNT)",
                    range.base,
                    u64::from(range.base) + u64::from(range.count)
                ))
            })?
        }
    };
    map.insert(key, uid);
    write_uid_map(&path, &map)?;
    Ok(Identity { uid, gid: uid })
}

/// Hand back the uid of a session dir that is being removed (throwaway
/// trigger homes). Shared workdirs keep theirs.
pub fn release_identity(session_dir: &Path) {
    let Some(data) = session_dir.parent().and_then(Path::parent) else {
        return;
    };
    let Some(key) = relative_key(data, session_dir) else {
        return;
    };
    let _guard = uid_map_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = data.join(UID_MAP);
    let Ok(mut map) = read_uid_map(&path) else {
        return;
    };
    if map.remove(&key).is_some() {
        if let Err(err) = write_uid_map(&path, &map) {
            runtime_log(err.message);
        }
    }
}

/// Why a session may not bind `workdir` from the host, or `None` when it may.
/// On a root runtime the session user owns nothing outside the data dir, so a
/// host directory is something the operator hands over: only the
/// administrative caller may. Elsewhere sessions run as the runtime's user,
/// which can bind what it can read anyway.
pub fn host_workdir_refusal(administrative: bool) -> Option<String> {
    (runtime_is_root() && !administrative).then(|| {
        "a host workdir needs the administrative token on this runtime; use a clone or persistent workdir"
            .to_string()
    })
}

/// How long the processes left in a session's namespace have to exit once its
/// hold ends: a service may still finish its work.
const END_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

// ---------------------------------------------------------------------------
// Helper mode (runs in the forked child, before and instead of the runtime)

/// Run the `__rig-sandbox` mode when this process was started as the helper.
/// Call first in `main`, before any thread or runtime starts. Never returns
/// in helper mode.
pub fn helper_main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(HELPER_ARG) {
        return;
    }
    let code = match args.get(2).map(String::as_str) {
        // A grace period in milliseconds is for tests.
        Some("hold") => hold(
            args.get(3)
                .and_then(|ms| ms.parse().ok())
                .map_or(END_GRACE, std::time::Duration::from_millis),
        ),
        Some(crate::homes::views::HOLD_MODE) => crate::homes::views::hold_userns(),
        Some("net-exec") => match net_exec(&args[3..]) {
            Ok(never) => match never {},
            Err(message) => {
                eprintln!("rig-sandbox: {message}");
                126
            }
        },
        Some("enter") => match enter(&args[3..]) {
            Ok(never) => match never {},
            Err(message) => {
                eprintln!("rig-sandbox: {message}");
                126
            }
        },
        _ => {
            eprintln!("rig-sandbox: unknown mode");
            2
        }
    };
    std::process::exit(code);
}

/// Copy the environment into memory ([`rig_core::core::env::capture`]), then
/// take every variable `keep` refuses out of the process environment and wipe
/// its original bytes. `remove_var` alone drops a variable for children but
/// leaves the string where the kernel shows it, in `/proc/<pid>/environ`.
/// Call while the process is single-threaded (first thing in `main`).
pub fn scrub_process_env(keep: impl Fn(&str) -> bool) {
    unsafe extern "C" {
        static mut environ: *mut *mut libc::c_char;
    }
    rig_core::core::env::capture();
    let mut wipe: Vec<(*mut libc::c_char, usize)> = Vec::new();
    let mut names: Vec<std::ffi::OsString> = Vec::new();
    // SAFETY: single-threaded (the caller's contract); `environ` is the C
    // library's NULL-terminated array of NUL-terminated strings.
    unsafe {
        let mut entry = environ;
        while !entry.is_null() && !(*entry).is_null() {
            let bytes = CStr::from_ptr(*entry).to_bytes();
            let name = bytes.split(|b| *b == b'=').next().unwrap_or(bytes);
            if !keep(&String::from_utf8_lossy(name)) {
                wipe.push((*entry, bytes.len()));
                names.push(OsStr::from_bytes(name).to_owned());
            }
            entry = entry.add(1);
        }
    }
    for name in &names {
        if !name.is_empty() {
            // SAFETY: single-threaded, per the caller's contract.
            unsafe { std::env::remove_var(name) };
        }
    }
    for (string, len) in wipe {
        // SAFETY: `string` still points at `len` bytes of the original block:
        // `unsetenv` drops the pointer but frees nothing it did not allocate.
        unsafe { std::ptr::write_bytes(string, 0, len) };
    }
}

/// Hold the namespace until the runtime closes stdin. Not dumpable, so the
/// session cannot open its `/proc` entries.
fn hold(grace: std::time::Duration) -> i32 {
    // SAFETY: plain prctl with constant arguments.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    {
        use std::io::Write as _;
        let mut stderr = std::io::stderr();
        let _ = writeln!(stderr, "{HOLD_READY}");
        let _ = stderr.flush();
    }
    // The runtime stops reading stderr now; nothing else is written to it.
    let mut sink = [0u8; 64];
    let mut stdin = std::io::stdin();
    loop {
        match stdin.read(&mut sink) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    reap_namespace(grace);
    0
}

/// Wait up to `grace` for the processes the namespace's init has adopted, then
/// SIGKILL all that is left. Runs in the hold, so also when the runtime
/// crashed. An adopted process is one whose starter is gone, such as a service
/// that was told to stop. Everything else (a shell, an attached terminal) is
/// not waited for: the init exits once it has no child, which ends them too.
fn reap_namespace(grace: std::time::Duration) {
    // `kill(-1)` is every process of the caller's PID namespace but its init
    // and the caller, so this must never run on the host's. The hold is the
    // first child of its namespace's init, PID 2; on a host that is a kernel
    // thread.
    // SAFETY: plain syscalls.
    if unsafe { libc::getpid() != 2 || libc::getppid() != 1 } {
        return;
    }
    let deadline = std::time::Instant::now() + grace;
    loop {
        // First, so that a service told to stop just before has been adopted.
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !init_has_adopted() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            // SAFETY: a plain syscall; see above for its reach.
            unsafe { libc::kill(-1, libc::SIGKILL) };
            return;
        }
    }
}

/// Whether PID 1 of this PID namespace has a child other than the caller.
fn init_has_adopted() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            return false;
        };
        pid != std::process::id()
            && std::fs::read(entry.path().join("stat"))
                .is_ok_and(|stat| stat_parent(&stat) == Some(1))
    })
}

/// The parent PID in `/proc/<pid>/stat`: the second field after the command,
/// which stands in parentheses and may hold any byte.
fn stat_parent(stat: &[u8]) -> Option<u32> {
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    std::str::from_utf8(&stat[end + 1..])
        .ok()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_uid_range_defaults_and_refuses_what_it_cannot_use() {
        let default = UidRange {
            base: DEFAULT_UID_BASE,
            count: DEFAULT_UID_COUNT,
        };
        assert_eq!(read_uid_range(None, None), Ok(default));
        assert!(read_uid_range(Some("0"), None).is_err());
        assert!(read_uid_range(None, Some("x")).is_err());
        assert!(
            read_uid_range(Some("4294967000"), None).is_err(),
            "overflow"
        );
        // bwrap maps no uid from 2^31 on: the old default, and any range
        // that ends past i32::MAX, are refused.
        assert!(read_uid_range(Some("2147483648"), None).is_err());
        assert!(read_uid_range(Some("2147418112"), Some("65536")).is_err());
        assert!(read_uid_range(Some("2147418111"), Some("65536")).is_ok());
        assert!(read_uid_range(Some("1073741824"), None).is_ok());

        let full = [(0, u32::MAX)];
        let range = |base, count| UidRange { base, count };
        assert_eq!(
            check_uid_range(default, &full, &full, &[0, 1000], &[0, 30000]),
            Ok(())
        );
        assert!(check_uid_range(range(500, 10), &full, &full, &[], &[]).is_err());
        assert!(
            check_uid_range(range(65000, 1000), &full, &full, &[], &[]).is_err(),
            "nobody"
        );
        // The nixbld users sit at 30001..30032 in the nix image.
        let err = check_uid_range(range(30000, 100), &full, &full, &[30001], &[]).unwrap_err();
        assert!(err.contains("30001"), "{err}");
        assert!(check_uid_range(range(20000, 100), &full, &full, &[], &[20050]).is_err());
        // A rootless container or a pod with its own user namespace maps 65536.
        let small = [(0, 1), (1, 65536)];
        assert_eq!(
            check_uid_range(range(20000, 1000), &small, &small, &[], &[]),
            Ok(())
        );
        assert!(
            check_uid_range(default, &small, &small, &[], &[]).is_err(),
            "unmapped"
        );
        // The data dir's owner counts as a taken id.
        assert!(check_uid_range(range(20000, 1000), &full, &full, &[20500], &[]).is_err());
        assert_eq!(DEFAULT_UID_BASE, 1_073_741_824);
        assert_eq!(DEFAULT_UID_BASE % 65_536, 0);
        assert!(
            u64::from(DEFAULT_UID_BASE) + u64::from(DEFAULT_UID_COUNT)
                <= u64::from(MAX_SESSION_UID_END)
        );
        assert_eq!(
            id_column("root:x:0:0::/root:/bin/sh\nnixbld1:x:30001:30000::/:/x\n"),
            vec![0, 30001]
        );
    }

    fn session(data: &Path, id: &str) -> (String, String) {
        let dir = data.join("sessions").join(id);
        std::fs::create_dir_all(dir.join("home")).unwrap();
        std::fs::create_dir_all(dir.join("workdir")).unwrap();
        (
            dir.join("home").to_string_lossy().into_owned(),
            dir.join("workdir").to_string_lossy().into_owned(),
        )
    }

    /// A session on its owner's home runs as the home's user, so
    /// nothing in the home changes owner.
    #[test]
    fn a_workdir_in_another_sessions_home_takes_that_sessions_uid() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let range = UidRange {
            base: 20000,
            count: 4,
        };
        // A home runs on its persistent workdir, so its uid is keyed by
        // `workdirs/h`, not by its session dir.
        let (h_home, _) = session(data, "h");
        let h_work = data.join("workdirs/h");
        std::fs::create_dir_all(&h_work).unwrap();
        let h = allocate_identity(&h_home, &h_work.to_string_lossy(), range).unwrap();
        let (t_home, _) = session(data, "t");
        let mapped = format!("{h_home}/.t3/worktrees/p/t1");
        // Before the home has started (no owner marker) a thread is refused.
        assert!(allocate_identity(&t_home, &mapped, range).is_err());
        std::fs::write(
            data.join("sessions/h").join(OWNER_MARKER),
            format!("{}:{}", h.uid, h.gid),
        )
        .unwrap();
        assert_eq!(allocate_identity(&t_home, &mapped, range).unwrap(), h);
        // The thread allocated nothing of its own.
        let map = read_uid_map(&data.join(UID_MAP)).unwrap();
        assert_eq!(map.len(), 1, "{map:?}");
        // A marker naming a uid outside the range is not trusted.
        std::fs::write(data.join("sessions/h").join(OWNER_MARKER), "0:0").unwrap();
        assert!(allocate_identity(&t_home, &mapped, range).is_err());
        // Its own workdir stays its own.
        let (u_home, u_work) = session(data, "u");
        assert_ne!(allocate_identity(&u_home, &u_work, range).unwrap(), h);
    }

    /// A thread on a project below the home's `~/workdir` runs as the home's
    /// user too: both are keyed by the persistent workdir.
    #[test]
    fn a_project_below_a_persistent_workdir_shares_its_uid() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let range = UidRange {
            base: 20000,
            count: 4,
        };
        let (h_home, _) = session(data, "h");
        let h_work = data.join("workdirs/h");
        std::fs::create_dir_all(h_work.join("p/q")).unwrap();
        let h = allocate_identity(&h_home, &h_work.to_string_lossy(), range).unwrap();
        let (t_home, _) = session(data, "t");
        for project in ["p", "p/q"] {
            let project = h_work.join(project);
            assert_eq!(
                allocate_identity(&t_home, &project.to_string_lossy(), range).unwrap(),
                h
            );
        }
        let map = read_uid_map(&data.join(UID_MAP)).unwrap();
        assert_eq!(map.keys().collect::<Vec<_>>(), ["workdirs/h"]);
        // Another persistent workdir is another user.
        let other = data.join("workdirs/h2/p");
        std::fs::create_dir_all(&other).unwrap();
        assert_ne!(
            allocate_identity(&t_home, &other.to_string_lossy(), range).unwrap(),
            h
        );
    }

    #[test]
    fn each_session_gets_its_own_uid_and_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let range = UidRange {
            base: 20000,
            count: 3,
        };
        let (a_home, a_work) = session(data, "a");
        let (b_home, b_work) = session(data, "b");
        let a = allocate_identity(&a_home, &a_work, range).unwrap();
        let b = allocate_identity(&b_home, &b_work, range).unwrap();
        assert_eq!(
            a,
            Identity {
                uid: 20000,
                gid: 20000
            }
        );
        assert_eq!(
            b,
            Identity {
                uid: 20001,
                gid: 20001
            }
        );
        // Stable: read back from the data dir, as after a restart.
        assert_eq!(allocate_identity(&a_home, &a_work, range).unwrap(), a);
        let stored = read_uid_map(&data.join(UID_MAP)).unwrap();
        assert_eq!(stored.get("sessions/a"), Some(&20000));

        // Sessions on one persistent workdir share its owner.
        let shared = data.join("workdirs/shared");
        std::fs::create_dir_all(&shared).unwrap();
        let shared = shared.to_string_lossy().into_owned();
        let (c_home, _) = session(data, "c");
        let (d_home, _) = session(data, "d");
        let c = allocate_identity(&c_home, &shared, range).unwrap();
        assert_eq!(allocate_identity(&d_home, &shared, range).unwrap(), c);
        assert_eq!(c.uid, 20002);

        // Full: refused, until a session dir is gone.
        let (e_home, e_work) = session(data, "e");
        assert!(allocate_identity(&e_home, &e_work, range).is_err());
        std::fs::remove_dir_all(data.join("sessions/b")).unwrap();
        assert_eq!(
            allocate_identity(&e_home, &e_work, range).unwrap().uid,
            20001
        );

        // A throwaway home hands its uid back.
        release_identity(&data.join("sessions/e"));
        assert!(!read_uid_map(&data.join(UID_MAP))
            .unwrap()
            .contains_key("sessions/e"));

        // Out of the configured range (it changed): a new one.
        let moved = UidRange {
            base: 30000,
            count: 5,
        };
        assert_eq!(
            allocate_identity(&a_home, &a_work, moved).unwrap().uid,
            30000
        );
        // Not a session home: refused, never a default.
        assert!(allocate_identity("/x", "/y", range).is_err());
    }

    #[test]
    fn a_host_workdir_owner_never_picks_the_uid() {
        let dir = tempfile::tempdir().unwrap();
        let host = tempfile::tempdir().unwrap();
        let (home, _) = session(dir.path(), "h");
        let range = UidRange {
            base: 20000,
            count: 4,
        };
        let got = allocate_identity(&home, &host.path().to_string_lossy(), range).unwrap();
        assert_eq!(got.uid, 20000);
        assert_ne!(got.uid, std::fs::metadata(host.path()).unwrap().uid());
    }

    #[test]
    fn a_parent_is_read_past_any_command_name() {
        assert_eq!(stat_parent(b"7 (sleep) S 1 7 7 0"), Some(1));
        assert_eq!(stat_parent(b"7 (a) S 9 (\xff) S 12 7 7 0"), Some(12));
        assert_eq!(stat_parent(b"7 sleep"), None);
    }
}
