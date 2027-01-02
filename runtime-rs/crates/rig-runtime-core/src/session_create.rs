//! Session create and agent binding: creating a session, binding an agent to
//! an unbound ACP session, rebinding before the first turn, picking the inner
//! model, and settling the create.

use std::path::Path;
use std::sync::Arc;

use rig_core::core::error::RigError;
use rig_core::core::time::now_rfc3339_millis;

use crate::log::runtime_log;
use crate::session::{SessionRecord, SessionSpec, SessionStatus};
use crate::session_lifecycle::read_lifecycle;
use crate::session_names::{allocate_from_base, image_name_base};
use crate::sessions::SessionRegistry;

/// How long the runtime waits for a harness to switch its model.
const HARNESS_MODEL_TIMEOUT_MS: u64 = 30_000;

impl SessionRegistry {
    /// Begin a create: assign id/name, persist a `creating` record, and return
    /// it. The caller runs [`Self::run_create`] in the background.
    ///
    /// Refuses a name that only a home login gives ([`Self::begin_home`]).
    pub fn begin_create(&self, spec: &mut SessionSpec) -> Result<SessionRecord, RigError> {
        if let Some(name) = spec
            .name
            .as_ref()
            .filter(|name| self.homes().reserves(name))
        {
            return Err(RigError::new(format!(
                "session name '{name}' is reserved for a personal home"
            )));
        }
        self.begin(spec)
    }

    /// [`Self::begin_create`] for the personal home of the token that logged in
    /// with a home login. The caller has computed its name from that token.
    pub fn begin_home(&self, spec: &mut SessionSpec) -> Result<SessionRecord, RigError> {
        self.begin(spec)
    }

    /// `base` or the first free name after it. Not the name of a home: `base`
    /// comes from an agent's name, which anyone chooses.
    pub(crate) fn free_name(
        &self,
        base: &str,
        mut taken: std::collections::HashSet<String>,
    ) -> Result<String, RigError> {
        if self.homes().reserves(base) {
            taken.insert(base.to_string());
        }
        allocate_from_base(base, &taken)
            .ok_or_else(|| RigError::new(format!("could not allocate a session name for '{base}'")))
    }

    fn begin(&self, spec: &mut SessionSpec) -> Result<SessionRecord, RigError> {
        if !self.backends.contains_key(spec.backend.as_str()) {
            return Err(RigError::new(format!("unknown backend '{}'", spec.backend)));
        }
        let taken = self.take_names()?;
        let name = match spec.name.clone() {
            Some(name) => {
                if taken.contains(&name) {
                    return Err(RigError::new(format!(
                        "session name '{name}' already exists"
                    )));
                }
                name
            }
            None => self.free_name(&image_name_base(&spec.agent).map_err(RigError::new)?, taken)?,
        };
        spec.name = Some(name.clone());
        let mut record = SessionRecord::new(
            spec.id.clone(),
            Some(name),
            spec.agent.clone(),
            spec.backend.clone(),
            now_rfc3339_millis(),
        );
        record.work = spec.work.clone();
        record.workdir = spec.workdir.clone();
        record.env = spec.env.clone();
        record.own_as(spec);
        record.workspace = spec.workspace.clone();
        self.db.upsert(&record)?;
        crate::analytics::begin_session(&record);
        Ok(record)
    }

    /// Persist an ACP session that has no agent yet: a row and nothing else.
    ///
    /// It keeps what the eventual create needs (backend, workdir, the client's
    /// path) and starts nothing, so an editor probe costs one row until the
    /// reaper takes it.
    pub fn begin_unbound(
        &self,
        id: &str,
        backend: &str,
        workdir: Option<rig_core::session_wire::WorkdirSpec>,
        guest_workdir: Option<String>,
    ) -> Result<SessionRecord, RigError> {
        if !self.backends.contains_key(backend) {
            return Err(RigError::new(format!("unknown backend '{backend}'")));
        }
        let mut record = SessionRecord::new(
            id.to_string(),
            None,
            String::new(),
            backend.to_string(),
            now_rfc3339_millis(),
        );
        record.status = SessionStatus::Unbound;
        record.workdir = workdir;
        record.acp = Some(rig_core::session_wire::AcpBinding {
            selectable: true,
            inner_model: None,
            guest_workdir,
            created_by: None,
        });
        self.db.upsert(&record)?;
        Ok(record)
    }

