//! Runtime domain: sessions, backends, filesystem, ACP, triggers, secret-guard,
//! and the web data the server renders. The server binary lives in
//! `rig-runtime`.

pub mod acp;
pub mod acp_catalog;
pub mod acp_work;
pub mod analytics;
pub mod backends;
pub mod beneath;
pub mod bwrap;
pub mod config;
pub(crate) mod constant_time;
pub mod dev_env;
pub mod gc;
pub mod harness_runner;
pub mod home_mounts;
pub mod homes;
pub mod jwt;
pub mod lifecycle;
pub mod lines;
pub mod log;
pub mod sandbox;
pub mod secret_guard;
pub mod session;
pub mod session_context;
pub mod session_create;
pub mod session_dns;
pub mod session_files;
pub mod session_fs;
pub mod session_git;
pub mod session_lifecycle;
pub mod session_logs;
pub mod session_mcp;
pub mod session_names;
pub mod session_net;
pub mod session_ns;
pub mod session_origin;
pub mod session_overlay;
pub mod session_part;
pub mod session_processes;
pub mod session_secrets;
pub mod session_services;
pub mod session_turn;
pub mod session_view;
pub mod sessions;
pub mod store;
pub mod token_bags;
pub mod tokens;
pub mod transcripts;
pub mod triggers;
pub mod tty;
pub mod version;
pub mod web;
pub mod workdir_claims;

/// Test-only support shared across this crate's modules.
///
/// `NixBackend::resolve_image_outputs` resolves repositories through
/// `load_user_repositories()`, which reads the process-global `RIG_USER_CONFIG`.
/// That is the only seam the backend exposes, and `#[test]` functions in one
/// crate share a process and run in parallel, so any test that points it at a
/// stub repository must hold this lock for the whole span in which it is set.
/// Two tests doing so concurrently would each see the other's repository.
#[cfg(test)]
pub(crate) mod test_support {
    use std::ffi::OsString;

    /// Serializes tests that mutate `RIG_USER_CONFIG`. Pair with [`EnvVarGuard`].
    pub(crate) fn repo_config_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Sets `RIG_USER_CONFIG` to `path` and restores the previous value on drop,
    /// so a panicking test cannot leave the variable pointing at its stub repo.
    pub(crate) struct EnvVarGuard {
        previous: Option<OsString>,
    }

