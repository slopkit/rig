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

use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString, OsStr};
use std::io::Read as _;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rig_core::core::error::RigError;

use crate::log::runtime_log;
use crate::session_fs::SessionFs;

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
/// How deep the ownership walk goes; deeper entries keep their owner.
const MAX_WALK_DEPTH: usize = 256;
/// Entries one session start's ownership walk visits at most, all roots
/// together; the rest keep their owner (the runtime's), which the session can
/// read but not change. A session cannot stall every start with a tree of
/// millions of files.
const MAX_WALK_ENTRIES: usize = 1_000_000;
/// And the time it spends.
const MAX_WALK_TIME: std::time::Duration = std::time::Duration::from_secs(60);

/// What is left of one start's ownership walk.
struct WalkBudget {
    entries: usize,
    deadline: std::time::Instant,
    spent: bool,
}

impl WalkBudget {
    fn new(entries: usize, time: std::time::Duration) -> Self {
        Self {
            entries,
            deadline: std::time::Instant::now() + time,
            spent: false,
        }
    }

    /// Take one entry; `false` once the budget is gone.
    fn take(&mut self) -> bool {
        if self.spent || self.entries == 0 || std::time::Instant::now() >= self.deadline {
            self.spent = true;
            return false;
        }
        self.entries -= 1;
        true
    }
}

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

// ---------------------------------------------------------------------------
// Ownership

/// Chown the session's writable files to its identity, and let that identity
/// traverse the data dir down to them (bwrap resolves its bind sources as the
/// session user). A no-op when the runtime is not root.
///
/// The home and the secret-guard socket are walked at every start (the runtime
/// writes secret files there first); the workdir and the nix overlay only when
/// the owner marker differs, which is how sessions created by an older runtime
/// are migrated on their first start after the upgrade.
pub fn own_session_files(fs: &SessionFs) -> Result<(), RigError> {
    let Some(identity) = session_identity(fs)? else {
        return Ok(());
    };
    own_session_files_as(fs, identity)
}

/// Hand `dir`, a directory the runtime just created under `data_dir`, to
/// `identity`, and grant search down to it: a workdir clone writes there as
/// the session user before [`own_session_files`] hands over the rest. The
/// walk is by descriptor, like every other ownership change.
pub fn own_new_dir(data_dir: &Path, dir: &Path, identity: Identity) -> Result<(), RigError> {
    let failed = |e: std::io::Error| {
        RigError::new(format!("cannot hand {} to the session: {e}", dir.display()))
    };
    grant_traverse(data_dir, dir).map_err(failed)?;
    chown_entry(data_dir, dir, identity).map_err(failed)
}

pub fn own_session_files_as(fs: &SessionFs, identity: Identity) -> Result<(), RigError> {
    let home = Path::new(&fs.home_dir);
    let Some(session_dir) = home.parent() else {
        return Ok(());
    };
    let Some(data) = data_dir_of(&fs.home_dir) else {
        return Ok(());
    };
    let marker = session_dir.join(OWNER_MARKER);
    let stamp = format!("{}:{}", identity.uid, identity.gid);
    let full = std::fs::read_to_string(&marker).ok().as_deref() != Some(stamp.as_str());
    let err = |path: &Path, e: std::io::Error| {
        RigError::new(format!(
            "cannot hand {} to uid {}: {e}",
            path.display(),
            identity.uid
        ))
    };

    let mut roots: Vec<PathBuf> = vec![home.to_path_buf()];
    if full {
        for dir in [&fs.nix_upper, &fs.nix_work, &fs.nix_state]
            .into_iter()
            .flatten()
        {
            roots.push(PathBuf::from(dir));
        }
        let workdir = Path::new(&fs.workdir_host_path);
        // Another session's tree (a home mapping, in its home or below its
        // persistent workdir) keeps its owner.
        let foreign = mapped_owner(&data, home, workdir).is_some()
            || shared_workdir(&data, workdir).is_some_and(|shared| shared != workdir);
        if workdir.starts_with(&data) && !foreign {
            roots.push(workdir.to_path_buf());
        }
    }
    let mut budget = WalkBudget::new(MAX_WALK_ENTRIES, MAX_WALK_TIME);
    for root in &roots {
        match chown_tree_within(&data, root, identity, &mut budget) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(root, e)),
        }
    }
    if budget.spent {
        runtime_log(format!(
            "{}: the ownership walk stopped after {MAX_WALK_ENTRIES} entries or {}s; the rest keep the runtime as owner",
            session_dir.display(),
            MAX_WALK_TIME.as_secs()
        ));
    }
    let sock = crate::secret_guard::secret_guard_socket_path(home);
    // The nix overlay's parent holds upper and work, which must share it.
    let nix_dir = fs
        .nix_upper
        .as_deref()
        .and_then(|u| Path::new(u).parent())
        .map(Path::to_path_buf);
    for entry in std::iter::once(sock).chain(nix_dir) {
        match chown_entry(&data, &entry, identity) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(&entry, e)),
        }
    }

    let targets = [
        session_dir.to_path_buf(),
        PathBuf::from(&fs.workdir_host_path),
        PathBuf::from(crate::bwrap::nix_store_source(&fs.root_store_path)),
    ];
    for target in targets {
        grant_traverse(&data, &target).map_err(|e| err(&target, e))?;
    }
    if full {
        std::fs::write(&marker, &stamp).map_err(|e| err(&marker, e))?;
    }
    Ok(())
}

fn c_name(name: &OsStr) -> std::io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

/// `openat(dir, name, flags | O_CLOEXEC)`; `dir` `None` is the cwd.
fn open_at(dir: Option<&OwnedFd>, name: &CStr, flags: libc::c_int) -> std::io::Result<OwnedFd> {
    let dirfd = dir.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
    // SAFETY: `name` is NUL-terminated and `dirfd` is open or AT_FDCWD.
    let fd = unsafe { libc::openat(dirfd, name.as_ptr(), flags | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned `fd` to this process.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn fstat(fd: &OwnedFd) -> std::io::Result<libc::stat> {
    // SAFETY: fstat on an open descriptor into a zeroed struct.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(fd.as_raw_fd(), &mut stat) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(stat)
    }
}

fn is_dir(stat: &libc::stat) -> bool {
    stat.st_mode & libc::S_IFMT == libc::S_IFDIR
}

/// An `O_PATH` descriptor of `target`, resolved from `base` one component at a
/// time with `O_NOFOLLOW`: a symlink anywhere below `base` fails the walk
/// (`ENOTDIR`) except as the last component, which is then the link itself.
/// `base` (the data dir) is the runtime's and resolved normally.
pub(crate) fn open_beneath(base: &Path, target: &Path) -> std::io::Result<OwnedFd> {
    let rest = target.strip_prefix(base).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "outside the data dir")
    })?;
    let mut fd = open_at(
        None,
        &c_name(base.as_os_str())?,
        libc::O_PATH | libc::O_DIRECTORY,
    )?;
    for part in rest.components() {
        let Component::Normal(name) = part else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        fd = open_at(Some(&fd), &c_name(name)?, libc::O_PATH | libc::O_NOFOLLOW)?;
    }
    Ok(fd)
}

