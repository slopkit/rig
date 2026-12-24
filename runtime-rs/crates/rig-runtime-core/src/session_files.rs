//! Browse the agent filesystem from the session page.
//!
//! The runtime only owns two host directories that exist inside the bwrap
//! chroot: the materialized agent home (`/home/agent`) and the workdir
//! (`/home/agent/workdir`). This module exposes them as one virtual tree rooted
//! at `/` and reads previews from the same roots. Paths outside those roots,
//! including symlink escapes, are rejected.

use std::path::{Path, PathBuf};

use rig_core::core::error::RigError;
use serde::Serialize;

const MAX_PREVIEW_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilePreview {
    pub path: String,
    pub content: String,
    pub binary: bool,
    pub truncated: bool,
    pub size: usize,
}

/// Files under the virtual root. The agent home is `/home/agent`; the workdir is
/// merged where bwrap mounts it, which is the session's guest workdir.
pub fn root_files(home: &Path, workdir: &Path, guest_workdir: &str, limit: usize) -> Vec<String> {
    let mut files = Vec::new();
    walk(home, "home/agent", limit, &mut files);
    let workdir_prefix = guest_workdir.trim_start_matches('/');
    walk(workdir, workdir_prefix, limit, &mut files);
    files.sort();
    files.dedup();
    files.truncate(limit);
    files
}

/// Read a text preview for a virtual path from [`root_files`].
pub fn read_file(
    home: &Path,
    workdir: &Path,
    guest_workdir: &str,
    virtual_path: &str,
) -> Result<FilePreview, RigError> {
    let relative = virtual_path.trim_start_matches('/');
    if relative.is_empty() || relative.split('/').any(|part| part == "..") {
        return Err(RigError::new("invalid file path"));
    }
    if is_sensitive(relative) {
        return Err(RigError::new("file is not previewable"));
    }
    let workdir_prefix = format!("{}/", guest_workdir.trim_start_matches('/'));
    let (root, rest) = if let Some(rest) = relative.strip_prefix(&workdir_prefix) {
        (workdir, rest)
    } else if let Some(rest) = relative.strip_prefix("home/agent/") {
        (home, rest)
    } else {
        return Err(RigError::new("path is outside the agent filesystem"));
    };
    // One descriptor from the root down: a link may point elsewhere inside
    // it, never out, and swapping a component meanwhile changes nothing.
    let root = crate::beneath::Root::open(root)
        .map_err(|e| RigError::new(format!("agent root is unavailable: {e}")))?;
    let fd = root
        .open_at(
            Path::new(rest),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
            true,
        )
        .map_err(|e| match e.raw_os_error() {
            Some(libc::EXDEV) | Some(libc::ELOOP) => {
                RigError::new("path escapes the agent filesystem")
            }
            _ => RigError::new(format!("cannot read {virtual_path}: {e}")),
        })?;
    if root
        .relative(&fd)
        .is_none_or(|rel| is_sensitive(&rel.to_string_lossy()))
    {
        return Err(RigError::new("file is not previewable"));
    }
    let (bytes, size) =
        crate::beneath::read_regular(fd, MAX_PREVIEW_BYTES as u64 + 1).map_err(|e| {
            match e.kind() {
                std::io::ErrorKind::InvalidInput => RigError::new("path is not a file"),
                _ => RigError::new(format!("{virtual_path}: {e}")),
            }
        })?;
    let size = size as usize;
    let truncated = bytes.len() > MAX_PREVIEW_BYTES;
    let slice = if truncated {
        &bytes[..MAX_PREVIEW_BYTES]
    } else {
        &bytes[..]
    };
    let binary = slice.contains(&0);
    let content = if binary {
        String::new()
    } else {
        String::from_utf8_lossy(slice).into_owned()
    };
    Ok(FilePreview {
        path: relative.to_string(),
        content,
        binary,
        truncated,
        size,
    })
}

/// Regular files under `root`, by descriptor (links are not followed), with
/// VCS metadata and sensitive paths left out.
fn walk(root: &Path, prefix: &str, limit: usize, out: &mut Vec<String>) {
    let Ok(dir) = crate::beneath::Root::open(root) else {
        return;
    };
    let skip = |rel: &str| rel.split('/').any(|part| part == ".git") || is_sensitive(rel);
    for rel in dir.files(limit.saturating_sub(out.len()), &skip) {
        out.push(format!("{prefix}/{rel}"));
    }
}

/// True when a relative path names something the runtime never serves: VCS
/// metadata, credentials, or a socket.
pub fn is_sensitive(relative: &str) -> bool {
    let relative = relative.trim_start_matches('/');
    let parts: Vec<&str> = relative.split('/').collect();
    if parts.contains(&".git") {
        return true;
    }
    let file = parts.last().copied().unwrap_or(relative);
    if file == "copies.json" || file.ends_with(".sock") {
        return true;
    }
    parts.iter().any(|part| {
        matches!(
            *part,
            ".ssh" | ".gnupg" | ".aws" | ".netrc" | ".git-credentials"
        )
    })
}

