//! Browse the agent filesystem from the session page.
//!
//! The runtime only owns two host directories that exist inside the bwrap
//! chroot: the materialized agent home (`/home/agent`) and the workdir
//! (`/home/agent/workdir`). This module exposes them as one virtual tree rooted
//! at `/` and reads previews from the same roots. Paths outside those roots,
//! including symlink escapes, are rejected.

use std::io::Read;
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
    walk(home, home, "home/agent", limit, &mut files);
    let workdir_prefix = guest_workdir.trim_start_matches('/');
    walk(workdir, workdir, workdir_prefix, limit, &mut files);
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
    let root = root
        .canonicalize()
        .map_err(|e| RigError::new(format!("agent root is unavailable: {e}")))?;
    let target = root
        .join(rest)
        .canonicalize()
        .map_err(|e| RigError::new(format!("cannot read {virtual_path}: {e}")))?;
    if !target.starts_with(&root) {
        return Err(RigError::new("path escapes the agent filesystem"));
    }
    if target
        .strip_prefix(&root)
        .ok()
        .is_some_and(|rel| is_sensitive(&rel.to_string_lossy()))
    {
        return Err(RigError::new("file is not previewable"));
    }
    let meta =
        std::fs::metadata(&target).map_err(|e| RigError::new(format!("{virtual_path}: {e}")))?;
    if !meta.is_file() {
        return Err(RigError::new("path is not a file"));
    }
    let size = meta.len() as usize;
    let mut bytes = Vec::new();
    std::fs::File::open(&target)
        .map_err(|e| RigError::new(format!("{virtual_path}: {e}")))?
        .take(MAX_PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| RigError::new(format!("{virtual_path}: {e}")))?;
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

fn walk(root: &Path, dir: &Path, prefix: &str, limit: usize, out: &mut Vec<String>) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= limit {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let relative = match path.strip_prefix(root) {
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        if is_sensitive(&relative) {
            continue;
        }
        if meta.is_dir() {
            walk(root, &path, prefix, limit, out);
        } else if meta.is_file() {
            out.push(format!("{prefix}/{relative}"));
        }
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
