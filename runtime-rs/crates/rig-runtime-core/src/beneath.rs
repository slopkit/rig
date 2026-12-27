//! File access inside a directory a session can change, by descriptor.
//!
//! The runtime reads and writes a session's home and workdir while the
//! session's processes run, and on a root runtime it does so as root. A path
//! checked first and opened later is a race the session wins: it swaps a
//! component for a symlink (to `/proc/1/environ`, another session's home, or
//! `/etc`) between the two. Everything here starts from a descriptor of a
//! directory the runtime trusts ([`Root`]) and resolves the rest with
//! `openat2(RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS)`, so no path can leave it
//! whatever the session does meanwhile. Writes add `RESOLVE_NO_SYMLINKS`: the
//! runtime never writes through a link the session planted. On a kernel
//! without `openat2` (before 5.6) the walk opens one component at a time with
//! `O_NOFOLLOW`, refusing every symlink.
//!
//! Copies ([`copy_tree`]) never follow a link, keep no owner (the copy is the
//! runtime's until it is handed over) and no hard link (each name is a file of
//! its own), and skip devices, sockets and FIFOs.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Component, Path, PathBuf};

/// How deep a walk or a copy goes.
const MAX_DEPTH: usize = 256;

/// A directory the runtime trusts, held open. Paths under it come from the
/// session (or the caller) and are resolved beneath it.
#[derive(Debug)]
pub struct Root {
    fd: OwnedFd,
    path: PathBuf,
}

fn cstring(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn errno(code: i32) -> io::Error {
    io::Error::from_raw_os_error(code)
}

fn fstat(fd: i32) -> io::Result<libc::stat> {
    // SAFETY: fstat on an open descriptor into a zeroed struct.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut stat) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat)
    }
}

fn kind(stat: &libc::stat) -> u32 {
    stat.st_mode & libc::S_IFMT
}

/// `openat(dir, name, flags | O_CLOEXEC, mode)`.
fn open_at(dir: i32, name: &CStr, flags: i32, mode: libc::mode_t) -> io::Result<OwnedFd> {
    // SAFETY: `name` is NUL-terminated; the kernel validates `dir`.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags | libc::O_CLOEXEC, mode) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned `fd` to this process.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The `Normal` components of `rel`; anything else (`..`, `/`, `.`) refuses.
fn parts(rel: &Path) -> io::Result<Vec<&OsStr>> {
    rel.components()
        .map(|part| match part {
            Component::Normal(name) => Ok(name),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path must stay inside its directory",
            )),
        })
        .collect()
}

