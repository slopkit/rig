//! A store path that is already present is reused only when it holds what the
//! incoming image says it holds, and a trusted registry's image is never
//! blocked by a path someone else planted first.
//!
//! Most store paths are input-addressed: their name is not a hash of their
//! content. So whoever puts a path into a shared store first decides what it
//! contains for everyone after: an upload (`POST /v1/images`), an import, an
//! OCI pull from any registry, or a fork of a session's overlay could plant
//! `/nix/store/<hash>-bash`, and a trusted image naming the same path would
//! run it, because every installer skipped present paths unread. Copies also
//! run with `require-sigs false`, so no signature stood in for the check.
//!
//! Every install compares a present path's NAR hash, as the store's own
//! database registered it (nix verified the NAR against it on the way in),
//! with the hash the incoming image names for it. The same hash is the same
//! content and the path is reused.
//!
//! A chroot store also records who installed each path
//! (`nix/var/rig/path-sources.sqlite`): a pull from a registry the operator
//! trusts ([`TRUSTED_REGISTRIES_ENV`], `repo.slopkit.dev` by default) or
//! anything else (uploads, imports, OCI pulls, other hosts). On a conflict:
//!
//! | installing        | present path recorded as | outcome                         |
//! |-------------------|--------------------------|---------------------------------|
//! | trusted pull      | untrusted                | evict it (and its referrers), fetch |
//! | trusted pull      | trusted, or no record    | fail closed                     |
//! | anything else     | any                      | fail closed                     |
//!
//! So an upload can never replace or block a trusted image's path, and an
//! untrusted install never evicts anything. Paths installed before the record
//! existed have none and fail closed on a conflict; an operator removes them.
//! A trusted pull marks every closure path it checked trusted (an untrusted
//! record with the same content is upgraded); an untrusted install records
//! only the paths it copied. A path it reuses keeps its record; one it copies
//! in was absent, so an older record of that name is replaced.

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
    /// Who installed each path ([`PathSource`]); chroot stores only.
    pub sources: Option<PathBuf>,
}

/// `RIG_TRUSTED_REGISTRIES`: hosts whose HTTPS pulls may evict a conflicting
/// path an untrusted install put in the store (`,` or `;` separated; default
/// `repo.slopkit.dev`).
pub const TRUSTED_REGISTRIES_ENV: &str = "RIG_TRUSTED_REGISTRIES";

/// The default [`TRUSTED_REGISTRIES_ENV`].
pub const DEFAULT_TRUSTED_REGISTRIES: &str = "repo.slopkit.dev";

/// Whether an HTTPS pull of `image` (its card URL or ref) comes from a
/// registry the operator trusts. Anything but `https://<trusted host>/…` is
/// untrusted: OCI refs, other hosts, uploads, imports.
pub fn is_trusted_pull(image: &str) -> bool {
    let list = crate::core::env::var(TRUSTED_REGISTRIES_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TRUSTED_REGISTRIES.to_string());
    trusted_in(&list, image)
}

fn trusted_in(list: &str, image: &str) -> bool {
    let Some(rest) = image
        .get(..8)
        .filter(|head| head.eq_ignore_ascii_case("https://"))
        .map(|_| &image[8..])
    else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty()
        && list
            .split([',', ';'])
            .map(str::trim)
            .any(|trusted| !trusted.is_empty() && trusted.eq_ignore_ascii_case(host))
}

/// What an install does with one path of its image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Absent (or on disk but unregistered): copy it.
    Install,
    /// Present with the same content: keep it.
    Reuse,
    /// Present with other content an untrusted install put there, and this
    /// is a trusted pull: delete it, then copy it.
    Evict,
}

/// Who installed a path, as the store's record says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathSource {
    Trusted,
    Untrusted,
}

impl StoreTarget {
    /// A chroot store (`local?root=<root>`): `<root>/nix/store` and
    /// `<root>/nix/var/nix/db`.
    pub fn chroot(root: &Path) -> Self {
        Self {
            db: root.join("nix/var/nix/db/db.sqlite"),
            dirs: vec![root.join("nix/store")],
            sources: Some(root.join("nix/var/rig/path-sources.sqlite")),
        }
    }

