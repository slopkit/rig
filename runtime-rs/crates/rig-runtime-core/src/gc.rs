//! Orphan session / workdir / store cleanup by timestamp.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GcReport {
    pub sessions: usize,
    pub workdirs: usize,
    pub store_paths: usize,
    pub recycled: usize,
    /// Per-session Nix overlays dropped from sessions recycled before recycle
    /// removed them. Left out of the JSON when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub recycled_nix: usize,
    /// Deleted sessions whose kept transcript outlived
    /// `RIG_TRANSCRIPT_RETENTION_MS`. Left out of the JSON when zero, so
    /// `POST /v1/gc` answers as before on a runtime that keeps none.
    #[serde(skip_serializing_if = "is_zero")]
    pub transcripts: usize,
    /// T3 server versions dropped from `cache/t3` ([`crate::t3::cache`]).
    /// Left out of the JSON when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub t3_versions: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Names from `(name, mtime)` whose mtime is older than `grace`.
pub fn stale_entries(
    entries: &[(String, SystemTime)],
    now: SystemTime,
    grace: Duration,
) -> Vec<String> {
    entries
        .iter()
        .filter(|(_, mtime)| {
            now.duration_since(*mtime)
                .map(|age| age >= grace)
                .unwrap_or(false)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// The shared store's lock. A pull, an import, a create and an agent
/// resolve hold it for reading while they install into or root paths of
/// `store/nix/store`; a GC pass holds it for writing while it computes what
/// is unreferenced and deletes it, so it never deletes a path an install
/// has written but not yet recorded.
pub fn store_lock() -> &'static tokio::sync::RwLock<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::RwLock<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::RwLock::new(()))
}

fn in_flight() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<String>>> {
    static ROOTS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
    > = std::sync::OnceLock::new();
    ROOTS.get_or_init(Default::default)
}

/// Keep `roots` (store paths) live for session `id` until
/// [`release_roots`]: a create resolves them under [`store_lock`] but names
/// them in its record only when it writes it, after the clone and the start.
/// Until then no record references them, and a root older than GC's grace (a
/// reused image) would be deleted under the starting session. Call it with
/// the store lock still held.
pub fn hold_roots(id: &str, roots: &[&str]) {
    let roots = roots
        .iter()
        .filter(|root| !root.is_empty())
        .map(|root| root.to_string())
        .collect();
    in_flight()
        .lock()
        .expect("in-flight roots")
        .insert(id.to_string(), roots);
}

/// Drop what [`hold_roots`] held for `id`: its record is written (or the
/// create failed).
pub fn release_roots(id: &str) {
    in_flight().lock().expect("in-flight roots").remove(id);
}

/// Every root a create in flight holds ([`hold_roots`]).
pub fn in_flight_roots() -> Vec<String> {
    in_flight()
        .lock()
        .expect("in-flight roots")
        .values()
        .flatten()
        .cloned()
        .collect()
}

/// Releases a session's held roots when dropped: the create path holds one
/// from start to the record write, whichever way it returns.
pub struct HeldRoots(pub String);

impl Drop for HeldRoots {
    fn drop(&mut self) {
        release_roots(&self.0);
    }
}

pub fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

pub fn list_dir(path: &std::path::Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionRecord, SessionStatus};
    use crate::session_fs::SessionFs;
    use crate::sessions::{LifecycleDefaults, SessionRegistry};
    use crate::store::SessionStore;
    use rig_core::core::card::ArtifactCard;
    use rig_core::core::image_ref::ImageKind;
    use rig_core::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
    use std::sync::Arc;

    #[test]
    fn stale_entries_respects_grace() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let entries = vec![
            ("old".to_string(), now - Duration::from_secs(7200)),
            ("new".to_string(), now - Duration::from_secs(60)),
        ];
        assert_eq!(
            stale_entries(&entries, now, Duration::from_secs(3600)),
            vec!["old".to_string()]
        );
    }

    fn registry(data_dir: &std::path::Path) -> Arc<SessionRegistry> {
        SessionRegistry::new(
            data_dir,
            data_dir,
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap()
    }

    fn record(
        id: &str,
        status: SessionStatus,
        recycled_at: Option<&str>,
        fs: Option<SessionFs>,
    ) -> SessionRecord {
        let mut record = SessionRecord::new(id.into(), None, "a".into(), "nix".into(), "t".into());
        record.status = status;
        record.recycled_at = recycled_at.map(str::to_string);
        record.fs = fs;
        record
    }

    fn fs_for(workdir: &str, root_store_path: &str) -> SessionFs {
        SessionFs {
            home_dir: String::new(),
            workdir_host_path: workdir.to_string(),
            guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
            root_store_path: root_store_path.to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        }
    }

    // Grace zero makes every freshly created dir stale, so the only thing that
    // can retain an entry is its DB reference.

    #[test]
    fn gc_pass_retains_a_session_dir_with_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let kept = dir.path().join("sessions/kept");
        let orphan = dir.path().join("sessions/orphan");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&orphan).unwrap();
        store
            .upsert(&record("kept", SessionStatus::Stopped, None, None))
            .unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(
            kept.exists(),
            "a session dir with a DB row must be retained"
        );
        assert!(!orphan.exists(), "an orphan session dir must be removed");
        assert_eq!(report.sessions, 1);
    }

    #[test]
    fn gc_pass_retains_a_referenced_workdir() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let kept = dir.path().join("workdirs/ref");
        let orphan = dir.path().join("workdirs/orphan");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&orphan).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Stopped,
                None,
                Some(fs_for(&kept.to_string_lossy(), "")),
            ))
            .unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(kept.exists(), "a referenced workdir must be retained");
        assert!(!orphan.exists(), "an unreferenced workdir must be removed");
        assert_eq!(report.workdirs, 1);
    }

    #[test]
    fn gc_pass_retains_a_referenced_store_basename() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        let kept = store_dir.join("abc123");
        let orphan = store_dir.join("orphanhash");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&orphan).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Stopped,
                None,
                Some(fs_for("", "/nix/store/abc123")),
            ))
            .unwrap();

        // Fake closure: a root's closure is the root itself.
        let report = reg.gc_pass_with(Duration::ZERO, Duration::ZERO, |roots| Some(roots.clone()));

        assert!(
            kept.exists(),
            "a store path referenced by a session must be retained"
        );
        assert!(
            !orphan.exists(),
            "an unreferenced store path must be removed"
        );
        assert_eq!(report.store_paths, 1);
    }

    /// A create holds its roots from resolve to the record write; GC keeps
    /// them however old they are, and drops them once released.
    #[test]
    fn gc_pass_skips_the_roots_of_a_create_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        // Unique to this test: the in-flight set is process-wide.
        let root = store_dir.join("inflight-root-7c1d");
        let home = store_dir.join("inflight-home-7c1d");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        super::hold_roots(
            "creating-7c1d",
            &[
                "/nix/store/inflight-home-7c1d",
                "/nix/store/inflight-root-7c1d",
            ],
        );
        reg.gc_pass_with(Duration::ZERO, Duration::ZERO, |roots| Some(roots.clone()));
        assert!(
            root.exists() && home.exists(),
            "an in-flight create's roots are kept"
        );

        drop(super::HeldRoots("creating-7c1d".into()));
        reg.gc_pass_with(Duration::ZERO, Duration::ZERO, |roots| Some(roots.clone()));
        assert!(
            !root.exists() && !home.exists(),
            "released, nothing names them"
        );
    }

    #[test]
    fn gc_pass_retains_a_store_path_referenced_only_by_a_pulled_image() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let mut db = open_rig_db(dir.path()).unwrap();
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "deepwriter".into(),
            tag: "latest".into(),
            repo: "https://repo.slopkit.dev".into(),
            image: "https://repo.slopkit.dev/agents/deepwriter/tags/latest".into(),
            ..Default::default()
        };
        record_pulled_image(
            &mut db,
            &PulledImage {
                image: card.image.clone(),
                card,
                store_path: Some("/nix/store/imgroot".into()),
                materialize_store_path: Some("/nix/store/imghome".into()),
            },
        )
        .unwrap();

        let store_dir = dir.path().join("store/nix/store");
        let kept = store_dir.join("imgroot");
        let kept_home = store_dir.join("imghome");
        let orphan = store_dir.join("orphanhash");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&kept_home).unwrap();
        std::fs::create_dir_all(&orphan).unwrap();

        // No session references any store path; the image index alone must keep
        // its rows.
        let report = reg.gc_pass_with(Duration::ZERO, Duration::ZERO, |roots| Some(roots.clone()));

        assert!(kept.exists(), "an image-index store path must be retained");
        assert!(
            kept_home.exists(),
            "an image-index materialize path must be retained"
        );
        assert!(
            !orphan.exists(),
            "an unreferenced store path must be removed"
        );
        assert_eq!(report.store_paths, 1);
    }

    #[test]
    fn gc_pass_skips_store_gc_when_closure_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        let kept = store_dir.join("abc123");
        let orphan = store_dir.join("orphanhash");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&orphan).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Stopped,
                None,
                Some(fs_for("", "/nix/store/abc123")),
            ))
            .unwrap();

        let report = reg.gc_pass_with(Duration::ZERO, Duration::ZERO, |_| None);

        assert!(
            kept.exists() && orphan.exists(),
            "store GC must fail closed and delete nothing when closure is unknown"
        );
        assert_eq!(report.store_paths, 0);
    }

    /// A Nix database at `db` registering `paths`, each with its references.
    fn nix_db(db: &std::path::Path, paths: &[(&str, &[&str])]) {
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch(
            "CREATE TABLE ValidPaths (id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL,
                registrationTime INTEGER NOT NULL DEFAULT 1);
             CREATE TABLE Refs (referrer INTEGER NOT NULL, reference INTEGER NOT NULL);",
        )
        .unwrap();
        for (path, _) in paths {
            conn.execute(
                "INSERT INTO ValidPaths (path) VALUES (?1)",
                [format!("/nix/store/{path}")],
            )
            .unwrap();
        }
        for (path, refs) in paths {
            for reference in *refs {
                conn.execute(
                    "INSERT INTO Refs SELECT a.id, b.id FROM ValidPaths a, ValidPaths b \
                     WHERE a.path = ?1 AND b.path = ?2",
                    [
                        format!("/nix/store/{path}"),
                        format!("/nix/store/{reference}"),
                    ],
                )
                .unwrap();
            }
        }
    }

    fn pull_image_row(data_dir: &std::path::Path, name: &str, store_path: &str) {
        let mut db = open_rig_db(data_dir).unwrap();
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: name.into(),
            tag: "latest".into(),
            repo: "https://repo.slopkit.dev".into(),
            image: format!("https://repo.slopkit.dev/agents/{name}/tags/latest"),
            ..Default::default()
        };
        record_pulled_image(
            &mut db,
            &PulledImage {
                image: card.image.clone(),
                card,
                store_path: Some(store_path.into()),
                materialize_store_path: None,
            },
        )
        .unwrap();
    }

    #[test]
    fn an_index_entry_no_store_holds_does_not_stop_the_store_gc() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        for path in ["root", "dep", "forkdep", "orphan"] {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        nix_db(
            &dir.path().join("store/nix/var/nix/db/db.sqlite"),
            &[
                ("root", &["dep"]),
                ("dep", &[]),
                ("forkdep", &[]),
                ("orphan", &[]),
            ],
        );
        // A fork's root lives in its overlay, registered in its own database,
        // and needs a path of the shared lower store.
        nix_db(
            &dir.path().join("sessions/fork/nix/state/db/db.sqlite"),
            &[("forkroot", &["forkdep"]), ("forkdep", &[])],
        );
        store
            .upsert(&record(
                "live",
                SessionStatus::Idle,
                None,
                Some(fs_for("", "/nix/store/root")),
            ))
            .unwrap();
        store
            .upsert(&record(
                "fork",
                SessionStatus::Idle,
                None,
                Some(fs_for("", "/nix/store/forkroot")),
            ))
            .unwrap();
        // The index names a path that was never realized here.
        pull_image_row(dir.path(), "echo", "/nix/store/kit-layer-echo-root");

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        for kept in ["root", "dep", "forkdep"] {
            assert!(store_dir.join(kept).exists(), "{kept} is still needed");
        }
        assert!(
            !store_dir.join("orphan").exists(),
            "nothing needs the orphan"
        );
        assert_eq!(report.store_paths, 1);
    }

    #[test]
    fn a_root_in_the_store_that_no_database_registers_keeps_everything() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        for path in ["unregistered", "orphan"] {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        nix_db(
            &dir.path().join("store/nix/var/nix/db/db.sqlite"),
            &[("orphan", &[])],
        );
        pull_image_row(dir.path(), "echo", "/nix/store/unregistered");

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(
            store_dir.join("orphan").exists(),
            "its references are unknown, so the pass deletes nothing"
        );
        assert_eq!(report.store_paths, 0);
    }

    fn set_registered(db: &std::path::Path, path: &str, secs: i64) {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute(
            "UPDATE ValidPaths SET registrationTime = ?1 WHERE path = ?2",
            rusqlite::params![secs, format!("/nix/store/{path}")],
        )
        .unwrap();
    }

    fn registered(db: &std::path::Path, path: &str) -> bool {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.query_row(
            "SELECT count(*) FROM ValidPaths WHERE path = ?1",
            [format!("/nix/store/{path}")],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            > 0
    }

    fn now_secs() -> i64 {
        chrono::Utc::now().timestamp()
    }

    #[test]
    fn a_path_installed_within_grace_keeps_its_closure_and_the_rest_is_unregistered() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        let db = dir.path().join("store/nix/var/nix/db/db.sqlite");
        for path in ["fresh", "olddep", "orphan", ".links", "orphan.lock"] {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        nix_db(
            &db,
            &[("fresh", &["olddep"]), ("olddep", &[]), ("orphan", &[])],
        );
        // Nix leaves every mtime at 1; only the registration time tells a
        // path a pull just installed, and that pull has not recorded it yet.
        set_registered(&db, "fresh", now_secs());
        set_registered(&db, "olddep", now_secs() - 7200);
        set_registered(&db, "orphan", now_secs() - 7200);

        let report = reg.gc_pass(Duration::from_secs(3600), Duration::ZERO);

        assert!(store_dir.join("fresh").exists());
        assert!(store_dir.join("olddep").exists(), "the fresh path needs it");
        assert!(!store_dir.join("orphan").exists());
        assert!(
            store_dir.join(".links").exists() && store_dir.join("orphan.lock").exists(),
            "Nix's own entries are not store paths"
        );
        assert!(registered(&db, "fresh") && registered(&db, "olddep"));
        assert!(
            !registered(&db, "orphan"),
            "a deleted path leaves the database in the same step"
        );
        assert_eq!(report.store_paths, 1);
    }

    /// A stopped session `id` created at `created` (seconds) whose overlay
    /// database is whatever `plant` puts at `db`.
    fn broken_session_gc(plant: impl Fn(&std::path::Path, &std::path::Path)) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        let db = dir.path().join("store/nix/var/nix/db/db.sqlite");
        for path in ["early", "late"] {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        nix_db(&db, &[("early", &[]), ("late", &[])]);
        set_registered(&db, "early", now_secs() - 3 * 3600);
        set_registered(&db, "late", now_secs() - 2 * 3600);
        let mut broken = record("broken", SessionStatus::Stopped, None, None);
        broken.created_at = chrono::DateTime::from_timestamp(now_secs() - 9000, 0)
            .unwrap()
            .to_rfc3339();
        store.upsert(&broken).unwrap();
        let session_db = dir.path().join("sessions/broken/nix/state/db/db.sqlite");
        std::fs::create_dir_all(session_db.parent().unwrap()).unwrap();
        plant(&session_db, dir.path());

        let report = reg.gc_pass(Duration::from_secs(3600), Duration::ZERO);

        assert!(
            store_dir.join("early").exists(),
            "the session may reference what was there when it ran"
        );
        assert!(
            !store_dir.join("late").exists(),
            "one broken session database does not stop the pass"
        );
        assert_eq!(report.store_paths, 1);
        assert!(!dir.path().join(".gc-scratch").exists());
    }

    #[test]
    fn a_fifo_session_database_does_not_stall_or_stop_the_store_gc() {
        broken_session_gc(|db, _| {
            let path = std::ffi::CString::new(db.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        });
    }

    #[test]
    fn a_symlinked_session_database_is_not_followed() {
        broken_session_gc(|db, data| {
            std::os::unix::fs::symlink(data.join("store/nix/var/nix/db/db.sqlite"), db).unwrap();
        });
    }

    #[test]
    fn a_hard_linked_session_database_is_refused() {
        broken_session_gc(|db, data| {
            let other = data.join("sessions/broken/other.sqlite");
            nix_db(&other, &[]);
            std::fs::hard_link(&other, db).unwrap();
        });
    }

    #[test]
    fn a_garbage_session_database_is_refused() {
        broken_session_gc(|db, _| std::fs::write(db, b"not a database").unwrap());
    }

    #[test]
    fn gc_pass_keeps_recycled_state_and_row_when_retention_zero() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let state = dir.path().join("sessions/s1/state");
        std::fs::create_dir_all(&state).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Recycled,
                Some("2020-01-01T00:00:00.000Z"),
                None,
            ))
            .unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(state.exists(), "retention 0 must keep recycled state");
        assert!(
            store.get("s1").unwrap().is_some(),
            "retention 0 must keep the recycled DB row"
        );
        assert_eq!(report.recycled, 0);
    }

    #[test]
    fn gc_pass_drops_the_nix_overlay_of_a_recycled_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let session = dir.path().join("sessions/s1");
        std::fs::create_dir_all(session.join("state")).unwrap();
        std::fs::create_dir_all(session.join("nix/upper/abc-source")).unwrap();
        std::fs::write(session.join("nix/upper/abc-source/f"), "x").unwrap();
        let live = dir.path().join("sessions/s2");
        std::fs::create_dir_all(live.join("nix/upper")).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Recycled,
                Some("2020-01-01T00:00:00.000Z"),
                None,
            ))
            .unwrap();
        store
            .upsert(&record("s2", SessionStatus::Running, None, None))
            .unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(!session.join("nix").exists(), "recycled overlay must go");
        assert!(session.join("state").exists(), "recycled state stays");
        assert!(live.join("nix/upper").exists(), "a live overlay stays");
        assert_eq!(report.recycled_nix, 1);
    }

    #[test]
    fn gc_pass_positive_retention_removes_expired_recycled_state_and_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let state = dir.path().join("sessions/s1/state");
        std::fs::create_dir_all(&state).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Recycled,
                Some("2020-01-01T00:00:00.000Z"),
                None,
            ))
            .unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::from_millis(1));

        assert!(!state.exists(), "expired recycled state must be removed");
        assert!(
            store.get("s1").unwrap().is_none(),
            "the expired recycled DB row (and transcript) must be deleted"
        );
        assert_eq!(report.recycled, 1);
    }

    fn update() -> serde_json::Value {
        serde_json::json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}})
    }

    #[test]
    fn gc_pass_purges_tombstones_past_the_transcript_window() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        reg.set_transcript_retention(Duration::from_secs(3600));
        for id in ["old", "new"] {
            store
                .upsert(&record(id, SessionStatus::Idle, None, None))
                .unwrap();
            store
                .append_session_update(id, "2020-01-01T00:00:00.000Z", &update())
                .unwrap();
            std::fs::create_dir_all(dir.path().join("sessions").join(id)).unwrap();
        }
        assert!(store.tombstone("old", "2020-01-01T00:00:00.000Z").unwrap());
        assert!(store
            .tombstone("new", &rig_core::core::time::now_rfc3339_millis())
            .unwrap());

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert_eq!(report.transcripts, 1);
        assert!(
            store.session_updates("old").unwrap().is_empty(),
            "an expired transcript is purged"
        );
        assert_eq!(
            store.session_updates("new").unwrap().len(),
            1,
            "a transcript inside its window is kept"
        );
        // A tombstone is not a live session: its working state goes as an
        // orphan's does.
        assert!(!dir.path().join("sessions/old").exists());
        assert!(!dir.path().join("sessions/new").exists());
        assert_eq!(report.sessions, 2);
    }

    #[test]
    fn gc_pass_without_transcript_retention_purges_every_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        store
            .upsert(&record("s1", SessionStatus::Idle, None, None))
            .unwrap();
        store
            .append_session_update("s1", "2026-12-09T09:00:00.000Z", &update())
            .unwrap();
        // Left by an earlier run that kept transcripts; this one keeps none.
        assert!(store
            .tombstone("s1", &rig_core::core::time::now_rfc3339_millis())
            .unwrap());

        // Dated in the future, as after a clock step-back.
        store
            .upsert(&record("s2", SessionStatus::Idle, None, None))
            .unwrap();
        assert!(store.tombstone("s2", "9000-01-01T00:00:00.000Z").unwrap());

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert_eq!(report.transcripts, 2);
        assert!(store.session_updates("s1").unwrap().is_empty());
        assert!(!store.is_tombstone("s2").unwrap());
    }

    #[test]
    fn gc_pass_keeps_an_expired_recycled_transcript_for_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        reg.set_transcript_retention(Duration::from_secs(3600));
        let state = dir.path().join("sessions/s1/state");
        std::fs::create_dir_all(&state).unwrap();
        store
            .upsert(&record(
                "s1",
                SessionStatus::Recycled,
                Some("2020-01-01T00:00:00.000Z"),
                None,
            ))
            .unwrap();
        store
            .append_session_update("s1", "2020-01-01T00:00:00.000Z", &update())
            .unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::from_millis(1));

        assert!(!state.exists(), "expired recycled state is removed");
        assert!(store.get("s1").unwrap().is_none());
        assert_eq!(report.recycled, 1);
        assert_eq!(
            store.session_updates("s1").unwrap().len(),
            1,
            "the transcript waits out its own window"
        );
        assert_eq!(report.transcripts, 0);
    }

    #[test]
    fn a_report_without_purged_transcripts_serializes_as_before() {
        assert_eq!(
            serde_json::to_value(GcReport::default()).unwrap(),
            serde_json::json!({"sessions": 0, "workdirs": 0, "store_paths": 0, "recycled": 0})
        );
        let report = GcReport {
            transcripts: 2,
            ..GcReport::default()
        };
        assert_eq!(serde_json::to_value(&report).unwrap()["transcripts"], 2);
    }
}