impl Root {
    /// Open `path`, which the runtime trusts (the data dir, a session's home or
    /// workdir as recorded), as the root of later lookups.
    pub fn open(path: &Path) -> io::Result<Self> {
        let fd = open_at(
            libc::AT_FDCWD,
            &cstring(path.as_os_str().as_bytes())?,
            libc::O_PATH | libc::O_DIRECTORY,
            0,
        )?;
        let path = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))
            .unwrap_or_else(|_| path.to_path_buf());
        Ok(Self { fd, path })
    }

    /// A root from a directory descriptor opened beneath another root.
    pub fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        let path = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))?;
        Ok(Self { fd, path })
    }

    /// Who what the runtime creates under the root belongs to: the root's
    /// owner, when the runtime is root and the root is not root's (a
    /// session's home). `None` keeps the runtime as the owner.
    fn owner(&self) -> Option<(u32, u32)> {
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            return None;
        }
        let stat = fstat(self.fd.as_raw_fd()).ok()?;
        (stat.st_uid != 0).then_some((stat.st_uid, stat.st_gid))
    }

    /// The directory's real path, as it was opened.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `rel` opened beneath the root. `follow` lets symlinks resolve as long as
    /// they stay beneath it (a preview of a linked file); otherwise any
    /// symlink on the way refuses (`ELOOP`).
    pub fn open_at(&self, rel: &Path, flags: i32, follow: bool) -> io::Result<OwnedFd> {
        open_beneath(self.fd.as_raw_fd(), rel, flags, follow)
    }

    /// The directory `rel` beneath the root as an `O_PATH` descriptor, with
    /// no symlink followed anywhere on the way: what a bind by descriptor
    /// mounts (a T3 home mapping).
    pub fn open_dir(&self, rel: &Path) -> io::Result<OwnedFd> {
        self.open_at(rel, libc::O_PATH | libc::O_DIRECTORY, false)
    }

    /// The path `fd` (opened beneath this root) names, relative to the root.
    pub fn relative(&self, fd: &OwnedFd) -> Option<PathBuf> {
        let real = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())).ok()?;
        real.strip_prefix(&self.path).ok().map(Path::to_path_buf)
    }

    /// Read up to `limit` bytes of the regular file at `rel`, and its size.
    pub fn read_file(&self, rel: &Path, limit: u64, follow: bool) -> io::Result<(Vec<u8>, u64)> {
        let fd = self.open_at(
            rel,
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
            follow,
        )?;
        read_regular(fd, limit)
    }

    /// Create every directory of `rel` that is missing (mode 0755 before the
    /// umask) and answer the last one, open. No component may be a symlink.
    pub fn create_dirs(&self, rel: &Path) -> io::Result<OwnedFd> {
        let mut dir = open_at(
            self.fd.as_raw_fd(),
            c".",
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        )?;
        for name in parts(rel)? {
            let name = cstring(name.as_bytes())?;
            // SAFETY: mkdirat relative to an open directory.
            let made = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o755) } == 0;
            if !made {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::EEXIST) {
                    return Err(e);
                }
            }
            dir = open_at(
                dir.as_raw_fd(),
                &name,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
                0,
            )?;
            if made {
                if let Some((uid, gid)) = self.owner() {
                    // SAFETY: fchown on the directory just made.
                    if unsafe { libc::fchown(dir.as_raw_fd(), uid, gid) } != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
        }
        Ok(dir)
    }

    /// Write `bytes` to `rel` (parents created) with exactly `mode`: into a
    /// new file beside it, then renamed over it, so a reader never sees half
    /// and a link at `rel` is replaced, never followed.
    pub fn write_file(&self, rel: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let names = parts(rel)?;
        let Some((name, parents)) = names.split_last() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let dir = self.create_dirs(&parents.iter().collect::<PathBuf>())?;
        write_in(&dir, name, bytes, mode, self.owner())
    }

    /// Remove `rel`: a file or link is unlinked, a directory removed with
    /// everything under it. Missing is fine.
    pub fn remove(&self, rel: &Path) -> io::Result<()> {
        let names = parts(rel)?;
        let Some((name, parents)) = names.split_last() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let dir = match self.open_at(
            &parents.iter().collect::<PathBuf>(),
            libc::O_RDONLY | libc::O_DIRECTORY,
            false,
        ) {
            Ok(dir) => dir,
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return Ok(()),
            Err(e) => return Err(e),
        };
        remove_in(&dir, &cstring(name.as_bytes())?, 0)
    }

    /// The regular files under the root, relative and `/`-separated, sorted,
    /// at most `limit`. Symlinks are not followed; `skip` drops a path and,
    /// for a directory, everything under it.
    pub fn files(&self, limit: usize, skip: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(top) = open_at(
            self.fd.as_raw_fd(),
            c".",
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        ) else {
            return out;
        };
        let mut stack: Vec<(OwnedFd, String)> = vec![(top, String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            let Ok(names) = list_dir_names(&dir) else {
                continue;
            };
            for name in names {
                if out.len() >= limit {
                    break;
                }
                let text = String::from_utf8_lossy(name.as_bytes()).into_owned();
                let rel = if prefix.is_empty() {
                    text
                } else {
                    format!("{prefix}/{text}")
                };
                if skip(&rel) {
                    continue;
                }
                let Ok(entry) = open_at(dir.as_raw_fd(), &name, libc::O_PATH | libc::O_NOFOLLOW, 0)
                else {
                    continue;
                };
                let Ok(stat) = fstat(entry.as_raw_fd()) else {
                    continue;
                };
                match kind(&stat) {
                    libc::S_IFREG => out.push(rel),
                    libc::S_IFDIR if stack.len() < MAX_DEPTH => {
                        if let Ok(sub) = open_at(
                            entry.as_raw_fd(),
                            c".",
                            libc::O_RDONLY | libc::O_DIRECTORY,
                            0,
                        ) {
                            stack.push((sub, rel));
                        }
                    }
                    _ => {}
                }
            }
        }
        out.sort();
        out.truncate(limit);
        out
    }
}

