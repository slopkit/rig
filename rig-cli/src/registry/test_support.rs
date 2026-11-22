//! Throwaway trees for registry tests.
//!
//! A test that publishes or archives a layer needs a source directory on disk.
//! `tempfile` is not a dependency of this binary, so this is the smallest thing
//! that gives one: a tagged directory under the system temp dir that removes
//! itself on drop.

use std::path::{Path, PathBuf};

/// One temporary directory, removed when the test's value drops.
pub(crate) struct TempTree(PathBuf);

impl TempTree {
    pub(crate) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rig-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    /// Write one file, creating its parent directories.
    pub(crate) fn write(&self, rel: &str, body: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, body).expect("write");
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