    impl EnvVarGuard {
        pub(crate) fn set_config(path: &std::path::Path) -> Self {
            let previous = rig_core::core::env::var_os("RIG_USER_CONFIG");
            std::env::set_var("RIG_USER_CONFIG", path);
            Self { previous }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("RIG_USER_CONFIG", value),
                None => std::env::remove_var("RIG_USER_CONFIG"),
            }
        }
    }

    // Registry fixtures shared by the session capability modules.
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use rig_core::core::error::RigError;
    use rig_core::core::time::now_rfc3339_millis;
    use serde_json::Value;

    use crate::backends::Backend;
    use crate::session::{SessionRecord, SessionSpec, SessionStatus};
    use crate::sessions::{LifecycleDefaults, SessionRegistry};
    use crate::store::SessionStore;
    use rig_core::session_wire::SessionLifecycle;

    pub(crate) fn registry() -> (tempfile::TempDir, Arc<SessionRegistry>) {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .unwrap();
        (dir, registry)
    }

    pub(crate) fn running_session(registry: &SessionRegistry, id: &str) -> SessionRecord {
        let mut record = SessionRecord::new(id.into(), None, "a".into(), "nix".into(), "t".into());
        record.status = SessionStatus::Running;
        registry.db.upsert(&record).unwrap();
        record
    }

    /// The one `SessionSpec` literal these tests build from.
    pub(crate) fn session_spec(id: String, name: &str, agent: String) -> SessionSpec {
        SessionSpec {
            id,
            name: Some(name.into()),
            agent,
            backend: "nix".into(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: Default::default(),
            workspace: None,
            pull: Default::default(),
            home_seed: None,
            bag: None,
            creator_token: None,
            trigger_key: None,
        }
    }

    pub(crate) fn spec_named(name: &str) -> SessionSpec {
        session_spec(
            uuid::Uuid::new_v4().to_string(),
            name,
            "agency-developer".into(),
        )
    }

    pub(crate) fn message() -> Value {
        serde_json::json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}})
    }

    /// One pause point: `pass` tells the test it arrived, then waits until
    /// the test releases it. `Notify` keeps a permit, so either side may go
    /// first.
    #[derive(Default)]
    pub(crate) struct Gate {
        pub(crate) arrived: tokio::sync::Notify,
        pub(crate) release: tokio::sync::Notify,
    }

    impl Gate {
        async fn pass(&self) {
            self.arrived.notify_one();
            self.release.notified().await;
        }
    }

    /// What the test sees of [`FakeBackend`]. Every start (`create`,
    /// `resume`, `ensure_started`) waits at `start`; the first `stop` waits at
    /// `first_stop` when there is one.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) start: Gate,
        pub(crate) first_stop: Option<Gate>,
        /// `resume` starts, then fails: a start that leaves processes behind.
        pub(crate) fail_resume: bool,
        pub(crate) stopped: AtomicBool,
        pub(crate) started: AtomicBool,
        pub(crate) stops_after_start: std::sync::atomic::AtomicUsize,
    }

    impl Fake {
        fn mark_started(&self, record: &mut SessionRecord, status: SessionStatus) {
            self.started.store(true, Ordering::SeqCst);
            record.status = status;
        }

        /// How many times the backend was stopped after a start finished: what
        /// stopping the processes that start left behind looks like here.
        pub(crate) fn stops_after_start(&self) -> usize {
            self.stops_after_start.load(Ordering::SeqCst)
        }
    }

    pub(crate) struct FakeBackend(Arc<Fake>);

    #[async_trait::async_trait]
    impl Backend for FakeBackend {
        fn id(&self) -> &'static str {
            "fake"
        }

        fn capabilities(&self) -> crate::backends::Capabilities {
            crate::backends::Capabilities::nix()
        }

        async fn create(&self, spec: &SessionSpec) -> Result<SessionRecord, RigError> {
            self.0.start.pass().await;
            let mut record = SessionRecord::new(
                spec.id.clone(),
                spec.name.clone(),
                spec.agent.clone(),
                spec.backend.clone(),
                now_rfc3339_millis(),
            );
            record.set_bag(spec.bag.as_ref());
            self.0.mark_started(&mut record, SessionStatus::Idle);
            Ok(record)
        }

        async fn resume(&self, record: &mut SessionRecord) -> Result<(), RigError> {
            self.0.start.pass().await;
            self.0.mark_started(record, SessionStatus::Idle);
            if self.0.fail_resume {
                return Err(RigError::new("service 'flue' exited with code 1"));
            }
            Ok(())
        }

        async fn ensure_started(&self, record: &mut SessionRecord) -> Result<(), RigError> {
            self.0.start.pass().await;
            self.0.mark_started(record, SessionStatus::Running);
            Ok(())
        }

        async fn stop(&self, record: &mut SessionRecord) -> Result<(), RigError> {
            if let Some(gate) = &self.0.first_stop {
                if !self.0.stopped.swap(true, Ordering::SeqCst) {
                    gate.pass().await;
                }
            }
            if self.0.started.load(Ordering::SeqCst) {
                self.0.stops_after_start.fetch_add(1, Ordering::SeqCst);
            }
            record.status = SessionStatus::Stopped;
            Ok(())
        }
    }

    /// A registry whose backend `key` is the fake, keeping transcripts for
    /// `retention`.
    pub(crate) fn fake_registry(
        retention: Duration,
        key: &'static str,
        fake: Fake,
    ) -> (tempfile::TempDir, Arc<SessionRegistry>, Arc<Fake>) {
        let (dir, mut registry) = registry();
        let fake = Arc::new(fake);
        Arc::get_mut(&mut registry)
            .expect("sole owner")
            .backends
            .insert(key, Box::new(FakeBackend(fake.clone())));
        registry.set_transcript_retention(retention);
        (dir, registry, fake)
    }

    /// Give the registry a bridge of its own: the shared one's store is swapped
    /// by every other test that opens a registry.
    pub(crate) fn own_bridge(registry: &mut Arc<SessionRegistry>) {
        let registry = Arc::get_mut(registry).expect("sole owner");
        registry.bridge =
            crate::acp::AcpBridge::new(crate::session_logs::SessionLogStore::new(1024));
        registry.bridge.set_store(registry.db.clone());
    }

    /// A settled session on backend `backend`, named `review-mr-42`.
    pub(crate) fn live_session(
        registry: &SessionRegistry,
        backend: &str,
        status: SessionStatus,
    ) -> SessionRecord {
        let mut record = SessionRecord::new(
            uuid::Uuid::new_v4().to_string(),
            Some("review-mr-42".into()),
            "agency-developer".into(),
            backend.into(),
            now_rfc3339_millis(),
        );
        record.status = status;
        assert!(registry.db.upsert(&record).unwrap());
        record
    }

    pub(crate) fn assert_unreachable(registry: &SessionRegistry, id: &str) {
        assert!(registry.resolve(id).unwrap().is_none());
        assert!(registry.resolve("review-mr-42").unwrap().is_none());
        assert!(registry.list().unwrap().is_empty());
    }

    /// Delete a session while its create is still running, then let the
    /// create finish.
    pub(crate) async fn delete_while_creating(
        retention: Duration,
    ) -> (
        tempfile::TempDir,
        Arc<SessionRegistry>,
        Arc<Fake>,
        SessionSpec,
    ) {
        let (dir, registry, fake) = fake_registry(retention, "fake", Fake::default());
        let mut spec = spec_named("review-mr-42");
        spec.backend = "fake".into();
        registry.begin_create(&mut spec).unwrap();
        let create = tokio::spawn({
            let registry = registry.clone();
            let spec = spec.clone();
            async move { registry.run_create(spec).await }
        });

        assert!(registry.delete(&spec.id).await.unwrap());
        fake.start.release.notify_one();
        create.await.unwrap();
        (dir, registry, fake, spec)
    }

    /// An unbound ACP session on the fake backend.
    pub(crate) fn unbound(registry: &SessionRegistry) -> SessionRecord {
        registry
            .begin_unbound(
                &uuid::Uuid::new_v4().to_string(),
                "fake",
                None,
                Some("/home/dev/project".into()),
            )
            .expect("unbound")
    }

    pub(crate) fn store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let mut record =
            SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());
        record.status = SessionStatus::Idle;
        store.upsert(&record).unwrap();
        (dir, store)
    }

    pub(crate) fn status(store: &SessionStore) -> SessionStatus {
        store.get("s1").unwrap().unwrap().status
    }

    pub(crate) fn archived_record(store: &SessionStore, home: &str, keep: Vec<String>) {
        let mut record = store.get("s1").unwrap().unwrap();
        record.status = SessionStatus::Archived;
        record.fs = Some(crate::session_fs::SessionFs {
            home_dir: home.to_string(),
            workdir_host_path: format!("{home}/../workdir"),
            guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
            root_store_path: "/nix/store/x".into(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        record.lifecycle = Some(SessionLifecycle {
            idle_timeout_ms: 1,
            recycle_after_ms: 1,
            retention_ms: 0,
            keep_paths: keep,
            persistent_home: false,
        });
        store.upsert(&record).unwrap();
    }

    /// The tenant identities a record holds: a token's bag (jti), an opaque
    /// creator token, a tokenless trigger's key.
    pub(crate) fn owned(record: &mut SessionRecord, trigger: Option<&str>, creator: Option<&str>) {
        record.trigger_key = trigger.map(str::to_string);
        record.creator_token = creator.map(str::to_string);
    }

    pub(crate) fn tenants(record: &SessionRecord) -> Vec<String> {
        crate::session_secrets::tenants_of_session(record)
    }
}