/// Read up to `limit` bytes of `fd`, refusing anything but a regular file.
pub fn read_regular(fd: OwnedFd, limit: u64) -> io::Result<(Vec<u8>, u64)> {
    let stat = fstat(fd.as_raw_fd())?;
    if kind(&stat) != libc::S_IFREG {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    File::from(fd).take(limit).read_to_end(&mut bytes)?;
    Ok((bytes, stat.st_size as u64))
}

/// `openat2` beneath `dir`, or the component walk where the kernel lacks it.
fn open_beneath(dir: i32, rel: &Path, flags: i32, follow: bool) -> io::Result<OwnedFd> {
    let names = parts(rel)?;
    let path = if names.is_empty() {
        c".".to_owned()
    } else {
        cstring(rel.as_os_str().as_bytes())?
    };
    let mut resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_MAGICLINKS;
    if !follow {
        resolve |= libc::RESOLVE_NO_SYMLINKS;
    }
    // SAFETY: a zeroed open_how is valid; the fields are set below.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.resolve = resolve;
    // SAFETY: openat2 with a valid path, struct and its size.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            dir,
            path.as_ptr(),
            &how as *const libc::open_how,
            std::mem::size_of::<libc::open_how>(),
        )
    };
    if fd >= 0 {
        // SAFETY: the kernel just returned this descriptor.
        return Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) });
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() != Some(libc::ENOSYS) {
        return Err(e);
    }
    // No openat2: one component at a time, never through a link.
    let mut current = open_at(dir, c".", libc::O_PATH | libc::O_DIRECTORY, 0)?;
    let Some((last, parents)) = names.split_last() else {
        return open_at(current.as_raw_fd(), c".", flags, 0);
    };
    for name in parents {
        current = open_at(
            current.as_raw_fd(),
            &cstring(name.as_bytes())?,
            libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            0,
        )?;
    }
    open_at(
        current.as_raw_fd(),
        &cstring(last.as_bytes())?,
        flags | libc::O_NOFOLLOW,
        0,
    )
}

/// The names in the directory `dir` (not `.` and `..`). The copied stream is
/// rewound before reading, so every caller starts from the directory's first
/// entry whichever way its descriptor was opened.
pub(crate) fn list_dir_names(dir: &OwnedFd) -> io::Result<Vec<CString>> {
    // SAFETY: dup of an open descriptor; fdopendir takes the copy and
    // closedir closes it; each entry is copied before the next readdir.
    unsafe {
        let copy = libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0);
        if copy < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = libc::fdopendir(copy);
        if stream.is_null() {
            let e = io::Error::last_os_error();
            libc::close(copy);
            return Err(e);
        }
        // fdopendir starts where the descriptor is; a fresh one is at 0.
        libc::rewinddir(stream);
        let mut names = Vec::new();
        loop {
            let entry = libc::readdir(stream);
            if entry.is_null() {
                break;
            }
            let name = CStr::from_ptr((*entry).d_name.as_ptr());
            if name != c"." && name != c".." {
                names.push(name.to_owned());
            }
        }
        libc::closedir(stream);
        Ok(names)
    }
}

