//! The session view of a personal home: the workdirs of the sessions its owner
//! reaches, live, at [`GUEST_SESSIONS`].
//!
//! Every process of a home has a mount namespace of its own, made when it
//! started, so a session that appears later has to reach it by mount
//! propagation. [`Views::prepare`] mounts a small tmpfs at
//! `$RIG_DATA_DIR/views` and makes it shared. Each home has one directory
//! there, bound into all its processes, and each session one mount below it.
//! bwrap makes what it binds a slave, so mounts travel into the home and
//! nothing travels back.
//!
//! The mount of a workdir is idmapped: the session's uid on disk shows as the
//! home's uid in the home and what the home writes is the session's on disk.
//! Every other owner shows as the overflow uid. Set-id bits and devices do not
//! work through it.
//!
//! It needs a runtime that is root, and a kernel and filesystem with idmapped
//! mounts. Elsewhere a home has no session view.

use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
use std::io::{Error, Read as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;

use crate::session_ns::{self, Identity};

/// Where a home that declares a session view sees it.
pub const GUEST_SESSIONS: &str = "/home/agent/sessions";
/// The name of [`GUEST_SESSIONS`] in the home on disk.
pub const HOME_ENTRY: &str = "sessions";

/// The helper mode that holds a new user namespace ([`hold_userns`]).
pub(crate) const HOLD_MODE: &str = "userns";

/// One session's workdir as a home sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// The workdir on the host, below the data dir.
    pub workdir: PathBuf,
    /// Its owner on disk.
    pub owner: Identity,
}

struct HomeViews {
    /// When a process last entered with the view.
    opened: Mutex<Instant>,
    /// Held while [`Views::sync`] mounts, which starts helper processes.
    mounted: Mutex<BTreeMap<String, View>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The runtime's session views.
pub struct Views {
    data_dir: PathBuf,
    /// Never held while anything slow runs: every entry into a home takes it.
    homes: Mutex<HashMap<String, Arc<HomeViews>>>,
}

impl Views {
    fn dir(&self) -> PathBuf {
        self.data_dir.join("views")
    }

    fn home_dir(&self, home: &str) -> PathBuf {
        self.dir().join(home)
    }

    /// Mount the views directory. Call once at startup. `Ok(None)` on a
    /// runtime that is not root.
    pub fn prepare(data_dir: &Path) -> Result<Option<Self>, RigError> {
        if !session_ns::runtime_is_root() {
            return Ok(None);
        }
        let views = Self {
            data_dir: data_dir.to_path_buf(),
            homes: Mutex::default(),
        };
        let dir = views.dir();
        let err =
            |what: &str, e: Error| RigError::new(format!("cannot {what} {}: {e}", dir.display()));
        std::fs::create_dir_all(&dir).map_err(|e| err("create", e))?;
        // A runtime that died in this mount namespace left its own behind.
        while unmount(&dir).is_ok() {}
        let target = c_path(&dir).map_err(|e| err("mount", e))?;
        // SAFETY: every pointer is a NUL-terminated string that outlives the
        // calls.
        let mounted = unsafe {
            libc::mount(
                c"rig-views".as_ptr(),
                target.as_ptr(),
                c"tmpfs".as_ptr(),
                libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
                c"mode=0711,size=4m".as_ptr().cast(),
            ) == 0
                && libc::mount(
                    std::ptr::null(),
                    target.as_ptr(),
                    std::ptr::null(),
                    libc::MS_SHARED,
                    std::ptr::null(),
                ) == 0
        };
        if !mounted {
            return Err(err("mount", Error::last_os_error()));
        }
        session_ns::grant_search(data_dir, &dir)?;
        Ok(Some(views))
    }

