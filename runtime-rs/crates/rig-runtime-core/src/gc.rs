//! Orphan session / workdir / store cleanup by timestamp.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GcReport {
    pub sessions: usize,
    pub workdirs: usize,
    pub store_paths: usize,
    pub recycled: usize,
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
}