fn write_in(
    dir: &OwnedFd,
    name: &OsStr,
    bytes: &[u8],
    mode: u32,
    owner: Option<(u32, u32)>,
) -> io::Result<()> {
    let target = cstring(name.as_bytes())?;
    let mut partial = OsString::from(".");
    partial.push(name);
    partial.push(format!(".rig-partial-{}", std::process::id()));
    let partial = cstring(partial.as_bytes())?;
    // SAFETY: unlinkat of a name in an open directory; missing is fine.
    unsafe { libc::unlinkat(dir.as_raw_fd(), partial.as_ptr(), 0) };
    let fd = open_at(
        dir.as_raw_fd(),
        &partial,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
        0o600,
    )?;
    let written = (|| {
        if let Some((uid, gid)) = owner {
            // SAFETY: fchown on the descriptor just created.
            if unsafe { libc::fchown(fd.as_raw_fd(), uid, gid) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // SAFETY: fchmod on the descriptor just created.
        if unsafe { libc::fchmod(fd.as_raw_fd(), mode) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut file = File::from(fd);
        file.write_all(bytes)?;
        file.sync_all()?;
        // SAFETY: a rename within one open directory.
        if unsafe {
            libc::renameat(
                dir.as_raw_fd(),
                partial.as_ptr(),
                dir.as_raw_fd(),
                target.as_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if written.is_err() {
        // SAFETY: as above.
        unsafe { libc::unlinkat(dir.as_raw_fd(), partial.as_ptr(), 0) };
    }
    written
}

/// Remove `name` in `dir`, a directory with its contents, without following
/// a link. Entries made read-only (copied store paths) get `u+w` first.
fn remove_in(dir: &OwnedFd, name: &CStr, depth: usize) -> io::Result<()> {
    let entry = match open_at(dir.as_raw_fd(), name, libc::O_PATH | libc::O_NOFOLLOW, 0) {
        Ok(fd) => fd,
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return Ok(()),
        Err(e) => return Err(e),
    };
    let stat = fstat(entry.as_raw_fd())?;
    if kind(&stat) == libc::S_IFDIR {
        if depth >= MAX_DEPTH {
            return Err(errno(libc::ELOOP));
        }
        let sub = open_at(
            entry.as_raw_fd(),
            c".",
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        )?;
        if stat.st_mode & 0o200 == 0 {
            // SAFETY: fchmod on an open directory.
            unsafe { libc::fchmod(sub.as_raw_fd(), (stat.st_mode & 0o7777) | 0o700) };
        }
        for child in list_dir_names(&sub)? {
            remove_in(&sub, &child, depth + 1)?;
        }
        // SAFETY: unlinkat(AT_REMOVEDIR) of a name in an open directory.
        if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ENOENT) {
                return Err(e);
            }
        }
        return Ok(());
    }
    // SAFETY: unlinkat of a name in an open directory.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ENOENT) {
            return Err(e);
        }
    }
    Ok(())
}

/// Remove `path` and everything under it without following a link, making
/// read-only directories writable on the way (copied store paths). The
/// parent of `path` is the runtime's.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let dir = match open_at(
        libc::AT_FDCWD,
        &cstring(parent.as_os_str().as_bytes())?,
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    ) {
        Ok(dir) => dir,
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => return Ok(()),
        Err(e) => return Err(e),
    };
    remove_in(&dir, &cstring(name.as_bytes())?, 0)
}

/// Copy `src_rel` under `src` to `dst_rel` under `dst` (whose parents are
/// created). A directory is copied with everything under it. Links are
/// copied as links and never followed; regular files get their mode and
/// modification time, never their owner, and every name is a file of its own;
/// other kinds are skipped. An existing directory at the destination is
/// merged into; an existing file is replaced.
pub fn copy_tree(src: &Root, src_rel: &Path, dst: &Root, dst_rel: &Path) -> io::Result<()> {
    // The source first: a refused one leaves nothing behind at the destination.
    let entry = src.open_at(src_rel, libc::O_PATH | libc::O_NOFOLLOW, false)?;
    let names = parts(dst_rel)?;
    let (dst_dir, dst_name) = match names.split_last() {
        Some((name, parents)) => (
            dst.create_dirs(&parents.iter().collect::<PathBuf>())?,
            cstring(name.as_bytes())?,
        ),
        None => (dst.create_dirs(Path::new(""))?, c".".to_owned()),
    };
    copy_entry(&entry, &dst_dir, &dst_name, 0)
}

fn copy_entry(entry: &OwnedFd, dst_dir: &OwnedFd, name: &CStr, depth: usize) -> io::Result<()> {
    let stat = fstat(entry.as_raw_fd())?;
    let mode = stat.st_mode & 0o7777;
    match kind(&stat) {
        libc::S_IFDIR => {
            if depth >= MAX_DEPTH {
                return Err(errno(libc::ELOOP));
            }
            if name != c"." {
                // SAFETY: mkdirat relative to an open directory.
                if unsafe { libc::mkdirat(dst_dir.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                    let e = io::Error::last_os_error();
                    if e.raw_os_error() != Some(libc::EEXIST) {
                        return Err(e);
                    }
                }
            }
            let out = open_at(
                dst_dir.as_raw_fd(),
                name,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
                0,
            )?;
            let from = open_at(
                entry.as_raw_fd(),
                c".",
                libc::O_RDONLY | libc::O_DIRECTORY,
                0,
            )?;
            for child in list_dir_names(&from)? {
                let sub =
                    match open_at(from.as_raw_fd(), &child, libc::O_PATH | libc::O_NOFOLLOW, 0) {
                        Ok(fd) => fd,
                        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => continue,
                        Err(e) => return Err(e),
                    };
                copy_entry(&sub, &out, &child, depth + 1)?;
            }
            // Mode last: a read-only directory (a store path) is still filled.
            // SAFETY: fchmod on an open directory.
            unsafe { libc::fchmod(out.as_raw_fd(), mode) };
            Ok(())
        }
        libc::S_IFREG => {
            let from = open_at(entry.as_raw_fd(), c".", libc::O_RDONLY, 0)
                .or_else(|_| reopen(entry, libc::O_RDONLY))?;
            replace_with(dst_dir, name, |out| {
                io::copy(&mut File::from(from), &mut File::from(out.try_clone()?))?;
                // SAFETY: futimens and fchmod on the new file.
                unsafe {
                    let times = [
                        libc::timespec {
                            tv_sec: stat.st_atime,
                            tv_nsec: stat.st_atime_nsec,
                        },
                        libc::timespec {
                            tv_sec: stat.st_mtime,
                            tv_nsec: stat.st_mtime_nsec,
                        },
                    ];
                    libc::futimens(out.as_raw_fd(), times.as_ptr());
                    if libc::fchmod(out.as_raw_fd(), mode) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            })
        }
        libc::S_IFLNK => {
            let target = readlink(entry)?;
            // SAFETY: unlinkat then symlinkat of one name in an open directory.
            unsafe {
                libc::unlinkat(dst_dir.as_raw_fd(), name.as_ptr(), 0);
                if libc::symlinkat(target.as_ptr(), dst_dir.as_raw_fd(), name.as_ptr()) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// An `O_PATH` descriptor of a regular file reopened for reading, through
/// `/proc/self/fd` (the same inode, whatever its name is now).
fn reopen(fd: &OwnedFd, flags: i32) -> io::Result<OwnedFd> {
    let path = cstring(format!("/proc/self/fd/{}", fd.as_raw_fd()).as_bytes())?;
    open_at(libc::AT_FDCWD, &path, flags, 0)
}

fn readlink(fd: &OwnedFd) -> io::Result<CString> {
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: readlinkat of an O_PATH link descriptor with an empty name.
    let n = unsafe {
        libc::readlinkat(
            fd.as_raw_fd(),
            c"".as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    buf.truncate(n as usize);
    CString::new(buf).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// Create a new file beside `name` in `dir`, let `fill` write it, then rename
/// it over `name`.
fn replace_with(
    dir: &OwnedFd,
    name: &CStr,
    fill: impl FnOnce(&OwnedFd) -> io::Result<()>,
) -> io::Result<()> {
    let mut partial = b".".to_vec();
    partial.extend_from_slice(name.to_bytes());
    partial.extend_from_slice(format!(".rig-partial-{}", std::process::id()).as_bytes());
    let partial = cstring(&partial)?;
    // SAFETY: unlinkat of a name in an open directory; missing is fine.
    unsafe { libc::unlinkat(dir.as_raw_fd(), partial.as_ptr(), 0) };
    let out = open_at(
        dir.as_raw_fd(),
        &partial,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
        0o600,
    )?;
    let done = fill(&out).and_then(|()| {
        // SAFETY: a rename within one open directory.
        if unsafe {
            libc::renameat(
                dir.as_raw_fd(),
                partial.as_ptr(),
                dir.as_raw_fd(),
                name.as_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
    if done.is_err() {
        // SAFETY: as above.
        unsafe { libc::unlinkat(dir.as_raw_fd(), partial.as_ptr(), 0) };
    }
    done
}

/// Read a file the runtime keeps in a session's home, or the home's copy of
/// an agent file: `rel` beneath `home`, where a link may point elsewhere in
/// the home or, as materialized homes do, at an absolute `/nix/store/…` path,
/// which is then resolved beneath `/nix/store`. Never anywhere else, so the
/// session cannot point the runtime at another session's files, the data dir
/// or `/proc`.
pub fn read_home_file(home: &Path, rel: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let root = Root::open(home)?;
    let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY;
    match root.open_at(rel, flags, true) {
        Ok(fd) => return read_regular(fd, limit).map(|(bytes, _)| bytes),
        Err(e) if e.raw_os_error() != Some(libc::EXDEV) => return Err(e),
        Err(_) => {}
    }
    let link = root.open_at(rel, libc::O_PATH | libc::O_NOFOLLOW, false)?;
    let target = PathBuf::from(os_name(&readlink(&link)?));
    let Ok(in_store) = target.strip_prefix("/nix/store") else {
        return Err(errno(libc::EXDEV));
    };
    let store = Root::open(Path::new("/nix/store"))?;
    store
        .read_file(in_store, limit, true)
        .map(|(bytes, _)| bytes)
}

/// [`read_home_file`] as UTF-8 text, at most 16 MiB.
pub fn read_home_text(home: &Path, rel: &str) -> io::Result<String> {
    let bytes = read_home_file(home, Path::new(rel), 16 << 20)?;
    String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// [`read_home_text`] parsed as JSON; `None` when the file is missing,
/// unreadable or not valid JSON.
pub(crate) fn read_home_json<T: serde::de::DeserializeOwned>(home: &Path, rel: &str) -> Option<T> {
    let text = read_home_text(home, rel).ok()?;
    serde_json::from_str(&text).ok()
}

/// `name` as an `OsString`, for callers that list.
pub fn os_name(name: &CStr) -> OsString {
    OsString::from_vec(name.to_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt as _;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn reads_stay_beneath_the_root_whatever_links_say() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/f"), "inside").unwrap();
        std::fs::write(dir.path().join("secret"), "outside").unwrap();
        std::os::unix::fs::symlink("f", root.join("a/inner")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), root.join("abs")).unwrap();
        std::os::unix::fs::symlink("../secret", root.join("rel")).unwrap();
        std::os::unix::fs::symlink("/proc/self/environ", root.join("proc")).unwrap();
        let r = Root::open(&root).unwrap();
        assert_eq!(
            r.read_file(Path::new("a/f"), 100, true).unwrap().0,
            b"inside"
        );
        assert_eq!(
            r.read_file(Path::new("a/inner"), 100, true).unwrap().0,
            b"inside"
        );
        assert!(r.read_file(Path::new("a/inner"), 100, false).is_err());
        for escape in ["abs", "rel", "proc", "../secret", "/etc/passwd"] {
            assert!(
                r.read_file(Path::new(escape), 100, true).is_err(),
                "{escape}"
            );
        }
        assert!(
            r.read_file(Path::new("a"), 100, true).is_err(),
            "a directory"
        );
        let fd = r
            .open_at(Path::new("a/inner"), libc::O_RDONLY, true)
            .unwrap();
        assert_eq!(r.relative(&fd).unwrap(), Path::new("a/f"));
    }

    #[test]
    fn writes_never_go_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("uploads")).unwrap();
        std::os::unix::fs::symlink(outside.join("victim"), root.join("file")).unwrap();
        let r = Root::open(&root).unwrap();
        assert!(r.write_file(Path::new("uploads/x"), b"no", 0o644).is_err());
        // A link at the name itself is replaced, not followed.
        r.write_file(Path::new("file"), b"yes", 0o600).unwrap();
        assert!(!outside.join("victim").exists());
        assert_eq!(std::fs::read(root.join("file")).unwrap(), b"yes");
        assert_eq!(
            std::fs::metadata(root.join("file"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        r.write_file(Path::new("deep/er/f"), b"made", 0o644)
            .unwrap();
        assert_eq!(std::fs::read(root.join("deep/er/f")).unwrap(), b"made");
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
        r.remove(Path::new("deep")).unwrap();
        assert!(!root.join("deep").exists());
        r.remove(Path::new("uploads")).unwrap();
        assert!(outside.exists(), "removing a link leaves its target");
    }

    #[test]
    fn copies_keep_links_as_links_and_split_hard_links() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("d")).unwrap();
        std::fs::write(src.join("d/f"), "x").unwrap();
        std::fs::hard_link(src.join("d/f"), src.join("hard")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", src.join("link")).unwrap();
        std::fs::set_permissions(src.join("d/f"), std::fs::Permissions::from_mode(0o751)).unwrap();
        let dst = dir.path().join("dst");
        std::fs::create_dir_all(&dst).unwrap();
        copy_tree(
            &Root::open(dir.path()).unwrap(),
            Path::new("src"),
            &Root::open(&dst).unwrap(),
            Path::new("out"),
        )
        .unwrap();
        let out = dst.join("out");
        assert_eq!(std::fs::read(out.join("d/f")).unwrap(), b"x");
        assert_eq!(
            std::fs::metadata(out.join("d/f"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o751
        );
        assert_eq!(std::fs::metadata(out.join("hard")).unwrap().nlink(), 1);
        assert_eq!(std::fs::metadata(out.join("d/f")).unwrap().nlink(), 1);
        assert_eq!(
            std::fs::read_link(out.join("link")).unwrap(),
            Path::new("/etc/passwd")
        );
        remove_tree(&out).unwrap();
        assert!(!out.exists());
    }

    #[test]
    fn listing_skips_links_and_what_the_caller_skips() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/.git")).unwrap();
        std::fs::write(dir.path().join("a/f"), "").unwrap();
        std::fs::write(dir.path().join("a/.git/config"), "").unwrap();
        std::os::unix::fs::symlink("/etc", dir.path().join("etc")).unwrap();
        let files = Root::open(dir.path())
            .unwrap()
            .files(10, &|rel| rel.split('/').any(|p| p == ".git"));
        assert_eq!(files, vec!["a/f".to_string()]);
    }
}