    /// A session's overlay store: the shared store's paths below, the
    /// session's upper above, and the session's own database (`<state>/db`).
    pub fn overlay(lower: &Path, upper: &Path, state: &Path) -> Self {
        Self {
            db: state.join("db/db.sqlite"),
            dirs: vec![lower.to_path_buf(), upper.to_path_buf()],
            sources: None,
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
    /// registered with other content. What every untrusted install asks.
    pub fn reuse(&self, store_path: &str, nar_hash: &str) -> Result<bool, RigError> {
        Ok(self.decide(store_path, nar_hash, false)? == Decision::Reuse)
    }

    /// What to do with `store_path` for an image naming it with `nar_hash`;
    /// `trusted` is a pull from a trusted registry ([`is_trusted_pull`]). An
    /// error when the path holds other content that may not be evicted.
    pub fn decide(
        &self,
        store_path: &str,
        nar_hash: &str,
        trusted: bool,
    ) -> Result<Decision, RigError> {
        if !self.exists(store_path) {
            return Ok(Decision::Install);
        }
        let Some(recorded) = self.recorded_hash(store_path)? else {
            return Ok(Decision::Install);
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
        if want == have {
            return Ok(Decision::Reuse);
        }
        if trusted && self.source(store_path)? == Some(PathSource::Untrusted) {
            return Ok(Decision::Evict);
        }
        Err(RigError::new(format!(
            "{store_path} is already in this store with other content ({} there, {} in this image): another upload, import, fork or registry put it there first. The image does not run over it; an operator can remove the path",
            rig_nix::hash::to_sri(&have),
            rig_nix::hash::to_sri(&want),
        )))
    }

    /// The present paths of `(path, nar_hash)` a trusted pull (`trusted`)
    /// must evict before it copies; an error when one may not be.
    pub fn plan<'a>(
        &self,
        infos: impl IntoIterator<Item = (&'a str, &'a str)>,
        trusted: bool,
    ) -> Result<Vec<String>, RigError> {
        let mut evict = Vec::new();
        for (path, hash) in infos {
            if self.decide(path, hash, trusted)? == Decision::Evict {
                evict.push(format!("/nix/store/{}", basename(path)));
            }
        }
        Ok(evict)
    }

    /// Delete `paths` and whatever refers to them from this chroot store
    /// (`root`), and forget their records. Returns what was deleted.
    pub fn evict(&self, root: &Path, paths: &[String]) -> Result<Vec<String>, RigError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let deleted =
            rig_nix::cache::delete_with_referrers(&format!("local?root={}", root.display()), paths)
                .map_err(|e| RigError::new(e.message))?;
        if let Some(mut db) = self.sources_db()? {
            let tx = db.transaction()?;
            for path in &deleted {
                tx.execute("DELETE FROM path_source WHERE path = ?", [path])?;
            }
            tx.commit()?;
        }
        Ok(deleted)
    }

    /// Record who installed `paths`. Trusted marks every path trusted
    /// (upgrading an untrusted record); untrusted adds a record only where
    /// there is none, never downgrading one. A store without records (an
    /// overlay) records nothing. One transaction: all of `paths` or none, and
    /// one disk sync instead of one per path.
    pub fn record<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a str>,
        source: PathSource,
        label: &str,
    ) -> Result<(), RigError> {
        let Some(mut db) = self.sources_db()? else {
            return Ok(());
        };
        let sql = match source {
            PathSource::Trusted => {
                "INSERT INTO path_source (path, trusted, source) VALUES (?1, 1, ?2)
                 ON CONFLICT(path) DO UPDATE SET trusted = 1, source = excluded.source"
            }
            PathSource::Untrusted => {
                "INSERT OR IGNORE INTO path_source (path, trusted, source) VALUES (?1, 0, ?2)"
            }
        };
        let tx = db.transaction()?;
        for path in paths {
            let logical = format!("/nix/store/{}", basename(path));
            tx.execute(sql, [logical.as_str(), label])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Mark what an install is about to copy as untrusted: a path the store
    /// does not hold gets new content, so whatever was recorded for an earlier
    /// one of that name no longer applies. Every installer calls it before its
    /// copy, so one cut short never leaves its content under an older trusted
    /// record; a trusted pull upgrades its paths afterwards ([`Self::record`]).
    /// A path the store holds is reused and keeps its record.
    pub fn claim_untrusted<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a str>,
        label: &str,
    ) -> Result<(), RigError> {
        let Some(mut db) = self.sources_db()? else {
            return Ok(());
        };
        let tx = db.transaction()?;
        for path in paths {
            if self.registered(path) {
                continue;
            }
            tx.execute(
                "INSERT INTO path_source (path, trusted, source) VALUES (?1, 0, ?2)
                 ON CONFLICT(path) DO UPDATE SET trusted = 0, source = excluded.source",
                [&format!("/nix/store/{}", basename(path)), label],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The image ref whose trusted pull installed `store_path`; `None` when
    /// anything else did, or nothing is recorded.
    pub fn trusted_pull(&self, store_path: &str) -> Result<Option<String>, RigError> {
        if !self.sources.as_ref().is_some_and(|path| path.is_file()) {
            return Ok(None);
        }
        let Some(db) = self.sources_db()? else {
            return Ok(None);
        };
        Ok(db
            .query_row(
                "SELECT source FROM path_source WHERE path = ? AND trusted = 1",
                [&format!("/nix/store/{}", basename(store_path))],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Who installed `store_path`, when the store recorded it.
    pub fn source(&self, store_path: &str) -> Result<Option<PathSource>, RigError> {
        let Some(path) = &self.sources else {
            return Ok(None);
        };
        if !path.is_file() {
            return Ok(None);
        }
        let Some(db) = self.sources_db()? else {
            return Ok(None);
        };
        let logical = format!("/nix/store/{}", basename(store_path));
        let trusted: Option<i64> = db
            .query_row(
                "SELECT trusted FROM path_source WHERE path = ?",
                [&logical],
                |row| row.get(0),
            )
            .optional()?;
        Ok(trusted.map(|t| {
            if t == 0 {
                PathSource::Untrusted
            } else {
                PathSource::Trusted
            }
        }))
    }

    /// Forget who installed every path the store no longer holds. An
    /// untrusted install never downgrades a record, so a trusted one that
    /// outlives its path would vouch for whatever is put there next. Call it
    /// with no install running (the runtime's GC pass). Returns how many
    /// records went.
    pub fn forget_absent(&self) -> Result<usize, RigError> {
        if !self.sources.as_ref().is_some_and(|path| path.is_file()) {
            return Ok(0);
        }
        let Some(mut db) = self.sources_db()? else {
            return Ok(0);
        };
        let recorded = db
            .prepare("SELECT path FROM path_source")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let tx = db.transaction()?;
        let mut forgotten = 0;
        for path in recorded.iter().filter(|path| !self.exists(path)) {
            forgotten += tx.execute("DELETE FROM path_source WHERE path = ?", [path])?;
        }
        tx.commit()?;
        Ok(forgotten)
    }

    fn sources_db(&self) -> Result<Option<Connection>, RigError> {
        let Some(path) = &self.sources else {
            return Ok(None);
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS path_source (path TEXT PRIMARY KEY, trusted INTEGER NOT NULL, source TEXT NOT NULL)",
        )?;
        Ok(Some(db))
    }

    /// Whether the store has registered any path (so a copy may reuse one).
    pub fn holds_any(&self) -> Result<bool, RigError> {
        if !self.db.is_file() {
            return Ok(false);
        }
        let db = Connection::open_with_flags(
            &self.db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        Ok(db
            .query_row("SELECT 1 FROM ValidPaths LIMIT 1", [], |_| Ok(()))
            .optional()?
            .is_some())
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

    #[test]
    fn only_a_trusted_pull_evicts_and_only_an_untrusted_path() {
        let dir = tempfile::tempdir().unwrap();
        let planted = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-bash";
        let pulled = "/nix/store/1123456789abcdfghijklmnpqrsvwxyz-glibc";
        let legacy = "/nix/store/2123456789abcdfghijklmnpqrsvwxyz-zlib";
        fake_store(dir.path(), &[(planted, B), (pulled, B), (legacy, B)]);
        let store = StoreTarget::chroot(dir.path());
        store
            .record([planted], PathSource::Untrusted, "upload")
            .unwrap();
        store
            .record([pulled], PathSource::Trusted, "https://repo")
            .unwrap();
        // Same content: reused by anyone.
        assert_eq!(store.decide(planted, B, true).unwrap(), Decision::Reuse);
        assert_eq!(store.decide(planted, B, false).unwrap(), Decision::Reuse);
        // Other content an upload put there: a trusted pull evicts it...
        assert_eq!(store.decide(planted, A, true).unwrap(), Decision::Evict);
        // ...and nothing else may, nor replace a pulled or unrecorded path.
        assert!(store.decide(planted, A, false).is_err());
        assert!(store.decide(pulled, A, true).is_err());
        assert!(store.decide(pulled, A, false).is_err());
        assert!(store.decide(legacy, A, true).is_err());
        assert_eq!(
            store
                .decide("/nix/store/3123456789abcdfghijklmnpqrsvwxyz-new", A, false)
                .unwrap(),
            Decision::Install
        );
        assert_eq!(
            store.plan([(planted, A), (pulled, B)], true).unwrap(),
            vec![planted.to_string()]
        );
        assert!(store.plan([(planted, A), (legacy, A)], true).is_err());
        // An overlay records nothing and so never evicts.
        let overlay = StoreTarget::overlay(&dir.path().join("nix/store"), dir.path(), dir.path());
        assert_eq!(overlay.source(planted).unwrap(), None);
    }

    #[test]
    fn records_upgrade_to_trusted_and_never_downgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-bash";
        fake_store(dir.path(), &[]);
        let store = StoreTarget::chroot(dir.path());
        assert_eq!(store.source(path).unwrap(), None);
        store
            .record([path], PathSource::Untrusted, "upload")
            .unwrap();
        assert_eq!(store.source(path).unwrap(), Some(PathSource::Untrusted));
        store
            .record([path], PathSource::Trusted, "https://repo")
            .unwrap();
        assert_eq!(store.source(path).unwrap(), Some(PathSource::Trusted));
        store
            .record([path], PathSource::Untrusted, "upload")
            .unwrap();
        assert_eq!(store.source(path).unwrap(), Some(PathSource::Trusted));
    }

    fn many_paths(count: usize) -> Vec<String> {
        (0..count)
            .map(|i| format!("/nix/store/{i:032}-path"))
            .collect()
    }

    #[test]
    fn a_changed_label_reaches_every_path() {
        let dir = tempfile::tempdir().unwrap();
        let store = StoreTarget::chroot(dir.path());
        let paths = many_paths(50);
        for image in ["https://repo/a", "https://repo/b"] {
            store
                .record(paths.iter().map(String::as_str), PathSource::Trusted, image)
                .unwrap();
            for path in &paths {
                assert_eq!(store.trusted_pull(path).unwrap().as_deref(), Some(image));
            }
        }
    }

    #[test]
    fn a_failed_record_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = StoreTarget::chroot(dir.path());
        let paths = many_paths(3);
        // The store refuses the last path only.
        let db = store.sources_db().unwrap().unwrap();
        db.execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE INSERT ON path_source WHEN NEW.path = '{}'
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
            paths[2]
        ))
        .unwrap();
        for source in [PathSource::Untrusted, PathSource::Trusted] {
            let err = store
                .record(paths.iter().map(String::as_str), source, "https://repo")
                .unwrap_err();
            assert!(err.message.contains("refused"), "{}", err.message);
            for path in &paths {
                assert_eq!(store.source(path).unwrap(), None, "{path}");
            }
        }
    }

    #[test]
    fn concurrent_records_both_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let store = StoreTarget::chroot(dir.path());
        let paths = many_paths(100);
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for image in ["https://repo/a", "https://repo/b"] {
                let (store, paths, start) = (&store, &paths, &start);
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..5 {
                        store
                            .record(paths.iter().map(String::as_str), PathSource::Trusted, image)
                            .unwrap();
                    }
                });
            }
        });
        // One transaction each: the last one names every path.
        let last = store.trusted_pull(&paths[0]).unwrap();
        assert!(last.is_some());
        for path in &paths {
            assert_eq!(store.trusted_pull(path).unwrap(), last, "{path}");
        }
    }

