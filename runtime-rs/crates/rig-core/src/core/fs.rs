//! Filesystem helpers shared by the CLI and the runtime.
//!
//! Both sides delete Nix store trees: `rig publish` its staging directories,
//! `rig repo remove` and store GC the realized closures. Nix leaves those
//! entries read-only, so a recursive remove fails until every directory below
//! the root is writable again. One walk serves both, so a fix to the walk holds
//! for both callers.

use std::path::Path;

use crate::core::error::RigError;

/// Read `path` as UTF-8 text, treating a missing file as empty: callers edit a
/// user config that may not exist yet.
pub(crate) fn read_text_or_empty(path: &Path) -> Result<String, RigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(RigError::new(format!(
            "cannot read {}: {err}",
            path.display()
        ))),
    }
}

/// Make `path` and every directory below it writable so it can be removed.
///
/// Best effort: a path that cannot be described or listed is skipped, and the
/// caller removes whatever the walk managed to open. Only directories need the
/// mode — removing a file needs write permission on its parent. Links are
/// skipped outright: they carry no mode of their own, and `set_permissions`
/// follows them, so chmodding one would reach a store path outside the tree.
#[cfg(unix)]
pub fn chmod_tree_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        return;
    }
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    if !metadata.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        chmod_tree_writable(&entry.path());
    }
}

/// See the Unix variant. Store permissions are a Unix concept, so elsewhere
/// there is nothing to relax before a removal.
#[cfg(not(unix))]
pub fn chmod_tree_writable(_path: &Path) {}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_read_only_tree_becomes_removable() {
        let root = std::env::temp_dir().join(format!("rig-fs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("file"), "x").unwrap();
        std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();

        chmod_tree_writable(&root);

        assert!(std::fs::remove_dir_all(&root).is_ok());
    }

    #[test]
    fn a_link_does_not_chmod_what_it_points_at() {
        let root = std::env::temp_dir().join(format!("rig-fs-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("target");
        let staged = root.join("staged");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o500)).unwrap();
        std::os::unix::fs::symlink(&target, staged.join("link")).unwrap();

        chmod_tree_writable(&staged);

        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o500);
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(&root);
    }
}