/// Write an upload to `$HOME/uploads/<relative>` ([`upload_path`] checks the
/// name) by descriptor, never through a link the session planted, and answer
/// the guest path.
pub fn write_upload(home: &Path, relative: &str, bytes: &[u8]) -> Result<String, RigError> {
    let (host, guest) = upload_path(home, relative)?;
    let rel = host
        .strip_prefix(home)
        .map_err(|_| RigError::new("invalid upload path"))?;
    let root = crate::beneath::Root::open(home)
        .map_err(|e| RigError::new(format!("the session home is unavailable: {e}")))?;
    root.write_file(rel, bytes, 0o644)
        .map_err(|e| RigError::new(format!("cannot write upload: {e}")))?;
    Ok(guest)
}

/// Where an upload lands: `$HOME/uploads/<relative>`. Returns the host path and
/// the guest path the agent should reference.
///
/// The relative path is caller-supplied, so it is validated here rather than at
/// the edge: one gate for every caller.
pub fn upload_path(home: &Path, relative: &str) -> Result<(PathBuf, String), RigError> {
    let relative = relative.trim_start_matches('/');
    if relative.is_empty() {
        return Err(RigError::new("upload needs a file name"));
    }
    if relative.contains('\\') {
        return Err(RigError::new("upload path must use forward slashes"));
    }
    let parts: Vec<&str> = relative.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(RigError::new("invalid upload path"));
    }
    if is_sensitive(relative) {
        return Err(RigError::new("upload path is not allowed"));
    }
    let host = parts
        .iter()
        .fold(home.join("uploads"), |path, part| path.join(part));
    let guest = format!("/home/agent/uploads/{relative}");
    Ok((host, guest))
}