    /// The directory to bind at [`GUEST_SESSIONS`] in a process of `home`.
    /// [`Self::sync`] fills it, also while the process runs.
    pub fn open(&self, home: &str) -> Result<PathBuf, RigError> {
        let mut homes = locked(&self.homes);
        let dir = self.home_dir(home);
        if let Some(state) = homes.get(home) {
            *locked(&state.opened) = Instant::now();
            return Ok(dir);
        }
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(RigError::new(format!(
                    "cannot create {}: {e}",
                    dir.display()
                )))
            }
            _ => {}
        }
        homes.insert(
            home.to_string(),
            Arc::new(HomeViews {
                opened: Mutex::new(Instant::now()),
                mounted: Mutex::default(),
            }),
        );
        Ok(dir)
    }

    /// Make the open view of `home` show exactly `wanted`, by name. A workdir
    /// that cannot be mounted or unmounted is logged and does not stop the
    /// others; it is tried again on the next call. Starts one short process per new workdir: not for an async
    /// worker.
    pub fn sync(&self, home: &str, seen_as: Identity, wanted: &BTreeMap<String, View>) {
        let Some(state) = locked(&self.homes).get(home).cloned() else {
            return;
        };
        let dir = self.home_dir(home);
        let mut mounted = locked(&state.mounted);
        let gone: Vec<String> = mounted
            .iter()
            .filter(|(name, view)| wanted.get(*name) != Some(view))
            .map(|(name, _)| name.clone())
            .collect();
        for name in gone {
            match remove(&dir.join(&name)) {
                Ok(()) => {
                    mounted.remove(&name);
                }
                Err(e) => crate::log::runtime_log(format!(
                    "home {home}: cannot unmount the workdir of session {name}: {e}"
                )),
            }
        }
        for (name, view) in wanted {
            if mounted.contains_key(name) || !is_entry_name(name) {
                continue;
            }
            let added = (|| -> std::io::Result<()> {
                let source = session_ns::open_beneath(&self.data_dir, &view.workdir)?;
                add(&source, &id_map(view.owner, seen_as)?, &dir.join(name))
            })();
            match added {
                Ok(()) => {
                    mounted.insert(name.clone(), view.clone());
                }
                Err(e) => crate::log::runtime_log(format!(
                    "home {home}: cannot show the workdir of session {name}: {e}"
                )),
            }
        }
    }

    /// The homes with an open view, and how long ago a process last entered.
    pub fn open_homes(&self) -> Vec<(String, Duration)> {
        locked(&self.homes)
            .iter()
            .map(|(home, state)| (home.clone(), locked(&state.opened).elapsed()))
            .collect()
    }

    /// Take `home`'s view down.
    pub fn close(&self, home: &str) {
        // Held to the end: an entry that opens the view meanwhile would get a
        // directory that is about to go.
        let mut homes = locked(&self.homes);
        let Some(state) = homes.remove(home) else {
            return;
        };
        let dir = self.home_dir(home);
        for name in locked(&state.mounted).keys() {
            if let Err(e) = remove(&dir.join(name)) {
                crate::log::runtime_log(format!("home {home}: cannot unmount {name}: {e}"));
            }
        }
        let _ = std::fs::remove_dir(&dir);
    }
}

/// Whether `name` can be one entry of the view. Session names are free text.
pub fn is_entry_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c != '/' && c != '\\' && !c.is_control() && !c.is_whitespace())
}

fn c_path(path: &Path) -> std::io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

fn unmount(path: &Path) -> std::io::Result<()> {
    let target = c_path(path)?;
    // SAFETY: a NUL-terminated path.
    if unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH | libc::UMOUNT_NOFOLLOW) } != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Unmount one view and remove its mount point. No path in the home leads to
/// the workdir afterwards, but a process that has its working directory or an
/// open directory in it keeps the whole workdir until it ends or leaves.
fn remove(target: &Path) -> std::io::Result<()> {
    match unmount(target) {
        // Not a mount point: the last call got no further than the unmount.
        Err(e) if e.raw_os_error() != Some(libc::EINVAL) => return Err(e),
        _ => {}
    }
    std::fs::remove_dir(target)
}

// The new mount API, whose calls libc does not wrap. The numbers are the same
// on every architecture rig builds for.
const SYS_OPEN_TREE: libc::c_long = 428;
const SYS_MOVE_MOUNT: libc::c_long = 429;
const SYS_MOUNT_SETATTR: libc::c_long = 442;
const OPEN_TREE_CLONE: libc::c_int = 1;
const MOVE_MOUNT_F_EMPTY_PATH: libc::c_int = 4;
const MOUNT_ATTR_NOSUID: u64 = 0x2;
const MOUNT_ATTR_NODEV: u64 = 0x4;
const MOUNT_ATTR_IDMAP: u64 = 0x10_0000;

#[repr(C)]
struct MountAttr {
    attr_set: u64,
    attr_clr: u64,
    propagation: u64,
    userns_fd: u64,
}

