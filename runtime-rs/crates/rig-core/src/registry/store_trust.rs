//! A store path that is already present is reused only when it holds what the
//! incoming image says it holds.
//!
//! Most store paths are input-addressed: their name is not a hash of their
//! content. So whoever puts a path into a shared store first decides what it
//! contains for everyone after: an upload (`POST /v1/images`), a fork of a
//! session's overlay, or a pull from a registry nobody vouches for could plant
//! `/nix/store/<hash>-bash` and a trusted image that names the same path would
//! run it, because every installer skipped present paths unread. Copies also
//! run with `require-sigs false`, so no signature stood in for the check.
//!
//! Every install now compares a present path's NAR hash, as the store's own
//! database registered it (nix verified the NAR against it on the way in), with
//! the hash the incoming image names for it. The same hash is the same
//! content; a different one fails the install closed: the image does not run
//! over another party's content. An operator removes the conflicting path.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::core::error::RigError;

/// Where a store's paths and its database are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreTarget {
    /// `db.sqlite` of the store that registers the paths.
    pub db: PathBuf,
    /// Directories a path may be realized in (an overlay's lower and upper).
    pub dirs: Vec<PathBuf>,
}

impl StoreTarget {
    /// A chroot store (`local?root=<root>`): `<root>/nix/store` and
    /// `<root>/nix/var/nix/db`.
    pub fn chroot(root: &Path) -> Self {
        Self {
            db: root.join("nix/var/nix/db/db.sqlite"),
            dirs: vec![root.join("nix/store")],
        }
    }

    /// A session's overlay store: the shared store's paths below, the
    /// session's upper above, and the session's own database (`<state>/db`).
    pub fn overlay(lower: &Path, upper: &Path, state: &Path) -> Self {
        Self {
            db: state.join("db/db.sqlite"),
            dirs: vec![lower.to_path_buf(), upper.to_path_buf()],
        }
    }

    /// Whether any of the store's directories has `store_path`.
    pub fn exists(&self, store_path: &str) -> bool {
        let base = basename(store_path);
        !base.is_empty() && self.dirs.iter().any(|dir| dir.join(base).exists())
    }

    /// `Ok(true)` when `store_path` is present and registered with
    /// `nar_hash`, `Ok(false)` when it is absent (or on disk but not
    /// registered, which `nix copy` replaces), and an error when it is
    /// registered with other content.
    pub fn reuse(&self, store_path: &str, nar_hash: &str) -> Result<bool, RigError> {
        if !self.exists(store_path) {
            return Ok(false);
        }
        let Some(recorded) = self.recorded_hash(store_path)? else {
            return Ok(false);
        };
        let want = rig_nix::hash::parse_sha256(nar_hash).map_err(|e| {
            RigError::new(format!(
                "{store_path}: the image names no valid NAR hash: {}",
                e.message
            ))
        })?;
        let have = rig_nix::hash::parse_sha256(&recorded).map_err(|e| {
            RigError::new(format!(
                "{store_path}: the store records no valid NAR hash: {}",
                e.message
            ))
        })?;
        if want != have {
            return Err(RigError::new(format!(
                "{store_path} is already in this store with other content ({} there, {} in this image): another upload, fork or registry put it there first. The image does not run over it; an operator can remove the path",
                rig_nix::hash::to_sri(&have),
                rig_nix::hash::to_sri(&want),
            )));
        }
        Ok(true)
    }

    /// Whether `store_path` is present and registered (what `nix copy` reuses).
    pub fn registered(&self, store_path: &str) -> bool {
        self.exists(store_path) && matches!(self.recorded_hash(store_path), Ok(Some(_)))
    }

    /// Check every `(path, nar_hash)` that is present.
    pub fn check_all<'a>(
        &self,
        infos: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<(), RigError> {
        for (path, hash) in infos {
            self.reuse(path, hash)?;
        }
        Ok(())
    }

    fn recorded_hash(&self, store_path: &str) -> Result<Option<String>, RigError> {
        if !self.db.is_file() {
            return Ok(None);
        }
        let db = Connection::open_with_flags(
            &self.db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        let logical = format!("/nix/store/{}", basename(store_path));
        Ok(db
            .query_row(
                "SELECT hash FROM ValidPaths WHERE path = ?",
                [&logical],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    }
}

fn basename(store_path: &str) -> &str {
    store_path
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A chroot store with `paths` registered (`(path, nar hash)`), as nix
    /// lays one out.
    pub(crate) fn fake_store(root: &Path, paths: &[(&str, &str)]) {
        std::fs::create_dir_all(root.join("nix/var/nix/db")).unwrap();
        let db = Connection::open(root.join("nix/var/nix/db/db.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE ValidPaths (id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, hash TEXT NOT NULL)",
        )
        .unwrap();
        for (path, hash) in paths {
            std::fs::create_dir_all(root.join("nix/store").join(basename(path))).unwrap();
            db.execute(
                "INSERT INTO ValidPaths (path, hash) VALUES (?, ?)",
                [path, hash],
            )
            .unwrap();
        }
    }

    const A: &str = "sha256:1b8m03r63zqhnjf7l5wnldhh7c134ap5vpj0850ymkq1iyzicy5s";
    const B: &str = "sha256:0000000000000000000000000000000000000000000000000000";

    #[test]
    fn a_present_path_is_reused_only_with_the_same_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-bash";
        // The store records the hash in base16, the image in nix32: one hash.
        let hex = format!(
            "sha256:{}",
            rig_nix::hash::parse_sha256(A)
                .unwrap()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        fake_store(dir.path(), &[(path, &hex)]);
        let store = StoreTarget::chroot(dir.path());
        assert!(store.reuse(path, A).unwrap());
        let err = store.reuse(path, B).unwrap_err();
        assert!(err.message.contains("other content"), "{}", err.message);
        assert!(!store
            .reuse("/nix/store/zyxwvsrqpnmlkjihgfdcba9876543210-new", B)
            .unwrap());
        // On disk but not registered: nix copy replaces it.
        std::fs::create_dir_all(
            dir.path()
                .join("nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-stray"),
        )
        .unwrap();
        assert!(!store
            .reuse("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-stray", B)
            .unwrap());
    }
}