    #[test]
    fn a_record_does_not_outlive_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let kept = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kept";
        let gone = "/nix/store/1123456789abcdfghijklmnpqrsvwxyz-gone";
        fake_store(dir.path(), &[(kept, A)]);
        let store = StoreTarget::chroot(dir.path());
        assert_eq!(store.forget_absent().unwrap(), 0, "nothing recorded yet");
        store
            .record([kept, gone], PathSource::Trusted, "https://repo")
            .unwrap();
        assert_eq!(store.forget_absent().unwrap(), 1);
        assert_eq!(store.source(kept).unwrap(), Some(PathSource::Trusted));
        // What an upload then puts there is the upload's.
        store
            .record([gone], PathSource::Untrusted, "upload")
            .unwrap();
        assert_eq!(store.source(gone).unwrap(), Some(PathSource::Untrusted));
        assert_eq!(store.trusted_pull(gone).unwrap(), None);
        assert_eq!(
            store.trusted_pull(kept).unwrap().as_deref(),
            Some("https://repo")
        );
    }

    #[test]
    fn a_path_an_install_copies_in_loses_an_older_trusted_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-home";
        let held = "/nix/store/1123456789abcdfghijklmnpqrsvwxyz-held";
        fake_store(dir.path(), &[(held, A)]);
        let store = StoreTarget::chroot(dir.path());
        store
            .record([path, held], PathSource::Trusted, "https://repo")
            .unwrap();
        store.claim_untrusted([path, held], "upload").unwrap();
        // What the store holds is reused, not copied: its record stays.
        assert_eq!(store.source(held).unwrap(), Some(PathSource::Trusted));
        assert_eq!(store.source(path).unwrap(), Some(PathSource::Untrusted));
        assert_eq!(store.trusted_pull(path).unwrap(), None);
        // An untrusted pull's own record afterwards changes nothing; a
        // trusted one vouches for the path again.
        store
            .record([path], PathSource::Untrusted, "https://other")
            .unwrap();
        assert_eq!(store.trusted_pull(path).unwrap(), None);
        store
            .record([path], PathSource::Trusted, "https://repo")
            .unwrap();
        assert!(store.trusted_pull(path).unwrap().is_some());
    }

    #[test]
    fn only_https_pulls_from_listed_hosts_are_trusted() {
        let list = "repo.slopkit.dev; Mirror.example";
        assert!(trusted_in(
            list,
            "https://repo.slopkit.dev/agents/x/tags/latest"
        ));
        assert!(trusted_in(
            list,
            "HTTPS://mirror.example/agents/x/tags/latest"
        ));
        for image in [
            "https://repo.slopkit.dev.evil.example/agents/x/tags/latest",
            "https://evil.example/agents/x/tags/latest",
            "http://repo.slopkit.dev/agents/x/tags/latest",
            "oci://repo.slopkit.dev/x:latest",
            "repo.slopkit.dev/x:latest",
            "upload/jwt_a/x:latest",
            "x:local",
        ] {
            assert!(!trusted_in(list, image), "{image}");
        }
    }
}