/// Resolve a virtual path to a host path without canonicalizing. Kept private
/// to tests; the public API returns previews.
#[cfg(test)]
fn resolve(
    home: &Path,
    workdir: &Path,
    guest_workdir: &str,
    virtual_path: &str,
) -> Option<PathBuf> {
    let relative = virtual_path.trim_start_matches('/');
    let workdir_prefix = format!("{}/", guest_workdir.trim_start_matches('/'));
    let (root, rest) = if let Some(rest) = relative.strip_prefix(&workdir_prefix) {
        (workdir, rest)
    } else {
        (home, relative.strip_prefix("home/agent/")?)
    };
    if rest.split('/').any(|part| part == "..") {
        return None;
    }
    Some(root.join(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let workdir = dir.path().join("workdir");
        std::fs::create_dir_all(home.join(".config/app")).unwrap();
        std::fs::create_dir_all(&workdir).unwrap();
        std::fs::write(home.join(".config/app/settings.json"), "{\"ok\":true}\n").unwrap();
        std::fs::write(workdir.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "secret\n").unwrap();
        (dir, home, workdir)
    }

    #[test]
    fn a_link_swapped_in_during_a_read_never_reads_outside() {
        let (dir, home, workdir) = fixture();
        let secret = dir.path().join("outside-secret");
        std::fs::write(&secret, "OUTSIDE-SECRET\n").unwrap();
        let target = home.join("notes.txt");
        std::fs::write(&target, "inside\n").unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let swapper = {
            let (stop, target, secret) = (stop.clone(), target.clone(), secret.clone());
            let staged = home.join(".swap");
            let home = home.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = std::fs::remove_file(&staged);
                    let _ = std::os::unix::fs::symlink(&secret, &staged);
                    let _ = std::fs::rename(&staged, &target);
                    let _ = std::fs::write(&staged, "inside\n");
                    let _ = std::fs::rename(&staged, &target);
                    // A parent directory swapped for a link, too.
                    let _ = std::fs::remove_dir_all(home.join("d"));
                    let _ = std::os::unix::fs::symlink(secret.parent().unwrap(), home.join("d"));
                    let _ = std::fs::remove_file(home.join("d"));
                }
            })
        };
        for _ in 0..3000 {
            for path in ["/home/agent/notes.txt", "/home/agent/d/outside-secret"] {
                if let Ok(preview) = read_file(&home, &workdir, crate::bwrap::GUEST_WORKDIR, path) {
                    assert!(!preview.content.contains("OUTSIDE-SECRET"), "{path}");
                }
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        swapper.join().unwrap();
    }

    #[test]
    fn an_upload_never_writes_through_a_planted_link() {
        let (dir, home, _workdir) = fixture();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("uploads-link")).unwrap();
        std::os::unix::fs::symlink(outside.join("victim"), home.join("file-link")).unwrap();
        let _ = write_upload(&home, "uploads-link/x.txt", b"pwned");
        let _ = write_upload(&home, "file-link", b"pwned");
        assert!(!outside.join("x.txt").exists());
        assert!(!outside.join("victim").exists());
    }

    #[test]
    fn root_files_merge_home_and_workdir() {
        let (_dir, home, workdir) = fixture();
        let files = root_files(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            crate::session_git::MAX_SESSION_PATHS,
        );
        assert!(files.contains(&"home/agent/workdir/main.rs".to_string()));
        assert!(files.contains(&"home/agent/.config/app/settings.json".to_string()));
        assert!(!files.iter().any(|file| file.contains(".ssh")));
    }

    #[test]
    fn read_file_returns_text_and_flags_binary() {
        let (_dir, home, workdir) = fixture();
        let preview = read_file(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            "home/agent/workdir/main.rs",
        )
        .unwrap();
        assert_eq!(preview.content, "fn main() {}\n");
        assert!(!preview.binary);
        assert!(!preview.truncated);
        std::fs::write(workdir.join("blob.bin"), [0u8, 1, 2]).unwrap();
        let preview = read_file(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            "home/agent/workdir/blob.bin",
        )
        .unwrap();
        assert!(preview.binary);
        assert!(preview.content.is_empty());
    }

    #[test]
    fn read_file_rejects_sensitive_and_outside_paths() {
        let (_dir, home, workdir) = fixture();
        assert!(read_file(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            "home/agent/.ssh/id_ed25519"
        )
        .is_err());
        assert!(read_file(&home, &workdir, crate::bwrap::GUEST_WORKDIR, "/etc/passwd").is_err());
        assert!(read_file(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            "home/agent/../secret"
        )
        .is_err());
    }

    #[test]
    fn read_file_rejects_a_symlink_escape() {
        let (_dir, home, workdir) = fixture();
        std::os::unix::fs::symlink("/etc/passwd", workdir.join("leak.txt")).unwrap();
        assert!(read_file(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            "home/agent/workdir/leak.txt"
        )
        .is_err());
    }

    #[test]
    fn a_client_guest_workdir_moves_the_workdir_prefix() {
        let (_dir, home, workdir) = fixture();
        let guest = "/home/dev/project";
        let files = root_files(
            &home,
            &workdir,
            guest,
            crate::session_git::MAX_SESSION_PATHS,
        );
        assert!(
            files.contains(&"home/dev/project/main.rs".to_string()),
            "{files:?}"
        );
        assert!(!files.iter().any(|file| file.contains("home/agent/workdir")));
        // Home files keep their own prefix.
        assert!(files.contains(&"home/agent/.config/app/settings.json".to_string()));

        let preview = read_file(&home, &workdir, guest, "home/dev/project/main.rs").unwrap();
        assert_eq!(preview.content, "fn main() {}\n");
        // The old default prefix no longer resolves for this session.
        assert!(read_file(&home, &workdir, guest, "home/agent/workdir/main.rs").is_err());
    }

    #[test]
    fn resolve_stays_inside_the_roots() {
        let (_dir, home, workdir) = fixture();
        assert_eq!(
            resolve(
                &home,
                &workdir,
                crate::bwrap::GUEST_WORKDIR,
                "home/agent/workdir/main.rs"
            ),
            Some(workdir.join("main.rs"))
        );
        assert!(resolve(
            &home,
            &workdir,
            crate::bwrap::GUEST_WORKDIR,
            "home/agent/../escape"
        )
        .is_none());
    }

    #[test]
    fn upload_paths_land_in_the_session_uploads_dir() {
        let home = Path::new("/data/sessions/s1/home");
        let (host, guest) = upload_path(home, "shot.png").expect("upload");
        assert_eq!(host, home.join("uploads/shot.png"));
        assert_eq!(guest, "/home/agent/uploads/shot.png");

        let (host, guest) = upload_path(home, "nested/dir/log.txt").expect("upload");
        assert_eq!(host, home.join("uploads/nested/dir/log.txt"));
        assert_eq!(guest, "/home/agent/uploads/nested/dir/log.txt");
    }

    #[test]
    fn upload_paths_reject_escapes_and_secrets() {
        let home = Path::new("/data/sessions/s1/home");
        for bad in [
            "",
            "/",
            "../outside",
            "a/../../outside",
            "./dot",
            "a//b",
            ".ssh/id_ed25519",
            ".git/config",
            "deep/creds/.netrc",
        ] {
            assert!(upload_path(home, bad).is_err(), "{bad} must be refused");
        }
        // A Windows separator would escape the join on a host that honours it.
        assert!(upload_path(home, "a\\b").is_err());
    }
}
