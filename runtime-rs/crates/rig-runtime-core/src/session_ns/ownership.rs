use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};

use rig_core::core::error::RigError;

use crate::log::runtime_log;
use crate::session_fs::SessionFs;

use super::identity::{data_dir_of, mapped_owner, shared_workdir};
use super::{runtime_is_root, session_identity, Identity, OWNER_MARKER};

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt as _;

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
}