/// Chown the file `fd` refers to (an `O_PATH` descriptor, so a link is the
/// link) unless it is already the identity's. A non-directory with more than
/// one name is left alone: the session could have linked a file it does not
/// own into its tree.
fn chown_fd(fd: &OwnedFd, stat: &libc::stat, identity: Identity) -> std::io::Result<()> {
    if stat.st_uid == identity.uid && stat.st_gid == identity.gid {
        return Ok(());
    }
    if !is_dir(stat) && stat.st_nlink > 1 {
        return Ok(());
    }
    // SAFETY: an empty path with AT_EMPTY_PATH acts on `fd` itself.
    let got = unsafe {
        libc::fchownat(
            fd.as_raw_fd(),
            c"".as_ptr(),
            identity.uid,
            identity.gid,
            libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if got != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn chown_entry(base: &Path, path: &Path, identity: Identity) -> std::io::Result<()> {
    let fd = open_beneath(base, path)?;
    let stat = fstat(&fd)?;
    chown_fd(&fd, &stat, identity)
}

/// Chown every entry under `root` that the identity does not own yet. Works on
/// descriptors only: each entry is opened `O_PATH | O_NOFOLLOW` relative to its
/// parent's descriptor, checked, and chowned through that descriptor, and a
/// directory is entered through it. A symlink is chowned, never followed; a
/// rename meanwhile moves what the walk holds, not where it acts; the walk
/// never leaves `root`'s filesystem, nor goes deeper than [`MAX_WALK_DEPTH`].
#[cfg(test)]
fn chown_tree(base: &Path, root: &Path, identity: Identity) -> std::io::Result<()> {
    chown_tree_within(
        base,
        root,
        identity,
        &mut WalkBudget::new(MAX_WALK_ENTRIES, MAX_WALK_TIME),
    )
}

fn chown_tree_within(
    base: &Path,
    root: &Path,
    identity: Identity,
    budget: &mut WalkBudget,
) -> std::io::Result<()> {
    if !budget.take() {
        return Ok(());
    }
    let top = open_beneath(base, root)?;
    let stat = fstat(&top)?;
    chown_fd(&top, &stat, identity)?;
    if !is_dir(&stat) {
        return Ok(());
    }
    let device = stat.st_dev;
    let dir = open_at(Some(&top), c".", libc::O_RDONLY | libc::O_DIRECTORY)?;
    let names = crate::beneath::list_dir_names(&dir)?;
    let mut stack: Vec<(OwnedFd, Vec<CString>)> = vec![(dir, names)];
    let mut too_deep = false;
    while let Some((dir, names)) = stack.last_mut() {
        let Some(name) = names.pop() else {
            stack.pop();
            continue;
        };
        if !budget.take() {
            break;
        }
        let entry = match open_at(Some(dir), &name, libc::O_PATH | libc::O_NOFOLLOW) {
            Ok(fd) => fd,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => continue,
            Err(e) => return Err(e),
        };
        let stat = fstat(&entry)?;
        if stat.st_dev != device {
            continue;
        }
        chown_fd(&entry, &stat, identity)?;
        if !is_dir(&stat) {
            continue;
        }
        if stack.len() >= MAX_WALK_DEPTH {
            too_deep = true;
            continue;
        }
        let sub = open_at(Some(&entry), c".", libc::O_RDONLY | libc::O_DIRECTORY)?;
        let names = crate::beneath::list_dir_names(&sub)?;
        stack.push((sub, names));
    }
    if too_deep {
        runtime_log(format!(
            "{}: entries deeper than {MAX_WALK_DEPTH} keep their owner",
            root.display()
        ));
    }
    Ok(())
}

/// [`grant_traverse`] for a runtime-owned directory sessions bind read-only
/// (a personal home's artifacts): a no-op unless the runtime is root.
pub fn grant_search(data_dir: &Path, target: &Path) -> Result<(), RigError> {
    if !runtime_is_root() {
        return Ok(());
    }
    grant_traverse(data_dir, target).map_err(|e| {
        RigError::new(format!(
            "cannot let sessions reach {}: {e}",
            target.display()
        ))
    })
}

/// Add search (`o+x`) to every directory from `data_dir` down to `target`,
/// through descriptors opened `O_NOFOLLOW` one component at a time. Stops at
/// the first component that is missing, not a directory, or a link. Listing
/// stays closed.
fn grant_traverse(data_dir: &Path, target: &Path) -> std::io::Result<()> {
    let Ok(rest) = target.strip_prefix(data_dir) else {
        return Ok(());
    };
    let flags = libc::O_RDONLY | libc::O_DIRECTORY;
    let mut fd = open_at(None, &c_name(data_dir.as_os_str())?, flags)?;
    add_search(&fd)?;
    for part in rest.components() {
        let Component::Normal(name) = part else {
            return Ok(());
        };
        fd = match open_at(Some(&fd), &c_name(name)?, flags | libc::O_NOFOLLOW) {
            Ok(fd) => fd,
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        add_search(&fd)?;
    }
    Ok(())
}

fn add_search(fd: &OwnedFd) -> std::io::Result<()> {
    let stat = fstat(fd)?;
    let mode = stat.st_mode & 0o7777;
    if mode & 0o001 != 0 {
        return Ok(());
    }
    // SAFETY: fchmod on an open descriptor.
    if unsafe { libc::fchmod(fd.as_raw_fd(), mode | 0o001) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Holders

struct Holder {
    child: std::process::Child,
    /// The pipe the hold reads; dropping it ends the namespace.
    lifeline: Option<std::process::ChildStdin>,
    ns: NsRef,
    identity: Option<Identity>,
    /// What connects the session's network namespace to the outside.
    link: Option<crate::session_net::Link>,
}

impl Holder {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
            && ns_inode(self.ns.pid, "user") == Some(self.ns.user_ino)
            && ns_inode(self.ns.pid, "pid") == Some(self.ns.pid_ino)
            && ns_inode(self.ns.pid, "ipc") == Some(self.ns.ipc_ino)
            && (self.ns.net_ino == 0 || ns_inode(self.ns.pid, "net") == Some(self.ns.net_ino))
    }

    /// Ends the hold. The namespace lasts until its last process has exited.
    fn end(mut self) -> NsRef {
        drop(self.link.take());
        drop(self.lifeline.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ns
    }
}

/// How long the processes left in a session's namespace have to exit once its
/// hold ends: a service may still finish its work.
const END_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether `ns.pid` is still the init of that namespace, and no zombie (whose
/// IPC namespace is gone).
fn init_alive(ns: &NsRef) -> bool {
    ns_inode(ns.pid, "user") == Some(ns.user_ino)
        && ns_inode(ns.pid, "pid") == Some(ns.pid_ino)
        && ns_inode(ns.pid, "ipc") == Some(ns.ipc_ino)
}

/// End `holder` and, after `grace`, SIGKILL its namespace's init. The kernel
/// then kills every process in it, also one that ignores SIGTERM and the end
/// of its stdin. The hold does the same ([`reap_namespace`]) for a runtime
/// that exits; this does not depend on a process the session could kill.
fn end_within(holder: Holder, grace: std::time::Duration) {
    let ns = holder.end();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + grace;
        while init_alive(&ns) {
            if std::time::Instant::now() >= deadline {
                crate::session_processes::sigkill(ns.pid);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
}

/// One session's holder. A start, a stop and everything that asks for the
/// holder take turns on it, so a session never gets two, and whoever asks
/// during a start waits for it.
type Slot = Arc<Mutex<Option<Holder>>>;

/// Every session's slot. This lock is held to look a slot up and never while
/// a holder starts, which takes a tenth of a second and can take ten: a slow
/// start holds up its own session only.
fn slots() -> &'static Mutex<HashMap<String, Slot>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

/// `run` with the session's holder and nobody else at it, adding a slot when
/// the session has none.
fn with_new_slot<T>(session_id: &str, run: impl FnOnce(&mut Option<Holder>) -> T) -> T {
    let slot = slots()
        .lock()
        .expect("session holders")
        .entry(session_id.to_string())
        .or_default()
        .clone();
    in_slot(session_id, slot, run)
}

/// `run` with the session's holder and nobody else at it. `None` when the
/// session has none and none is starting.
fn with_slot<T>(session_id: &str, run: impl FnOnce(&mut Option<Holder>) -> T) -> Option<T> {
    let slot = slots()
        .lock()
        .expect("session holders")
        .get(session_id)
        .cloned()?;
    Some(in_slot(session_id, slot, run))
}

fn in_slot<T>(session_id: &str, slot: Slot, run: impl FnOnce(&mut Option<Holder>) -> T) -> T {
    let (result, empty) = {
        let mut holder = match slot.try_lock() {
            Ok(holder) => holder,
            Err(_) => off_the_workers(|| slot.lock().expect("session holder")),
        };
        let result = run(&mut holder);
        (result, holder.is_none())
    };
    if empty {
        // Only a slot that nobody else has in hand goes: another start would
        // put its holder where no one finds it.
        let mut slots = slots().lock().expect("session holders");
        if Arc::strong_count(&slot) == 2 {
            slots.remove(session_id);
        }
    }
    result
}

/// Run something that blocks. On a worker of the async runtime, the worker's
/// other tasks move to another thread first: with few CPUs, a few sessions
/// starting at once would stop every request otherwise.
fn off_the_workers<T>(run: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(run)
        }
        _ => run(),
    }
}

fn ns_inode(pid: u32, kind: &str) -> Option<u64> {
    std::fs::metadata(format!("/proc/{pid}/ns/{kind}"))
        .ok()
        .map(|meta| meta.ino())
}

/// Whether `bwrap` can join a held namespace (`--userns`, `--pidns`; 0.8+).
fn bwrap_can_join(bwrap: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(known) = cache.lock().expect("bwrap join cache").get(bwrap) {
        return *known;
    }
    let help = std::process::Command::new(bwrap)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let ok = help.contains("--userns ") && help.contains("--pidns ");
    if !ok {
        runtime_log(format!(
            "{bwrap} cannot join a namespace (--userns/--pidns): every session process gets its own PID namespace"
        ));
    }
    cache
        .lock()
        .expect("bwrap join cache")
        .insert(bwrap.to_string(), ok);
    ok
}

/// True when the ELF file at `path` names an interpreter (dynamically linked).
fn is_dynamic(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return true;
    };
    let mut head = vec![0u8; 64];
    if file.read_exact(&mut head).is_err() || &head[..4] != b"\x7fELF" || head[4] != 2 {
        return true;
    }
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let phoff = u64::from_le_bytes(head[0x20..0x28].try_into().unwrap()) as usize;
    let phentsize = u16_at(&head, 0x36);
    let phnum = u16_at(&head, 0x38);
    let mut table = vec![0u8; phentsize * phnum];
    use std::io::Seek as _;
    if file.seek(std::io::SeekFrom::Start(phoff as u64)).is_err()
        || file.read_exact(&mut table).is_err()
    {
        return true;
    }
    (0..phnum).any(|i| {
        let o = i * phentsize;
        u32::from_le_bytes(table[o..o + 4].try_into().unwrap()) == 3 // PT_INTERP
    })
}

/// The argv of a session's holder.
pub fn holder_argv(
    helper: &str,
    bwrap: &str,
    exe: &Path,
    identity: Option<Identity>,
    own_net: bool,
) -> Vec<String> {
    let mut argv = helper_prefix(helper, identity, None, None);
    argv.push(bwrap.to_string());
    if own_net {
        // The session's own network: loopback only until the runtime links
        // it to the outside (`session_net`).
        argv.push("--unshare-net".to_string());
    }
    for flag in [
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        // Not `--die-with-parent`: its PDEATHSIG fires when the spawning
        // *thread* exits, and the runtime spawns from pool threads. The
        // lifeline pipe closes when the runtime dies, which ends the hold.
        "--new-session",
        "--cap-drop",
        "ALL",
        "--info-fd",
        "1",
    ] {
        argv.push(flag.to_string());
    }
    if is_dynamic(exe) {
        // A development build links its loader and libc from the host.
        for dir in ["/nix/store", "/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
            argv.extend(["--ro-bind-try".into(), dir.into(), dir.into()]);
        }
    }
    let exe = exe.to_string_lossy().into_owned();
    argv.extend([
        // bwrap closes the info fd (stdout) before the hold starts, and Rust's
        // startup reopens a closed standard fd on /dev/null or aborts.
        "--dev".into(),
        "/dev".into(),
        // Only the namespace's own processes, for `reap_namespace`.
        "--proc".into(),
        "/proc".into(),
        "--ro-bind".into(),
        exe,
        "/rig-hold".into(),
        "/rig-hold".into(),
        HELPER_ARG.into(),
        "hold".into(),
    ]);
    argv
}

fn helper_prefix(
    helper: &str,
    identity: Option<Identity>,
    ns: Option<NsRef>,
    net: Option<NetRef>,
) -> Vec<String> {
    let mut argv = vec![
        helper.to_string(),
        HELPER_ARG.to_string(),
        "enter".to_string(),
    ];
    if let Some(id) = identity {
        argv.extend([
            "--uid".into(),
            id.uid.to_string(),
            "--gid".into(),
            id.gid.to_string(),
        ]);
    }
    if let Some(ns) = ns {
        argv.extend(["--ns".into(), ns.arg()]);
    }
    if let Some(net) = net {
        argv.extend(["--net".into(), net.arg()]);
    }
    argv.push("--".to_string());
    argv
}

fn spawn_holder(
    session_id: &str,
    helper: &str,
    bwrap: &str,
    identity: Option<Identity>,
) -> Result<Holder, RigError> {
    // The helper is the hold too: `/proc/self/exe` resolves to the runtime.
    let exe = std::fs::canonicalize(helper)
        .map_err(|e| RigError::new(format!("cannot resolve the runtime binary: {e}")))?;
    let own_net = crate::session_net::enabled();
    let argv = holder_argv(helper, bwrap, &exe, identity, own_net);
    let mut child = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .current_dir("/")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| RigError::new(format!("cannot start the session namespace: {e}")))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    // `--info-fd` writes one JSON object; the hold keeps the pipe open after.
    let mut info = Vec::new();
    let mut byte = [0u8; 1];
    let mut depth = 0i32;
    while let Ok(1) = stdout.read(&mut byte) {
        info.push(byte[0]);
        match byte[0] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    drop(stdout);
    let pid = serde_json::from_slice::<serde_json::Value>(&info)
        .ok()
        .and_then(|v| v.get("child-pid").and_then(|p| p.as_u64()))
        .and_then(|p| u32::try_from(p).ok());
    let Some(pid) = pid else {
        let _ = child.kill();
        let _ = child.wait();
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        return Err(RigError::new(format!(
            "the session namespace did not start: {}{}",
            stderr.trim(),
            crate::bwrap::format_bwrap_spawn_hint(&stderr)
        )));
    };
    // bwrap's init enters a second, nested user namespace (the one that maps
    // the sandbox uid) after it reports its PID: the namespaces are final only
    // once the hold runs, which it says on stderr.
    let mut stderr = String::new();
    let mut ready = false;
    if let Some(pipe) = child.stderr.take() {
        let mut lines = std::io::BufReader::new(pipe);
        loop {
            let mut line = String::new();
            match std::io::BufRead::read_line(&mut lines, &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.trim_end() == HOLD_READY => {
                    ready = true;
                    break;
                }
                Ok(_) => stderr.push_str(&line),
            }
        }
    }
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RigError::new(format!(
            "the session namespace did not start: {}",
            stderr.trim()
        )));
    }
    let (Some(user_ino), Some(pid_ino), Some(ipc_ino), Some(net_ino)) = (
        ns_inode(pid, "user"),
        ns_inode(pid, "pid"),
        ns_inode(pid, "ipc"),
        ns_inode(pid, "net"),
    ) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RigError::new("the session namespace exited at once"));
    };
    let ns = NsRef {
        pid,
        user_ino,
        pid_ino,
        ipc_ino,
        net_ino: if own_net { net_ino } else { 0 },
    };
    let link = match ns.net_only() {
        Some(net) => match crate::session_net::Link::attach(net, identity, session_id) {
            Ok(link) => Some(link),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        },
        None => None,
    };
    let lifeline = child.stdin.take();
    Ok(Holder {
        child,
        lifeline,
        ns,
        identity,
        link,
    })
}

/// The session's namespaces, starting its holder when it has none. `None` when
/// processes cannot join one here (no helper, an old bwrap, or a failed start,
/// which is logged): they then get their own PID namespace each. A root
/// runtime errs instead: its sessions never run outside their namespaces,
/// whose network is theirs alone.
pub fn session_namespace(
    session_id: &str,
    bwrap: &str,
    identity: Option<Identity>,
) -> Result<Option<NsRef>, RigError> {
    let required = crate::session_net::enabled();
    let Some(helper) = helper() else {
        if required {
            return Err(RigError::new("a root runtime has no sandbox helper"));
        }
        return Ok(None);
    };
    if !bwrap_can_join(bwrap) {
        if required {
            return Err(RigError::new(
                "this bwrap cannot join a session's namespaces (--userns/--pidns), which a root runtime needs",
            ));
        }
        return Ok(None);
    }
    with_new_slot(session_id, |slot| {
        if let Some(holder) = slot {
            if holder.alive() && holder.identity == identity {
                return Ok(Some(holder.ns));
            }
        }
        if let Some(stale) = slot.take() {
            end_within(stale, END_GRACE);
        }
        match off_the_workers(|| spawn_holder(session_id, &helper, bwrap, identity)) {
            Ok(holder) => {
                let ns = holder.ns;
                *slot = Some(holder);
                Ok(Some(ns))
            }
            Err(err) if required => Err(err),
            Err(err) => {
                runtime_log(format!("session {session_id}: {}", err.message));
                Ok(None)
            }
        }
    })
}

/// The network namespace of `session_id`'s live holder, if it has one of its
/// own. The runtime connects into it ([`crate::session_net::connect`]).
pub fn session_net(session_id: &str) -> Option<NetRef> {
    session_net_owner(session_id).map(|(net, _)| net)
}

/// [`session_net`], with the user the session's holder runs as: the owner of
/// its network, as whom `pasta` and the firewall loader run.
pub fn session_net_owner(session_id: &str) -> Option<(NetRef, Option<Identity>)> {
    with_slot(session_id, |slot| {
        let holder = slot.as_mut()?;
        let net = holder.alive().then(|| holder.ns.net_only()).flatten()?;
        Some((net, holder.identity))
    })
    .flatten()
}

/// End the session's namespace: every process still in it after a grace
/// period is killed.
pub fn stop_session_namespace(session_id: &str) {
    stop_session_namespace_within(session_id, END_GRACE);
}

/// [`stop_session_namespace`] with a grace period of its own.
pub fn stop_session_namespace_within(session_id: &str, grace: std::time::Duration) {
    // The next start grants them again (`session_net::grant_session_rules`).
    crate::session_net::forget_session_rules(session_id);
    if let Some(holder) = with_slot(session_id, Option::take).flatten() {
        end_within(holder, grace);
    }
}

/// Whether the session has a live holder (tests, diagnostics).
pub fn has_session_namespace(session_id: &str) -> bool {
    with_slot(session_id, |slot| slot.as_mut().is_some_and(Holder::alive)).unwrap_or(false)
}

/// Prefix `bwrap_argv` with the helper: drop to `identity`, join `ns`.
/// Without a helper the argv is returned unchanged.
/// Refused when there is an identity to drop to and no helper to drop: a root
/// runtime never starts bwrap as root.
pub fn wrap(
    bwrap_argv: Vec<String>,
    identity: Option<Identity>,
    ns: Option<NsRef>,
) -> Result<Vec<String>, RigError> {
    wrap_net(bwrap_argv, identity, ns, None)
}

/// [`wrap`], joining the network namespace `net` only (a process that must
/// reach the session's network without seeing its processes).
pub fn wrap_net(
    bwrap_argv: Vec<String>,
    identity: Option<Identity>,
    ns: Option<NsRef>,
    net: Option<NetRef>,
) -> Result<Vec<String>, RigError> {
    let Some(helper) = helper() else {
        if identity.is_some() || runtime_is_root() {
            return Err(RigError::new(
                "a root runtime starts session processes only through its sandbox helper, and it has none",
            ));
        }
        return Ok(bwrap_argv);
    };
    if identity.is_none() && ns.is_none() && net.is_none() {
        return Ok(bwrap_argv);
    }
    let mut argv = helper_prefix(&helper, identity, ns, net);
    argv.extend(bwrap_argv);
    Ok(argv)
}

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

enum Never {}

/// `net-exec PID:INO [--uid U --gid G] [--join-net] -- argv`: run `argv`
/// (the session's `pasta`, or its firewall loader) as the root of the
/// namespaces the session's holder made: the user namespace that owns its
/// network. The helper drops to the session user, which owns that namespace,
/// and joins it, so `argv` holds every capability over the session's network
/// and none over the pod's. A real root `pasta` would drop to `nobody`, which
/// may not open the namespace; and nothing here stays root in the pod.
/// `--join-net` enters the session's network too (the firewall loader);
/// without it `argv` stays in the pod's (`pasta`, which carries the traffic
/// through sockets there). Only the runtime starts it.
fn net_exec(args: &[String]) -> Result<Never, String> {
    use std::os::unix::process::CommandExt as _;
    let parsed = parse_net_exec(args)?;
    let netns = parsed
        .net
        .open()
        .map_err(|e| format!("cannot open the session's network: {e}"))?;
    let owner = ns_ioctl(netns.as_raw_fd(), NS_GET_USERNS)?;
    set_cloexec(owner);
    let mut owner_uid: libc::uid_t = 0;
    // SAFETY: NS_GET_OWNER_UID writes one uid_t through the pointer.
    if unsafe { libc::ioctl(owner, NS_GET_OWNER_UID as _, &mut owner_uid) } != 0 {
        return Err(format!(
            "cannot read the owner of the session's network: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: plain getter.
    let want = parsed
        .identity
        .map_or_else(|| unsafe { libc::geteuid() }, |id| id.uid);
    if owner_uid != want {
        return Err(format!(
            "the session's network belongs to uid {owner_uid}, not {want}"
        ));
    }
    if let Some(id) = parsed.identity {
        drop_to(id)?;
    }
    // The owner rule: a process whose user owns a namespace, in its parent,
    // has every capability in it. Joining needs exactly that.
    // SAFETY: setns on namespace descriptors this process owns.
    if unsafe { libc::setns(owner, libc::CLONE_NEWUSER) } != 0 {
        return Err(format!(
            "cannot join the session's user namespace: {}",
            std::io::Error::last_os_error()
        ));
    }
    if parsed.join_net && unsafe { libc::setns(netns.as_raw_fd(), libc::CLONE_NEWNET) } != 0 {
        return Err(format!(
            "cannot enter the session's network: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `owner` is owned here and not used again.
    unsafe {
        libc::close(owner);
    }
    drop(netns);
    let command = &parsed.command;
    let err = std::process::Command::new(&command[0])
        .args(&command[1..])
        .exec();
    Err(format!("cannot run {}: {err}", command[0]))
}

#[derive(Debug, PartialEq, Eq)]
struct NetExec {
    net: NetRef,
    identity: Option<Identity>,
    join_net: bool,
    command: Vec<String>,
}

fn parse_net_exec(args: &[String]) -> Result<NetExec, String> {
    const USAGE: &str = "net-exec PID:INO [--uid U --gid G] [--join-net] -- argv";
    let net = args
        .first()
        .and_then(|target| NetRef::parse(target))
        .ok_or(USAGE)?;
    let (mut uid, mut gid, mut join_net) = (None, None, false);
    let mut i = 1;
    loop {
        let value = |i: usize| -> Result<u32, String> {
            args.get(i + 1)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| format!("{} needs a number", args[i]))
        };
        match args.get(i).map(String::as_str) {
            Some("--uid") => uid = Some(value(i)?),
            Some("--gid") => gid = Some(value(i)?),
            Some("--join-net") => {
                join_net = true;
                i += 1;
                continue;
            }
            Some("--") => break,
            Some(other) => return Err(format!("unknown option {other}")),
            None => return Err(USAGE.into()),
        }
        i += 2;
    }
    let identity = match (uid, gid) {
        (Some(uid), Some(gid)) => Some(Identity { uid, gid }),
        (None, None) => None,
        _ => return Err("--uid and --gid go together".into()),
    };
    let command = args[i + 1..].to_vec();
    if command.is_empty() {
        return Err("no command".into());
    }
    Ok(NetExec {
        net,
        identity,
        join_net,
        command,
    })
}

/// The helper's argv that runs `command` as the root of the session's network
/// (`net-exec`): `identity` is the session user the holder runs as.
pub fn net_exec_argv(
    helper: &str,
    net: NetRef,
    identity: Option<Identity>,
    join_net: bool,
) -> Vec<String> {
    let mut argv = vec![
        helper.to_string(),
        HELPER_ARG.to_string(),
        "net-exec".to_string(),
        net.arg(),
    ];
    if let Some(id) = identity {
        argv.extend([
            "--uid".into(),
            id.uid.to_string(),
            "--gid".into(),
            id.gid.to_string(),
        ]);
    }
    if join_net {
        argv.push("--join-net".into());
    }
    argv.push("--".into());
    argv
}

fn enter(args: &[String]) -> Result<Never, String> {
    use std::os::unix::process::CommandExt as _;
    let mut identity: Option<Identity> = None;
    let mut ns: Option<NsRef> = None;
    let mut net: Option<NetRef> = None;
    let mut uid: Option<u32> = None;
    let mut gid: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        let value = || {
            args.get(i + 1)
                .ok_or_else(|| format!("{} needs a value", args[i]))
        };
        match args[i].as_str() {
            "--uid" => uid = Some(value()?.parse().map_err(|_| "bad --uid")?),
            "--gid" => gid = Some(value()?.parse().map_err(|_| "bad --gid")?),
            "--ns" => ns = Some(NsRef::parse(value()?).ok_or("bad --ns")?),
            "--net" => net = Some(NetRef::parse(value()?).ok_or("bad --net")?),
            "--" => {
                i += 1;
                break;
            }
            other => return Err(format!("unknown option {other}")),
        }
        i += 2;
    }
    if let (Some(uid), Some(gid)) = (uid, gid) {
        identity = Some(Identity { uid, gid });
    }
    let mut command: Vec<String> = args[i..].to_vec();
    if command.is_empty() {
        return Err("no command".into());
    }
    // Resolve the program while the runtime's permissions still apply: the
    // session user may not traverse the directory it is linked from.
    if command[0].contains('/') {
        if let Ok(real) = std::fs::canonicalize(&command[0]) {
            command[0] = real.to_string_lossy().into_owned();
        }
    }
    if let Some(ns) = ns {
        // The holder's bwrap made two user namespaces: the outer one owns the
        // PID namespace (and maps the runtime's user to 0 for the setup), the
        // nested one maps the session user to itself. Join the outer to enter
        // the PID namespace and build the mounts, then switch to the nested
        // one (`--userns2`), so the command is the session user and not 0.
        let pid = open_ns(ns.pid, "pid", ns.pid_ino)?;
        let user = open_ns(ns.pid, "user", ns.user_ino)?;
        let owner = ns_ioctl(pid, NS_GET_USERNS)?;
        let parent = ns_ioctl(user, NS_GET_PARENT)?;
        if fd_inode(owner)? != fd_inode(parent)? {
            return Err("the session's user namespaces do not nest".into());
        }
        // SAFETY: `parent` is a descriptor this process owns and no longer needs.
        unsafe {
            libc::close(parent);
        }
        command.splice(
            1..1,
            [
                "--userns".to_string(),
                owner.to_string(),
                "--userns2".to_string(),
                user.to_string(),
                "--pidns".to_string(),
                pid.to_string(),
            ],
        );
    }
    if let Some(ns) = ns {
        // The session's SysV IPC namespace. Joining needs CAP_SYS_ADMIN here
        // and where it is owned, so only a root helper can, before it drops
        // root. When it cannot, the process gets one of its own: never the
        // runtime's, which every other session would share.
        if !(runtime_is_root() && join_ipc(ns).is_ok()) {
            command.insert(1, "--unshare-ipc".to_string());
        }
    }
    // The session's network, joined before root is dropped (it needs
    // CAP_SYS_ADMIN). Never the runtime's in its place: a failure ends here.
    if let Some(net) = net.or_else(|| ns.and_then(|ns| ns.net_only())) {
        net.enter()
            .map_err(|e| format!("cannot join the session's network: {e}"))?;
    }
    if let Some(id) = identity {
        drop_to(id)?;
    }
    let mut exec = std::process::Command::new(&command[0]);
    // bwrap stays in the sandbox as a process the session can read; it gets
    // nothing of the runtime's environment. Keeping it is a debugging aid for
    // a runtime that is not root, never for one that is.
    if identity.is_some() || rig_core::core::env::var("RIG_BWRAP_KEEP_ENV").as_deref() != Ok("1") {
        exec.env_clear();
    }
    let err = exec.args(&command[1..]).exec();
    Err(format!("cannot run {}: {err}", command[0]))
}

/// Open `/proc/<pid>/ns/<kind>` without close-on-exec, checking it is still
/// the namespace the holder created and not a reused PID's.
fn open_ns(pid: u32, kind: &str, ino: u64) -> Result<i32, String> {
    use std::os::fd::IntoRawFd as _;
    let path = format!("/proc/{pid}/ns/{kind}");
    let file = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{path}: {e}"))?;
    if meta.ino() != ino {
        return Err(format!("{path} is not the session's namespace any more"));
    }
    let fd = file.into_raw_fd();
    // SAFETY: fd is a valid descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
    }
    Ok(fd)
}

/// Enter the holder's IPC namespace. The descriptor is closed again, so the
/// command never holds it.
fn join_ipc(ns: NsRef) -> Result<(), String> {
    use std::os::fd::IntoRawFd as _;
    let path = format!("/proc/{}/ns/ipc", ns.pid);
    let file = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("{path}: {e}"))?;
    if meta.ino() != ns.ipc_ino {
        return Err(format!("{path} is not the session's namespace any more"));
    }
    let fd = file.into_raw_fd();
    // SAFETY: setns on a namespace descriptor this process owns, then close.
    let joined = unsafe { libc::setns(fd, libc::CLONE_NEWIPC) };
    let err = std::io::Error::last_os_error();
    // SAFETY: `fd` is owned here and not used again.
    unsafe {
        libc::close(fd);
    }
    if joined != 0 {
        return Err(format!("setns ipc: {err}"));
    }
    Ok(())
}

/// `NS_GET_USERNS`: the user namespace that owns a namespace.
const NS_GET_USERNS: libc::c_ulong = 0xb701;
/// `NS_GET_PARENT`: a user namespace's parent.
const NS_GET_PARENT: libc::c_ulong = 0xb702;
/// `NS_GET_OWNER_UID`: the user that owns a user namespace, as seen here.
const NS_GET_OWNER_UID: libc::c_ulong = 0xb704;

fn set_cloexec(fd: i32) {
    // SAFETY: fcntl on a descriptor this process owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
    }
}

/// A namespace ioctl that answers a new descriptor, inherited across exec.
fn ns_ioctl(fd: i32, request: libc::c_ulong) -> Result<i32, String> {
    // SAFETY: `fd` is a namespace descriptor; the ioctl takes no argument.
    let got = unsafe { libc::ioctl(fd, request as _) };
    if got < 0 {
        return Err(format!(
            "namespace ioctl {request:#x}: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `got` is a descriptor the kernel just returned to this process.
    unsafe {
        let flags = libc::fcntl(got, libc::F_GETFD);
        libc::fcntl(got, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
    }
    Ok(got)
}

fn fd_inode(fd: i32) -> Result<u64, String> {
    // SAFETY: fstat on a descriptor this process owns, into a zeroed struct.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut stat) != 0 {
            return Err(format!("fstat: {}", std::io::Error::last_os_error()));
        }
        Ok(stat.st_ino)
    }
}

fn drop_to(id: Identity) -> Result<(), String> {
    // SAFETY: plain libc calls; their results are checked.
    unsafe {
        if libc::geteuid() == 0 && libc::setgroups(0, std::ptr::null()) != 0 {
            return Err(format!("setgroups: {}", std::io::Error::last_os_error()));
        }
        if libc::setgid(id.gid) != 0 {
            return Err(format!(
                "setgid {}: {}",
                id.gid,
                std::io::Error::last_os_error()
            ));
        }
        if libc::setuid(id.uid) != 0 {
            return Err(format!(
                "setuid {}: {}",
                id.uid,
                std::io::Error::last_os_error()
            ));
        }
        if libc::getuid() != id.uid
            || libc::geteuid() != id.uid
            || libc::getgid() != id.gid
            || libc::getegid() != id.gid
            || (id.uid != 0 && libc::setuid(0) == 0)
        {
            return Err("could not drop root".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_exec_argv_round_trips() {
        let net = NetRef { pid: 42, ino: 7 };
        let id = Identity {
            uid: 1_073_741_900,
            gid: 1_073_741_900,
        };
        for (identity, join_net) in [(Some(id), true), (Some(id), false), (None, false)] {
            let mut argv = net_exec_argv("/rig", net, identity, join_net);
            assert_eq!(argv[1..3], [HELPER_ARG.to_string(), "net-exec".into()]);
            argv.extend(["/bin/nft".into(), "-f".into(), "-".into()]);
            assert_eq!(
                parse_net_exec(&argv[3..]),
                Ok(NetExec {
                    net,
                    identity,
                    join_net,
                    command: vec!["/bin/nft".into(), "-f".into(), "-".into()],
                })
            );
        }
    }

    #[test]
    fn net_exec_refuses_half_an_identity_and_no_command() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert!(parse_net_exec(&args(&["42:7", "--uid", "5", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--gid", "5", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--uid", "x", "--gid", "5", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42", "--", "nft"])).is_err());
        assert!(parse_net_exec(&args(&["42:7", "--bogus", "--", "nft"])).is_err());
    }

    #[test]
    fn ns_refs_round_trip_and_reject_garbage() {
        let ns = NsRef {
            pid: 42,
            user_ino: 4026531837,
            pid_ino: 4026531836,
            ipc_ino: 4026531839,
            net_ino: 4026531840,
        };
        assert_eq!(NsRef::parse(&ns.arg()), Some(ns));
        for bad in [
            "",
            "1:2:3:4",
            "a:b:c:d:e",
            "1:2:3:4:5x",
            "99999999999:1:1:1:1",
        ] {
            assert_eq!(NsRef::parse(bad), None, "{bad}");
        }
        assert_eq!(
            ns.net_only(),
            Some(NetRef {
                pid: 42,
                ino: 4026531840
            })
        );
        assert_eq!(NsRef { net_ino: 0, ..ns }.net_only(), None);
        let net = NetRef { pid: 7, ino: 9 };
        assert_eq!(NetRef::parse(&net.arg()), Some(net));
        assert_eq!(NetRef::parse("7"), None);
    }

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

    #[test]
    fn the_holder_binds_only_the_runtime_binary_when_it_is_static() {
        let dir = tempfile::tempdir().unwrap();
        // A minimal static ELF64 header: no program headers, so no PT_INTERP.
        let mut elf = vec![0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        let exe = dir.path().join("rig-runtime");
        std::fs::write(&exe, &elf).unwrap();
        assert!(!is_dynamic(&exe));
        let argv = holder_argv(
            "/proc/self/exe",
            "/bin/bwrap",
            &exe,
            Some(Identity { uid: 7, gid: 8 }),
            false,
        );
        let joined = argv.join(" ");
        assert!(
            joined.starts_with("/proc/self/exe __rig-sandbox enter --uid 7 --gid 8 -- /bin/bwrap --unshare-user --unshare-pid --unshare-ipc --new-session --cap-drop ALL --info-fd 1 "),
            "{joined}"
        );
        assert!(!joined.contains("/nix/store"), "{joined}");
        assert!(joined.ends_with(&format!(
            "--dev /dev --proc /proc --ro-bind {} /rig-hold /rig-hold __rig-sandbox hold",
            exe.display()
        )));
        let own = holder_argv("/proc/self/exe", "/bin/bwrap", &exe, None, true).join(" ");
        assert!(
            own.contains("/bin/bwrap --unshare-net --unshare-user"),
            "{own}"
        );
        // A privileged process joins the network only.
        let net = NetRef { pid: 5, ino: 6 };
        let prefix = helper_prefix("/h", Some(Identity { uid: 7, gid: 8 }), None, Some(net));
        assert_eq!(
            prefix.join(" "),
            "/h __rig-sandbox enter --uid 7 --gid 8 --net 5:6 --"
        );
        // The test binary itself is dynamic on every dev host.
        assert!(is_dynamic(
            &std::fs::canonicalize("/proc/self/exe").unwrap()
        ));
    }

    #[test]
    fn chown_tree_never_follows_a_link_out() {
        if !runtime_is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::write(&outside, "runtime").unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("a/b")).unwrap();
        std::fs::write(home.join("a/b/f"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, home.join("link")).unwrap();
        std::fs::hard_link(&outside, home.join("hard")).unwrap();
        let id = Identity {
            uid: 12345,
            gid: 12345,
        };
        chown_tree(dir.path(), &home, id).unwrap();
        assert_eq!(std::fs::metadata(home.join("a/b/f")).unwrap().uid(), 12345);
        assert_eq!(
            std::fs::symlink_metadata(home.join("link")).unwrap().uid(),
            12345
        );
        assert_eq!(
            std::fs::metadata(&outside).unwrap().uid(),
            0,
            "not via a link"
        );
    }

    /// A group of the caller's other than its primary one, so the walk can
    /// change something without root.
    fn other_group() -> Option<u32> {
        // SAFETY: getgroups into a buffer of the size it reports.
        let groups = unsafe {
            let n = libc::getgroups(0, std::ptr::null_mut());
            let mut buf = vec![0 as libc::gid_t; n.max(0) as usize];
            let n = libc::getgroups(n, buf.as_mut_ptr());
            buf.truncate(n.max(0) as usize);
            buf
        };
        // SAFETY: getegid has no preconditions.
        let primary = unsafe { libc::getegid() };
        groups.into_iter().find(|g| *g != primary && *g != 0)
    }

    #[test]
    fn the_ownership_walk_stops_at_its_budget() {
        let Some(gid) = other_group() else { return };
        // SAFETY: geteuid has no preconditions.
        let id = Identity {
            uid: unsafe { libc::geteuid() },
            gid,
        };
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        for i in 0..50 {
            std::fs::write(home.join(format!("f{i}")), "x").unwrap();
        }
        let mut budget = WalkBudget::new(10, std::time::Duration::from_secs(60));
        chown_tree_within(dir.path(), &home, id, &mut budget).unwrap();
        assert!(budget.spent);
        let owned = (0..50)
            .filter(|i| std::fs::metadata(home.join(format!("f{i}"))).unwrap().gid() == gid)
            .count();
        assert_eq!(owned, 9, "the root and nine entries");
        let mut late = WalkBudget::new(10, std::time::Duration::ZERO);
        assert!(!late.take() && late.spent);
    }

    #[test]
    fn chown_tree_survives_a_concurrent_link_swap() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let Some(gid) = other_group() else { return };
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let id = Identity { uid, gid };
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("deep/secret"), "x").unwrap();
        let outside_gid = || {
            [
                std::fs::metadata(&outside).unwrap().gid(),
                std::fs::metadata(outside.join("deep")).unwrap().gid(),
                std::fs::metadata(outside.join("deep/secret"))
                    .unwrap()
                    .gid(),
            ]
        };
        let before = outside_gid();
        assert!(before.iter().all(|g| *g != gid));
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        for i in 0..20 {
            std::fs::create_dir_all(home.join(format!("d{i}/deep"))).unwrap();
            std::fs::write(home.join(format!("d{i}/deep/f")), "x").unwrap();
        }
        // The swapper keeps exchanging `home/x`, a directory, with a link to
        // `outside` (one atomic rename), as a session process could while the
        // walk runs: every look at `x` may find either.
        std::fs::create_dir_all(home.join("x/deep")).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("y")).unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let swapper = {
            let stop = stop.clone();
            let x = c_name(home.join("x").as_os_str()).unwrap();
            let y = c_name(home.join("y").as_os_str()).unwrap();
            std::thread::spawn(move || {
                let mut swaps = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    // SAFETY: renameat2(RENAME_EXCHANGE) on two NUL-terminated paths.
                    let got = unsafe {
                        libc::syscall(
                            libc::SYS_renameat2,
                            libc::AT_FDCWD,
                            x.as_ptr(),
                            libc::AT_FDCWD,
                            y.as_ptr(),
                            libc::RENAME_EXCHANGE,
                        )
                    };
                    assert_eq!(got, 0, "{}", std::io::Error::last_os_error());
                    swaps += 1;
                }
                swaps
            })
        };
        for _ in 0..2000 {
            let _ = chown_tree(dir.path(), &home, id);
        }
        stop.store(true, Ordering::Relaxed);
        assert!(swapper.join().unwrap() > 1000, "the swapper ran");
        assert_eq!(outside_gid(), before, "nothing outside the tree changed");
        assert_eq!(
            std::fs::metadata(home.join("d3/deep/f")).unwrap().gid(),
            gid,
            "the tree itself was handed over"
        );
    }

    #[test]
    fn grant_traverse_adds_search_only_inside_the_data_dir() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let session = data.join("sessions/s1");
        std::fs::create_dir_all(&session).unwrap();
        for d in [&data, &data.join("sessions"), &session] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        grant_traverse(&data, &session).unwrap();
        for d in [&data, &data.join("sessions"), &session] {
            assert_eq!(
                std::fs::metadata(d).unwrap().permissions().mode() & 0o777,
                0o701
            );
        }
        assert_eq!(
            std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700,
            "above the data dir is left alone"
        );
        // A path outside the data dir is ignored.
        grant_traverse(&data, Path::new("/nix/store")).unwrap();
        // A link on the way is not followed.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("in")).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, session.join("link")).unwrap();
        grant_traverse(&data, &session.join("link/in")).unwrap();
        assert_eq!(
            std::fs::metadata(&elsewhere).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    /// A holder of a process that is no namespace: enough for whoever starts,
    /// finds and ends one.
    fn stand_in_holder() -> Holder {
        let mut child = std::process::Command::new("sleep")
            .arg("600")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let ino = |kind| ns_inode(pid, kind).expect("namespace");
        Holder {
            lifeline: child.stdin.take(),
            ns: NsRef {
                pid,
                user_ino: ino("user"),
                pid_ino: ino("pid"),
                ipc_ino: ino("ipc"),
                net_ino: ino("net"),
            },
            child,
            identity: None,
            link: None,
        }
    }

    /// Start `id`'s holder on a thread of its own and keep the start going
    /// until the returned sender says so.
    fn start_slowly(
        id: &'static str,
    ) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (finish, finished) = std::sync::mpsc::channel::<()>();
        let (begun, begins) = std::sync::mpsc::channel();
        let start = std::thread::spawn(move || {
            with_new_slot(id, |slot| {
                begun.send(()).unwrap();
                // Not for ever: a test that fails must also end.
                let _ = finished.recv_timeout(SOON);
                *slot = Some(stand_in_holder());
            })
        });
        begins.recv().unwrap();
        (finish, start)
    }

    fn has_slot(id: &str) -> bool {
        slots().lock().unwrap().contains_key(id)
    }

    const SOON: std::time::Duration = std::time::Duration::from_secs(20);
    const A_WHILE: std::time::Duration = std::time::Duration::from_millis(200);

    #[test]
    fn a_session_that_is_starting_holds_up_no_other() {
        let (finish, start) = start_slowly("slow-start");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            with_new_slot("quick-start", |slot| *slot = Some(stand_in_holder()));
            let found = session_net("quick-start").is_some();
            stop_session_namespace("quick-start");
            tx.send((found, has_session_namespace("quick-start")))
                .unwrap();
        });
        let other = rx.recv_timeout(SOON / 2);
        let _ = finish.send(());
        start.join().unwrap();
        stop_session_namespace("slow-start");
        assert_eq!(other, Ok((true, false)));
    }

    #[test]
    fn whoever_asks_during_a_start_waits_for_its_holder() {
        let (finish, start) = start_slowly("asked-early");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(session_net("asked-early").is_some()).unwrap());
        assert!(rx.recv_timeout(A_WHILE).is_err(), "answered too early");
        finish.send(()).unwrap();
        start.join().unwrap();
        assert_eq!(rx.recv_timeout(SOON), Ok(true));
        stop_session_namespace("asked-early");
    }

    #[test]
    fn a_stop_during_a_start_ends_what_the_start_made() {
        let (finish, start) = start_slowly("stopped-early");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            stop_session_namespace("stopped-early");
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(A_WHILE).is_err(), "stopped too early");
        finish.send(()).unwrap();
        start.join().unwrap();
        rx.recv_timeout(SOON).unwrap();
        assert!(!has_session_namespace("stopped-early"));
        assert!(!has_slot("stopped-early"), "nothing is left of it");
    }

    #[test]
    fn a_slot_somebody_waits_for_stays_when_its_holder_goes() {
        with_new_slot("handed-over", |slot| *slot = Some(stand_in_holder()));
        let waiting = slots().lock().unwrap()["handed-over"].clone();
        stop_session_namespace("handed-over");
        // The next start already has the slot in hand: what it puts there
        // must be found.
        in_slot("handed-over", waiting, |slot| {
            *slot = Some(stand_in_holder())
        });
        assert!(has_session_namespace("handed-over"));
        stop_session_namespace("handed-over");
        assert!(!has_slot("handed-over"));
    }

    #[test]
    fn asking_for_a_session_that_never_started_leaves_nothing() {
        assert!(session_net("never-started").is_none());
        assert!(!has_session_namespace("never-started"));
        stop_session_namespace("never-started");
        assert!(!has_slot("never-started"));
        with_new_slot("failed-start", |slot| assert!(slot.is_none()));
        assert!(!has_slot("failed-start"));
    }

    /// One worker, as on a small server: a start and everything that waits
    /// for it must leave it to the other tasks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_start_leaves_the_async_workers_to_others() {
        let (finish, start) = start_slowly("off-worker");
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let began = std::time::Instant::now();
        let waits = tokio::spawn(async { session_net("off-worker").is_some() });
        let starts = tokio::spawn(async move { off_the_workers(|| ended.recv_timeout(SOON)) });
        // Both are at it by now, unless the first keeps the only worker.
        std::thread::sleep(A_WHILE);
        tokio::spawn(async {}).await.unwrap();
        let other = began.elapsed();
        let _ = finish.send(());
        let _ = end.send(());
        start.join().unwrap();
        assert!(other < SOON / 2, "another task waited {other:?}");
        assert!(waits.await.unwrap());
        assert!(starts.await.unwrap().is_ok());
        stop_session_namespace("off-worker");
    }
}