fn check(result: libc::c_long, call: &str) -> std::io::Result<libc::c_int> {
    if result < 0 {
        let e = Error::last_os_error();
        return Err(Error::new(e.kind(), format!("{call}: {e}")));
    }
    Ok(result as libc::c_int)
}

/// Mount the directory `source` at `target`, its owners translated by the
/// user namespace `map`.
fn add(source: &OwnedFd, map: &OwnedFd, target: &Path) -> std::io::Result<()> {
    // SAFETY: open descriptors, NUL-terminated strings, and an attribute
    // struct of the size passed.
    let tree = unsafe {
        let fd = check(
            libc::syscall(
                SYS_OPEN_TREE,
                source.as_raw_fd(),
                c"".as_ptr(),
                OPEN_TREE_CLONE | libc::O_CLOEXEC | libc::AT_EMPTY_PATH,
            ),
            "open_tree",
        )?;
        OwnedFd::from_raw_fd(fd)
    };
    let attr = MountAttr {
        attr_set: MOUNT_ATTR_IDMAP | MOUNT_ATTR_NOSUID | MOUNT_ATTR_NODEV,
        attr_clr: 0,
        propagation: 0,
        userns_fd: map.as_raw_fd() as u64,
    };
    // SAFETY: as above.
    unsafe {
        check(
            libc::syscall(
                SYS_MOUNT_SETATTR,
                tree.as_raw_fd(),
                c"".as_ptr(),
                libc::AT_EMPTY_PATH,
                &attr as *const MountAttr,
                std::mem::size_of::<MountAttr>(),
            ),
            "mount_setattr",
        )?;
    }
    match std::fs::create_dir(target) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let place = c_path(target)?;
    // SAFETY: as above.
    let moved = unsafe {
        check(
            libc::syscall(
                SYS_MOVE_MOUNT,
                tree.as_raw_fd(),
                c"".as_ptr(),
                libc::AT_FDCWD,
                place.as_ptr(),
                MOVE_MOUNT_F_EMPTY_PATH,
            ),
            "move_mount",
        )
    };
    if let Err(e) = moved {
        let _ = std::fs::remove_dir(target);
        return Err(e);
    }
    Ok(())
}

/// A user namespace whose map says `disk` shows as `seen`. Nothing ever runs
/// in it: a helper process makes it, and the descriptor returned keeps it.
fn id_map(disk: Identity, seen: Identity) -> std::io::Result<OwnedFd> {
    let helper =
        session_ns::helper().ok_or_else(|| Error::other("the runtime has no sandbox helper"))?;
    let mut child = Command::new(helper)
        .args([session_ns::HELPER_ARG, HOLD_MODE])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| {
        let mut ready = [0u8; 1];
        child
            .stdout
            .take()
            .ok_or_else(|| Error::other("no pipe"))?
            .read_exact(&mut ready)
            .map_err(|_| Error::other("cannot make a user namespace"))?;
        let proc = PathBuf::from(format!("/proc/{}", child.id()));
        std::fs::write(
            proc.join("uid_map"),
            format!("{} {} 1\n", disk.uid, seen.uid),
        )?;
        std::fs::write(
            proc.join("gid_map"),
            format!("{} {} 1\n", disk.gid, seen.gid),
        )?;
        Ok(OwnedFd::from(std::fs::File::open(proc.join("ns/user"))?))
    })();
    // Its stdin closes: the helper ends.
    drop(child.stdin.take());
    let _ = child.wait();
    result
}

/// The helper behind [`id_map`]: enter a new user namespace, say so, and wait
/// for the runtime to have taken its descriptor.
pub(crate) fn hold_userns() -> i32 {
    // SAFETY: plain syscall; the helper has one thread.
    if unsafe { libc::unshare(libc::CLONE_NEWUSER) } != 0 {
        return 1;
    }
    {
        use std::io::Write as _;
        let mut out = std::io::stdout();
        if out.write_all(b"x").and_then(|()| out.flush()).is_err() {
            return 1;
        }
    }
    let _ = std::io::stdin().read(&mut [0u8; 1]);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_entry_is_one_plain_path_segment() {
        for name in ["agency-rig-12-developer", "0b9c", "zażółć", "a:b"] {
            assert!(is_entry_name(name), "{name}");
        }
        for name in ["", ".", "..", ".git", "-x", "a/b", "a b", "a\nb"] {
            assert!(!is_entry_name(name), "{name:?}");
        }
        assert!(!is_entry_name(&"x".repeat(201)));
    }
}
