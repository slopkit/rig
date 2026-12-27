//! Atomic file writes for CLI-managed state.
//!
//! A crash or a concurrent reader must never observe a half-written
//! `runtimes.json`, connect file, cert, or cache entry. Write a sibling temp
//! file, flush it to disk, then `rename` over the destination. The rename is a
//! single atomic operation on the same filesystem; the unique temp name keeps
//! concurrent writers from colliding.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Write `contents` to `path` atomically, creating parent directories. On any
/// failure the temp file is removed and `path` is left untouched.
pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    write_via_temp(path, contents.as_ref(), false)
}

/// Write `contents` to `path` atomically with mode 0600, creating parent
/// directories. The temp file is created with that mode too, so a credential
/// is never readable by another user while it is being written.
pub fn write_private(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    write_via_temp(path, contents.as_ref(), true)
}

fn write_via_temp(path: &Path, contents: &[u8], private: bool) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp = temp_sibling(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if private {
        options.create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    } else {
        options.create(true).truncate(true);
    }
    let mut file = options.open(&tmp)?;
    if let Err(err) = file.write_all(contents).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            Err(err)
        }
    }
}

/// `.<name>.tmp-<pid>-<nanos>-<seq>` next to `path`, so the rename stays on the
/// same filesystem.
fn temp_sibling(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rig".to_string());
    path.with_file_name(format!(".{name}.tmp-{}-{nanos}-{seq}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rig-atomic-{tag}-{}", std::process::id()))
    }

    #[test]
    fn writes_contents_and_creates_parents() {
        let root = dir("create");
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("nested/state.json");
        write(&path, "hello\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn overwrites_existing_and_leaves_no_temp_files() {
        let root = dir("overwrite");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("runtimes.json");
        write(&path, "first").unwrap();
        write(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "runtimes.json")
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn private_write_creates_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let root = dir("private");
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("nested/token.json");
        write_private(&path, "secret").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unicode_destination_is_preserved() {
        let root = dir("unicode");
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("café.json");
        write(&path, "ok").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ok");
        let _ = std::fs::remove_dir_all(&root);
    }
}