    /// Whether a session has run (or is running) a turn: the point after
    /// which its agent is fixed.
    ///
    /// The first update of a turn is the user's prompt, written to the
    /// transcript as the turn starts, so a stored update is the mark.
    pub fn has_run_a_turn(&self, id: &str) -> bool {
        self.bridge.flush(id);
        self.bridge.active_turn(id).is_some() || self.db.has_session_updates(id).unwrap_or(true)
    }

    /// Give an ACP session its agent, and start it.
    ///
    /// An unbound session is created from what [`Self::begin_unbound`] kept. A
    /// bound one that has not run a turn is rebound: its processes stop, the
    /// home the old agent materialized goes, and the same session id is
    /// created again with the new agent. Callers check the lock
    /// ([`Self::has_run_a_turn`]); this does not refuse.
    ///
    /// Returns the `creating` record at once; the create runs in the
    /// background, holding the session's create lock, so a second bind waits
    /// for this one to settle instead of racing it.
    pub async fn bind_agent(
        self: &Arc<Self>,
        id: &str,
        agent: &str,
        inner_model: Option<String>,
    ) -> Result<SessionRecord, RigError> {
        let guard = self.lock_for(id).lock_owned().await;
        let mut record = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        let mut acp = record.acp.clone().unwrap_or_default();
        let guest_workdir = record
            .fs
            .as_ref()
            .map(|fs| fs.guest_workdir().to_string())
            .or_else(|| acp.guest_workdir.clone());
        if record.status != SessionStatus::Unbound {
            if let Some(backend) = self.backends.get(record.backend.as_str()) {
                let runtime = self.runtime_lock(id);
                let _runtime = runtime.lock().await;
                if let Err(err) = backend.stop(&mut record).await {
                    runtime_log(format!(
                        "session {id} stop before rebinding failed: {}",
                        err.message
                    ));
                }
            }
            crate::analytics::complete_session(&record);
            // The home, the per-session store and a cloned workdir belong to
            // the old agent. A host or persistent workdir lives elsewhere and
            // is kept.
            rig_core::registry::local_images::remove_store_path(
                &self.data_dir.join("sessions").join(id),
            );
            crate::session_logs::session_log_store().clear(id);
            self.bridge.clear(id);
        }
        let mut taken = self.take_names()?;
        if let Some(own) = &record.name {
            taken.remove(own);
        }
        let name = self.free_name(&image_name_base(agent).map_err(RigError::new)?, taken)?;
        acp.inner_model = inner_model;
        acp.guest_workdir = guest_workdir.clone();
        record.agent = agent.to_string();
        record.name = Some(name.clone());
        record.status = SessionStatus::Creating;
        record.error = None;
        record.fs = None;
        record.sandbox = None;
        record.lifecycle = None;
        record.image_digest = None;
        record.pending_turn = None;
        record.acp = Some(acp);
        if !self.db.upsert(&record)? {
            return Err(RigError::new(format!("session '{id}' not found")));
        }
        crate::analytics::begin_session(&record);
        let spec = SessionSpec {
            id: id.to_string(),
            name: Some(name),
            agent: agent.to_string(),
            backend: record.backend.clone(),
            work: None,
            workdir: record.workdir.clone(),
            guest_workdir,
            env: record.env.clone(),
            workspace: record.workspace.clone(),
            pull: None,
            home_seed: None,
            bag: record.session_bag(),
            creator_token: record.creator_token.clone(),
            // The tenant a tokenless trigger created it for: a rebind keeps it,
            // or the session would start as the runtime's operator.
            trigger_key: record.trigger_key.clone(),
        };
        let this = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            this.run_create_locked(spec).await;
        });
        Ok(record)
    }

    /// Record the harness model picked for a bound session, and tell its
    /// harness when one is connected. A session still being created gets it
    /// when its harness starts ([`Self::after_start`]).
    ///
    /// `None` (the bare agent) puts the harness back on the model it started
    /// with.
    pub async fn set_inner_model(
        &self,
        id: &str,
        model: Option<String>,
    ) -> Result<SessionRecord, RigError> {
        let record = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        let previous = record.acp.as_ref().and_then(|acp| acp.inner_model.clone());
        if previous == model {
            return Ok(record);
        }
        // Ask the harness first: a model it refuses is not recorded.
        if let Some(client) = crate::session_services::get_acp_work(id) {
            let target = model
                .clone()
                .or_else(|| client.models().and_then(|models| models.initial));
            if let Some(target) = target {
                client.set_model(&target, HARNESS_MODEL_TIMEOUT_MS).await?;
            }
        }
        // Re-read: a turn may have written the record while the harness
        // answered.
        let mut record = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        record.acp.get_or_insert_with(Default::default).inner_model = model;
        self.db.upsert(&record)?;
        Ok(record)
    }

    /// What follows a harness (re)start: remember the models it offers for the
    /// catalog, and put it on the session's picked model.
    pub(crate) async fn after_start(&self, record: &SessionRecord) {
        let Some(client) = crate::session_services::get_acp_work(&record.id) else {
            return;
        };
        if let Some(models) = client.models() {
            if !record.agent.is_empty() {
                self.models.record(
                    &record.agent,
                    record.image_digest.as_deref(),
                    &models.models,
                );
            }
        }
        let inner = self
            .db
            .get(&record.id)
            .ok()
            .flatten()
            .and_then(|fresh| fresh.acp)
            .and_then(|acp| acp.inner_model);
        if let Some(model) = inner {
            if let Err(err) = client.set_model(&model, HARNESS_MODEL_TIMEOUT_MS).await {
                runtime_log(format!(
                    "session {} cannot switch its harness to {model}: {}",
                    record.id, err.message
                ));
            }
        }
    }

    /// Begin and run a create, returning the settled record.
    pub async fn create(&self, spec: &mut SessionSpec) -> Result<SessionRecord, RigError> {
        self.begin_create(spec)?;
        Ok(self.run_create(spec.clone()).await)
    }

    /// Create and start the session, then persist and enqueue initial work.
    /// Returns the settled (or failed) record.
    pub async fn run_create(&self, spec: SessionSpec) -> SessionRecord {
        let lock = self.lock_for(&spec.id);
        let _guard = lock.lock().await;
        self.run_create_locked(spec).await
    }

    /// [`Self::run_create`] for a caller that holds the session's create lock.
    async fn run_create_locked(&self, spec: SessionSpec) -> SessionRecord {
        // Its token may have been revoked before the create got the lock: a
        // session that was retired stays so.
        if let Ok(Some(stored)) = self.db.get(&spec.id) {
            if stored.status != SessionStatus::Creating {
                return stored;
            }
        }
        // The roots the backend holds while it creates (`gc::hold_roots`) are
        // released once the record that names them is written, or the create
        // failed: on every return below.
        let _held = crate::gc::HeldRoots(spec.id.clone());
        let label = spec.name.clone().unwrap_or_else(|| spec.id.clone());
        let Some(backend) = self.backends.get(spec.backend.as_str()) else {
            return self.fail_create(&spec.id, format!("unknown backend '{}'", spec.backend));
        };
        let created = backend.create(&spec).await;
        match created {
            Ok(mut record) => {
                if let Some(fs) = &record.fs {
                    let lc = read_lifecycle(Path::new(&fs.home_dir), self.lifecycle_defaults);
                    record.lifecycle = Some(lc);
                }
                record.last_active_at = Some(now_rfc3339_millis());
                // Who created the session is the spec's, whatever the
                // backend copied.
                record.creator_token = spec.creator_token.clone();
                record.trigger_key = spec.trigger_key.clone();
                if record.token_jti.is_none() {
                    record.set_bag(spec.bag.as_ref());
                }
                // Write under the runtime lock, which a tombstoning DELETE
                // holds from its stop to its tombstone, and a token that takes
                // the session over: the write lands either before (and that stop sees what the create started) or
                // after (and is refused).
                let written = {
                    let runtime = self.runtime_lock(&record.id);
                    let _runtime = runtime.lock().await;
                    if let Ok(Some(stored)) = self.db.get(&record.id) {
                        record.keep_from(stored);
                    }
                    let written = self.db.upsert(&record);
                    if matches!(written, Ok(false)) {
                        // Deleted while it was being created: stop what the
                        // create just started, and run no work.
                        self.stop_deleted(backend.as_ref(), &mut record, "its create")
                            .await;
                    }
                    written
                };
                match written {
                    Ok(true) => {}
                    Ok(false) => return record,
                    Err(err) => {
                        runtime_log(format!("session {label} persist failed: {}", err.message))
                    }
                }
                runtime_log(format!(
                    "session {label} created status={}",
                    record.status.as_str()
                ));
                crate::analytics::settle_session(&record);
                self.after_start(&record).await;
                if let Some(work) = record.work.clone().filter(|w| w.prompt.is_some()) {
                    if let Err(err) = self.enqueue_turn(record.clone(), work).await {
                        runtime_log(format!(
                            "session {label} initial work not started: {}",
                            err.message
                        ));
                    }
                }
                record
            }
            Err(err) => {
                runtime_log(format!("session {label} create failed: {}", err.message));
                let failed = self.fail_create(&spec.id, err.message);
                crate::analytics::settle_session(&failed);
                failed
            }
        }
    }

    fn fail_create(&self, session_id: &str, message: String) -> SessionRecord {
        let mut current = self.db.get(session_id).ok().flatten().unwrap_or_else(|| {
            SessionRecord::new(
                session_id.to_string(),
                None,
                String::new(),
                "nix".into(),
                String::new(),
            )
        });
        current.status = SessionStatus::Failed;
        current.error = Some(message);
        let _ = self.db.upsert(&current);
        current
    }

    /// Wait until a `creating` session settles (poll; no readiness latch).
    pub async fn when_settled(&self, session_id: &str, timeout_ms: u64) -> SessionRecord {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            match self.db.get(session_id) {
                Ok(Some(record)) if record.status != SessionStatus::Creating => return record,
                Ok(Some(record)) if std::time::Instant::now() >= deadline => return record,
                _ => {}
            }
            if std::time::Instant::now() >= deadline {
                return self.db.get(session_id).ok().flatten().unwrap_or_else(|| {
                    SessionRecord::new(
                        session_id.to_string(),
                        None,
                        String::new(),
                        "nix".into(),
                        String::new(),
                    )
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

pub(crate) fn spec_from_record(record: &SessionRecord) -> Option<SessionSpec> {
    record.log_missing_secrets();
    Some(SessionSpec {
        id: record.id.clone(),
        name: record.name.clone(),
        agent: record.agent.clone(),
        backend: record.backend.clone(),
        work: record.work.clone(),
        workdir: record.workdir.clone(),
        guest_workdir: record
            .fs
            .as_ref()
            .map(|fs| fs.guest_workdir().to_string())
            .or_else(|| {
                record
                    .acp
                    .as_ref()
                    .and_then(|acp| acp.guest_workdir.clone())
            }),
        env: record.env.clone(),
        workspace: record.workspace.clone(),
        pull: Default::default(),
        home_seed: None,
        bag: record.session_bag(),
        creator_token: record.creator_token.clone(),
        // Every tenant identity the record holds, so a recreate (recovery,
        // renewal after recycling) starts it as the same tenant.
        trigger_key: record.trigger_key.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::*;
    use crate::sessions::LifecycleDefaults;
    use crate::test_support::*;
    #[tokio::test]
    async fn an_unbound_session_owns_nothing_until_an_agent_is_picked() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let record = unbound(&registry);
        assert_eq!(record.status, SessionStatus::Unbound);
        assert!(record.agent.is_empty() && record.fs.is_none() && record.name.is_none());
        assert!(!fake.started.load(Ordering::SeqCst), "nothing started");
        assert!(
            registry.resume(&record.id).await.is_err(),
            "an unbound session has nothing to resume"
        );
        assert_eq!(
            registry.stop(&record.id).await.unwrap().status,
            SessionStatus::Unbound,
            "closing it stops nothing"
        );

        fake.start.release.notify_one();
        let bound = registry
            .bind_agent(&record.id, "echo", Some("small".into()))
            .await
            .expect("bind");
        assert_eq!(bound.status, SessionStatus::Creating);
        assert_eq!(bound.agent, "echo");
        assert_eq!(bound.name.as_deref(), Some("echo"));
        let settled = registry.when_settled(&record.id, 5_000).await;
        assert_eq!(settled.status, SessionStatus::Idle);
        assert_eq!(settled.agent, "echo");
        let acp = settled.acp.expect("acp state survives the create");
        assert!(acp.selectable);
        assert_eq!(acp.inner_model.as_deref(), Some("small"));
        assert_eq!(acp.guest_workdir.as_deref(), Some("/home/dev/project"));
    }

    /// The token that opened an unbound session brings its bag; the bind's
    /// create carries it into the session, where the start puts the values in
    /// env and writes the declared file secrets.
    #[tokio::test]
    async fn a_bind_carries_the_creating_tokens_bag_into_the_session() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let record = unbound(&registry);
        let bag = crate::session::SessionBag {
            jti: "j1".into(),
            values: [
                ("GITLAB_TOKEN".to_string(), "glpat-bag".to_string()),
                ("CODEX_AUTH".to_string(), "{\"t\":1}".to_string()),
            ]
            .into(),
        };
        let adopted = registry.adopt_bag(&record.id, &bag).unwrap().unwrap();
        assert_eq!(adopted.token_jti.as_deref(), Some("j1"));
        let other = crate::session::SessionBag {
            jti: "j2".into(),
            values: Default::default(),
        };
        let kept = registry.adopt_bag(&record.id, &other).unwrap().unwrap();
        assert_eq!(
            kept.token_jti.as_deref(),
            Some("j1"),
            "another token cannot take it"
        );

        fake.start.release.notify_one();
        registry
            .bind_agent(&record.id, "echo", None)
            .await
            .expect("bind");
        let settled = registry.when_settled(&record.id, 5_000).await;
        assert_eq!(settled.status, SessionStatus::Idle);
        assert_eq!(settled.token_jti.as_deref(), Some("j1"));

        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(crate::session_secrets::SECRET_FILES_JSON),
            r#"{ "CODEX_AUTH": { "file": ".codex/auth.json" } }"#,
        )
        .unwrap();
        let env = crate::session_secrets::session_secret_env(&settled, home.path());
        assert!(env.contains(&("GITLAB_TOKEN".to_string(), "glpat-bag".to_string())));
        assert!(env.iter().all(|(name, _)| name != "CODEX_AUTH"));
        crate::session_secrets::write_secret_files(&settled, home.path());
        assert_eq!(
            std::fs::read_to_string(home.path().join(".codex/auth.json")).unwrap(),
            "{\"t\":1}"
        );
    }

    #[tokio::test]
    async fn a_rebind_before_the_first_turn_replaces_the_agent() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let record = unbound(&registry);
        fake.start.release.notify_one();
        registry
            .bind_agent(&record.id, "echo", None)
            .await
            .expect("bind");
        assert_eq!(
            registry.when_settled(&record.id, 5_000).await.status,
            SessionStatus::Idle
        );
        assert!(!registry.has_run_a_turn(&record.id));

        fake.start.release.notify_one();
        registry
            .bind_agent(&record.id, "deepwriter", Some("large".into()))
            .await
            .expect("rebind");
        let settled = registry.when_settled(&record.id, 5_000).await;
        assert_eq!(settled.agent, "deepwriter");
        assert_eq!(settled.name.as_deref(), Some("deepwriter"));
        assert_eq!(
            settled.acp.and_then(|acp| acp.inner_model).as_deref(),
            Some("large")
        );
        assert_eq!(fake.stops_after_start(), 1, "the old agent was stopped");

        registry
            .db
            .append_session_update(&record.id, &now_rfc3339_millis(), &message())
            .unwrap();
        assert!(
            registry.has_run_a_turn(&record.id),
            "a turn fixes the agent"
        );
    }

    #[tokio::test]
    async fn a_create_that_settles_after_a_tombstone_is_stopped_and_stays_unreachable() {
        let (_dir, registry, fake, spec) = delete_while_creating(Duration::from_secs(3600)).await;
        assert_eq!(
            fake.stops_after_start(),
            1,
            "the processes the late create started are stopped"
        );
        assert_unreachable(&registry, &spec.id);
    }

    #[tokio::test]
    async fn a_create_that_settles_after_a_delete_without_retention_comes_back_as_before() {
        // Retention 0 is unchanged: the late upsert re-inserts the row, so the
        // session stays reachable and a second DELETE can tear it down.
        let (_dir, registry, fake, spec) = delete_while_creating(Duration::ZERO).await;
        assert_eq!(fake.stops_after_start(), 0);
        assert_eq!(
            registry.resolve(&spec.id).unwrap().unwrap().status,
            SessionStatus::Idle
        );
    }

    /// Recovery (`recover_one`) and every recreate build the spec here.
    #[test]
    fn a_spec_rebuilt_from_a_record_keeps_every_tenant_identity() {
        let mut record = SessionRecord::new(
            "s".into(),
            Some("n".into()),
            "a".into(),
            "nix".into(),
            "t".into(),
        );
        owned(
            &mut record,
            Some("slack-agent:slack:webhooks/slack"),
            Some("tok-1"),
        );
        record.set_bag(Some(&crate::session::SessionBag {
            jti: "j1".into(),
            values: Default::default(),
        }));
        let spec = spec_from_record(&record).unwrap();
        assert_eq!(
            spec.trigger_key.as_deref(),
            Some("slack-agent:slack:webhooks/slack")
        );
        assert_eq!(spec.creator_token.as_deref(), Some("tok-1"));
        assert_eq!(spec.bag.map(|bag| bag.jti).as_deref(), Some("j1"));
    }

    #[tokio::test]
    async fn a_rebound_session_keeps_its_trigger_tenant() {
        let (_dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "fake", Fake::default());
        let mut record = unbound(&registry);
        owned(&mut record, Some("slack-agent:slack:webhooks/slack"), None);
        registry.db.upsert(&record).unwrap();
        fake.start.release.notify_one();
        registry
            .bind_agent(&record.id, "echo", None)
            .await
            .expect("bind");
        let settled = registry.when_settled(&record.id, 5_000).await;
        assert_eq!(settled.status, SessionStatus::Idle);
        assert_eq!(
            settled.trigger_key.as_deref(),
            Some("slack-agent:slack:webhooks/slack")
        );
        fake.start.release.notify_one();
        registry
            .bind_agent(&record.id, "deepwriter", None)
            .await
            .expect("rebind");
        let settled = registry.when_settled(&record.id, 5_000).await;
        assert_eq!(settled.agent, "deepwriter");
        assert_eq!(
            crate::session_secrets::tenants_of_session(&settled),
            ["trigger:slack-agent:slack:webhooks/slack"]
        );
    }

    /// One HTTP server on a std thread answering every request with `status` and
    /// `body`. Returns its base URL.
    fn stub_repo(status: &'static str, body: &'static str) -> String {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub repo");
        let port = listener.local_addr().expect("stub address").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = stream else { return };
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// A catalog-only agent whose repository has no `card.json` must settle as
    /// `failed` with the pull error, not hang in `creating` and not panic.
    ///
    /// `NixBackend` resolves repositories through `load_user_repositories()`,
    /// which reads the process-global `RIG_USER_CONFIG`; that is the only seam
    /// the backend exposes today. `backends/nix.rs` has a sibling test that does
    /// the same, and both live in this crate's one test binary, so the lock is
    /// what keeps them from reading each other's stub repository.
    ///
    /// Plain `#[test]` driving its own current-thread runtime: a
    /// `std::sync::MutexGuard` held across `.await` trips clippy's
    /// `await_holding_lock`, which `-D warnings` makes fatal.
    #[test]
    fn a_create_against_a_404_repository_settles_as_failed() {
        use crate::test_support::{repo_config_lock, EnvVarGuard};
        let _lock = repo_config_lock();
        let dir = tempfile::tempdir().unwrap();
        let repo = stub_repo("404 Not Found", "nope");
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, format!("repositories = [\"{repo}\"]\n")).unwrap();
        let _env = EnvVarGuard::set_config(&cfg);
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        let mut spec = session_spec(
            "1a1a1a1a-0000-4000-8000-000000000000".to_string(),
            "stub-repo-failure",
            format!("{repo}/agents/ghost/tags/latest"),
        );
        registry.begin_create(&mut spec).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let settled = runtime.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(60),
                registry.run_create(spec.clone()),
            )
            .await
        });
        let settled = settled.expect("a failed pull must settle, not hang");
        assert_eq!(settled.status, SessionStatus::Failed);
        let error = settled.error.expect("the pull error is recorded");
        assert!(
            error.contains("could not pull"),
            "error should be the pull error, got: {error}"
        );
        let persisted = registry.get(&spec.id).unwrap().expect("persisted");
        assert_eq!(persisted.status, SessionStatus::Failed);
        assert!(persisted.error.is_some());
    }
}
