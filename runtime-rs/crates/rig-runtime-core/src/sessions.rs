//! Session registry: the process-wide owner of sessions and backends.
//!
//! Ported from `runtime/src/sessions.ts`. One actor per session is approximated
//! here with a synchronous record plus a background create task; concurrency is
//! serialized through the SQLite store and the backend trait.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;
use rig_core::core::time::now_rfc3339_millis;
use rig_core::registry::local_images::{all_referenced_store_paths, open_rig_db};
use rig_core::session_wire::SessionWork;
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use crate::acp::AcpBridge;
use crate::backends::firecracker::FirecrackerBackend;
use crate::backends::nix::NixBackend;
use crate::backends::Backend;
use crate::harness_runner::{run_session_harness, CursorCallback, TurnDelivery};
use crate::log::runtime_log;
use crate::session::{PendingTurn, SessionLifecycle, SessionRecord, SessionSpec, SessionStatus};
use crate::session_names::allocate_session_name;
use crate::session_turn::enqueue_session_turn_recording;
use crate::store::{SessionStore, SessionUsage};

/// How long an inline turn waits for a session that is still `creating` to
/// settle before giving up. Kept below the agent chat's readiness timeout.
const CREATE_SETTLE_TIMEOUT_MS: u64 = 120_000;

/// `RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS` default: one hour.
pub const DEFAULT_STOPPED_ARCHIVE_AFTER_MS: u64 = 3_600_000;

/// Fallback lifecycle policy when the agent `runtime.json` declares none.
#[derive(Debug, Clone, Copy)]
pub struct LifecycleDefaults {
    pub idle_timeout_ms: u64,
    pub recycle_after_ms: u64,
}

/// Budget for a graceful exit: how long turns already running may finish, then
/// how long session processes get to exit before they are SIGKILLed.
#[derive(Debug, Clone, Copy)]
pub struct ShutdownBudget {
    pub turn_grace: Duration,
    pub service_grace: Duration,
}

pub struct SessionRegistry {
    backends: HashMap<&'static str, Box<dyn Backend>>,
    db: SessionStore,
    bridge: AcpBridge,
    data_dir: PathBuf,
    lifecycle_defaults: LifecycleDefaults,
    create_locks: std::sync::Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Serializes runtime start/stop for a session so a work turn never races a
    /// recovery/resume that is still bringing the service up.
    runtime_locks: std::sync::Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Set by `shutdown` before it drains. No new turn starts after this, so
    /// the drain converges instead of chasing work that arrived behind it.
    draining: AtomicBool,
    /// `RIG_TRANSCRIPT_RETENTION_MS`: how long a deleted session's transcript
    /// stays readable. Zero, the default, deletes it with the session.
    transcript_retention_ms: AtomicU64,
    /// `RIG_UNBOUND_SESSION_TTL_MS`: how long an ACP session may stay without
    /// an agent before the reaper deletes it.
    unbound_ttl_ms: AtomicU64,
    /// Harness models per agent, for the ACP `model` option.
    models: crate::acp_catalog::ModelCache,
    /// `RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS`: how long a stopped session waits
    /// before the reaper archives it.
    stopped_archive_after_ms: AtomicU64,
}

/// Default for `RIG_UNBOUND_SESSION_TTL_MS`: ten minutes.
pub const DEFAULT_UNBOUND_TTL_MS: u64 = 600_000;

/// How long the runtime waits for a harness to switch its model.
const HARNESS_MODEL_TIMEOUT_MS: u64 = 30_000;

impl SessionRegistry {
    pub fn new(
        data_dir: &Path,
        workspace_root: &Path,
        lifecycle_defaults: LifecycleDefaults,
    ) -> Result<Arc<Self>, RigError> {
        let db = SessionStore::open(data_dir)?;
        let mut backends: HashMap<&'static str, Box<dyn Backend>> = HashMap::new();
        backends.insert(
            "nix",
            Box::new(NixBackend {
                workspace_root: workspace_root.to_path_buf(),
                data_dir: data_dir.to_path_buf(),
            }),
        );
        backends.insert(
            "firecracker",
            Box::new(FirecrackerBackend {
                workspace_root: workspace_root.to_path_buf(),
            }),
        );
        let bridge = crate::acp::acp_bridge();
        bridge.set_store(db.clone());
        let logs = crate::session_logs::session_log_store();
        logs.set_store(db.clone());
        // No startup replay: a transcript or a log ring is read the first time a
        // client attaches to that session, so a restart costs nothing per
        // session that nobody opens.
        Ok(Arc::new(Self {
            backends,
            db,
            bridge: bridge.clone(),
            data_dir: data_dir.to_path_buf(),
            lifecycle_defaults,
            create_locks: std::sync::Mutex::new(HashMap::new()),
            runtime_locks: std::sync::Mutex::new(HashMap::new()),
            draining: AtomicBool::new(false),
            transcript_retention_ms: AtomicU64::new(0),
            unbound_ttl_ms: AtomicU64::new(DEFAULT_UNBOUND_TTL_MS),
            models: crate::acp_catalog::ModelCache::new(data_dir),
            stopped_archive_after_ms: AtomicU64::new(DEFAULT_STOPPED_ARCHIVE_AFTER_MS),
        }))
    }

    pub fn bridge(&self) -> &AcpBridge {
        &self.bridge
    }

    /// The runner's identity key (its DID, SSH host key and age recipient).
    pub fn identity(&self) -> &Arc<rig_core::runner::RunnerIdentity> {
        self.db.identity()
    }

    pub(crate) fn store(&self) -> &SessionStore {
        &self.db
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Let `claimant` (`None`: the operator) open the persistent workdir a
    /// new session `id` with `workdir` would get: the named one, or the
    /// default one named after the session. Other kinds claim nothing.
    pub fn claim_workdir(
        &self,
        workdir: Option<&rig_core::session_wire::WorkdirSpec>,
        id: &str,
        claimant: Option<&str>,
    ) -> Result<(), RigError> {
        let name = match workdir {
            Some(rig_core::session_wire::WorkdirSpec::Persistent { name }) => name.as_str(),
            None => id,
            Some(_) => return Ok(()),
        };
        crate::session_fs::validate_workdir_name(name)?;
        crate::workdir_claims::claim(&self.data_dir, name, claimant)
    }

    pub fn lifecycle_defaults(&self) -> LifecycleDefaults {
        self.lifecycle_defaults
    }

    /// Keep a deleted session's transcript for `retention`
    /// (`RIG_TRANSCRIPT_RETENTION_MS`). Zero deletes it with the session.
    pub fn set_transcript_retention(&self, retention: Duration) {
        let ms = u64::try_from(retention.as_millis()).unwrap_or(u64::MAX);
        self.transcript_retention_ms.store(ms, Ordering::Relaxed);
    }

    pub fn transcript_retention(&self) -> Duration {
        Duration::from_millis(self.transcript_retention_ms.load(Ordering::Relaxed))
    }

    /// Delete an unbound ACP session `ttl` after it was created
    /// (`RIG_UNBOUND_SESSION_TTL_MS`).
    pub fn set_unbound_ttl(&self, ttl: Duration) {
        let ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        self.unbound_ttl_ms.store(ms, Ordering::Relaxed);
    }

    pub fn unbound_ttl(&self) -> Duration {
        Duration::from_millis(self.unbound_ttl_ms.load(Ordering::Relaxed))
    }

    /// The models `agent`'s harness offers, as the last session of it
    /// reported them. Empty until one has run.
    pub fn agent_models(&self, agent: &str) -> Vec<crate::acp_work::HarnessModel> {
        self.models.get(agent)
    }

    /// The runner's ACP catalog: `[acp] agents`, else the local agents.
    pub fn acp_catalog(&self) -> Vec<crate::acp_catalog::CatalogAgent> {
        crate::acp_catalog::catalog(&self.data_dir)
    }

    /// The agent that took the place of `agent` in the catalog, when `agent` is
    /// a ref in the spelling the catalog no longer offers.
    pub fn replacement_agent(&self, agent: &str) -> Option<String> {
        use rig_core::registry::local_images::{open_rig_db, replacement_of_retired};
        replacement_of_retired(&open_rig_db(&self.data_dir).ok()?, agent).ok()?
    }

    /// Archive a stopped session `after` it stopped
    /// (`RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS`, default one hour).
    pub fn set_stopped_archive_after(&self, after: Duration) {
        let ms = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
        self.stopped_archive_after_ms.store(ms, Ordering::Relaxed);
    }

    /// Remove a session's row: outright when no transcript is kept, else as a
    /// tombstone that keeps the transcript for the retention window.
    fn forget(&self, id: &str) -> Result<bool, RigError> {
        if self.transcript_retention().is_zero() {
            self.db.delete(id)
        } else {
            self.db.tombstone(id, &now_rfc3339_millis())
        }
    }

    pub fn get(&self, id: &str) -> Result<Option<SessionRecord>, RigError> {
        self.db.get(id)
    }

    pub fn get_by_name(&self, name: &str) -> Result<Option<SessionRecord>, RigError> {
        self.db.get_by_name(name)
    }

    /// What each session last reported about its tokens, by session id.
    pub fn session_usage(&self) -> Result<HashMap<String, SessionUsage>, RigError> {
        self.db.session_usage()
    }

    pub fn list(&self) -> Result<Vec<SessionRecord>, RigError> {
        self.db.list()
    }

    /// The transcript `GET /v1/transcripts/{id}` serves. Reads the store only:
    /// it never loads the session into the ACP bridge, resumes it, or touches
    /// its idle clock.
    pub fn transcript(
        &self,
        id: &str,
    ) -> Result<Option<crate::transcripts::SessionTranscript>, RigError> {
        self.db.transcript(id)
    }

    pub fn is_webhook_duplicate(
        &self,
        agent: &str,
        kind: &str,
        key: &str,
    ) -> Result<bool, RigError> {
        self.db.is_webhook_duplicate(agent, kind, key)
    }

    pub fn record_webhook_dedup(&self, agent: &str, kind: &str, key: &str) -> Result<(), RigError> {
        self.db.record_webhook_dedup(agent, kind, key)
    }

    pub fn resolve(&self, id_or_name: &str) -> Result<Option<SessionRecord>, RigError> {
        match self.db.get(id_or_name)? {
            Some(record) => Ok(Some(record)),
            None => self.db.get_by_name(id_or_name),
        }
    }

    /// Resolve (pull if needed) an agent image ref and return its materialized
    /// store path. Used by webhook/trigger ingress to fetch an agent on demand.
    pub async fn resolve_agent_materialize(
        &self,
        agent: &str,
        fetch: crate::backends::Fetch,
    ) -> Result<String, RigError> {
        let backend = self
            .backends
            .get("nix")
            .ok_or_else(|| RigError::new("nix backend missing"))?;
        // A pull installs into the shared store: keep a GC pass out until
        // the image index records it.
        let _store = crate::gc::store_lock().read().await;
        backend.resolve_materialize(agent, fetch).await
    }

    /// The session root of an agent (see [`crate::backends::Backend::resolve_root`]).
    pub async fn resolve_agent_root(
        &self,
        agent: &str,
        fetch: crate::backends::Fetch,
    ) -> Result<String, RigError> {
        let backend = self
            .backends
            .get("nix")
            .ok_or_else(|| RigError::new("nix backend missing"))?;
        // A pull installs into the shared store: keep a GC pass out until
        // the image index records it.
        let _store = crate::gc::store_lock().read().await;
        backend.resolve_root(agent, fetch).await
    }

    fn take_names(&self) -> Result<HashSet<String>, RigError> {
        Ok(self
            .db
            .list()?
            .into_iter()
            .filter_map(|record| record.name)
            .collect())
    }

    /// Begin a create: assign id/name, persist a `creating` record, and return
    /// it. The caller runs [`Self::run_create`] in the background.
    pub fn begin_create(&self, spec: &mut SessionSpec) -> Result<SessionRecord, RigError> {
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
            None => allocate_session_name(&spec.agent, &taken).map_err(RigError::new)?,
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
        record.acp = Some(crate::session::AcpBinding {
            selectable: true,
            inner_model: None,
            guest_workdir,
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
        let name = allocate_session_name(agent, &taken).map_err(RigError::new)?;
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
    async fn after_start(&self, record: &SessionRecord) {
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

    fn lock_for(&self, session_id: &str) -> Arc<AsyncMutex<()>> {
        self.create_locks
            .lock()
            .expect("create locks")
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn runtime_lock(&self, session_id: &str) -> Arc<AsyncMutex<()>> {
        self.runtime_locks
            .lock()
            .expect("runtime locks")
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Ensure the session's runtime (MCP + services) is up before delivering
    /// work. A redeploy or crash leaves the record `Running` with no processes;
    /// without this the work POST hits a dead loopback port. Serialized with
    /// `resume`/recovery through the per-session runtime lock so a turn cannot
    /// read a half-started service's port.
    ///
    /// `false` when the session was deleted (kept as a tombstone) while its
    /// runtime started: what started is stopped again, and no turn may run.
    async fn ensure_session_runtime(&self, record: &mut SessionRecord) -> bool {
        let Some(backend) = self.backends.get(record.backend.as_str()) else {
            return true;
        };
        let lock = self.runtime_lock(&record.id);
        let _guard = lock.lock().await;
        let before = record.status;
        if let Err(err) = backend.ensure_started(record).await {
            runtime_log(format!(
                "session {} runtime restart before work failed: {}",
                record.id, err.message
            ));
        }
        // A restart of a `Running` session changes no status, so no write
        // would notice a tombstone; ask.
        if self.db.is_tombstone(&record.id).unwrap_or(false) {
            self.stop_deleted(backend.as_ref(), record, "a runtime restart")
                .await;
            return false;
        }
        if record.status != before {
            let _ = self.db.upsert(record);
        }
        true
    }

    /// A DELETE kept a tombstone while `record`'s processes were starting, so
    /// no API can reach them any more: stop them and drop the session's
    /// in-memory log ring and ACP state, as [`Self::delete`] does. Callers
    /// hold the session's runtime lock.
    async fn stop_deleted(&self, backend: &dyn Backend, record: &mut SessionRecord, during: &str) {
        runtime_log(format!(
            "session {} was deleted during {during}; stopping it",
            record.id
        ));
        if let Err(err) = backend.stop(record).await {
            runtime_log(format!(
                "session {} stop after delete failed: {}",
                record.id, err.message
            ));
        }
        crate::session_logs::session_log_store().clear(&record.id);
        crate::acp::acp_bridge().clear(&record.id);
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
                // The backend builds the record from the spec; the ACP model
                // selection lives only on the stored row, and may have changed
                // while the create ran.
                // Who created the session is the spec's, whatever the
                // backend copied.
                record.creator_token = spec.creator_token.clone();
                record.trigger_key = spec.trigger_key.clone();
                if record.token_jti.is_none() {
                    record.set_bag(spec.bag.as_ref());
                }
                if let Ok(Some(stored)) = self.db.get(&record.id) {
                    record.acp = stored.acp;
                    record.handed_to = stored.handed_to;
                    // A request carrying the token may have resealed the bag
                    // while the create ran.
                    if stored.token_jti.is_some() && stored.token_jti == record.token_jti {
                        record.bag = stored.bag;
                    }
                }
                // Write under the runtime lock, which a tombstoning DELETE
                // holds from its stop to its tombstone: the write lands either
                // before (and that stop sees what the create started) or
                // after (and is refused).
                let written = {
                    let runtime = self.runtime_lock(&record.id);
                    let _runtime = runtime.lock().await;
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

    /// Run one turn inline (FIFO) and return its result — used by the ACP
    /// `session/prompt` request, which must respond after the turn ends.
    pub async fn run_turn_and_wait(
        &self,
        session: SessionRecord,
        prompt: String,
    ) -> crate::harness_runner::HarnessRunResult {
        self.run_turn_and_wait_with_turn(session, prompt, None)
            .await
    }

    /// As [`Self::run_turn_and_wait`], but stamps `turn_id` into
    /// `_meta.turnId` on every update the turn emits.
    pub async fn run_turn_and_wait_with_turn(
        &self,
        session: SessionRecord,
        prompt: String,
        turn_id: Option<&str>,
    ) -> crate::harness_runner::HarnessRunResult {
        let work = SessionWork {
            prompt: Some(prompt),
            context: None,
        };
        if let Err(err) = self.refuse_when_draining(&session, "prompt") {
            return crate::harness_runner::HarnessRunResult {
                code: 1,
                stop_reason: "error".into(),
                output: err.message,
                transient: true,
                ..Default::default()
            };
        }
        let mut session = session;
        // `POST /v1/sessions` returns before the create finishes, so a prompt
        // can arrive while the session is still `creating` and has no
        // filesystem yet. Wait for it to settle; a failed create reports its
        // error rather than the misleading "has no filesystem".
        if session.status == SessionStatus::Creating {
            session = self
                .when_settled(&session.id, CREATE_SETTLE_TIMEOUT_MS)
                .await;
            match session.status {
                SessionStatus::Failed => {
                    return crate::harness_runner::HarnessRunResult {
                        code: 1,
                        stop_reason: "error".into(),
                        output: session
                            .error
                            .clone()
                            .unwrap_or_else(|| "session creation failed".to_string()),
                        ..Default::default()
                    };
                }
                SessionStatus::Creating => {
                    return crate::harness_runner::HarnessRunResult {
                        code: 1,
                        stop_reason: "error".into(),
                        output: "session is still starting; try again in a moment".to_string(),
                        transient: true,
                        ..Default::default()
                    };
                }
                _ => {}
            }
        }
        if !self.ensure_session_runtime(&mut session).await {
            return crate::harness_runner::HarnessRunResult {
                code: 1,
                stop_reason: "error".into(),
                output: format!("session '{}' not found", session.id),
                ..Default::default()
            };
        }
        // A create that failed before the session got a filesystem can never
        // run a turn. Report why the create failed; "has no filesystem" hides
        // the cause and reads like a runtime bug.
        if session.fs.is_none() && session.status == SessionStatus::Failed {
            return crate::harness_runner::HarnessRunResult {
                code: 1,
                stop_reason: "error".into(),
                output: session
                    .error
                    .clone()
                    .unwrap_or_else(|| "session creation failed".to_string()),
                ..Default::default()
            };
        }
        // Drain an orphaned in-flight turn first so the conversation keeps its
        // admitted order and the old outcome is recorded.
        let _ = self.resume_pending_turn(&session).await;
        let resumable = crate::harness_runner::session_work_is_resumable(&session);
        let key = if resumable {
            uuid::Uuid::new_v4().to_string()
        } else {
            String::new()
        };
        if resumable {
            session.pending_turn = Some(PendingTurn {
                key: key.clone(),
                work: work.clone(),
                receipt: None,
                started: false,
                cursor: None,
            });
            let _ = self.db.upsert(&session);
        }
        run_and_settle(
            self.db.clone(),
            self.bridge.clone(),
            session,
            work,
            key,
            turn_id.map(str::to_string),
        )
        .await
    }

    /// Queue a turn. `Err` means the runtime is draining and refused it, so the
    /// caller must answer the sender with a retryable error instead of
    /// acknowledging work that will never run.
    pub async fn enqueue_turn(
        &self,
        mut record: SessionRecord,
        work: SessionWork,
    ) -> Result<(), RigError> {
        self.refuse_when_draining(&record, "turn")?;
        // Bring the service up if a redeploy/crash killed it, so the turn does
        // not POST to a dead loopback port.
        if !self.ensure_session_runtime(&mut record).await {
            // Deleted meanwhile; the drain below would find no session either.
            return Ok(());
        }
        // Drain-and-run in the background: replaying an orphaned turn can take
        // as long as a turn, and the trigger that delivered this work should
        // not wait on it.
        tokio::spawn(enqueue_with_drain(
            self.db.clone(),
            self.bridge.clone(),
            record.id.clone(),
            work,
        ));
        Ok(())
    }

    /// Replay a turn a restart interrupted, using its persisted idempotency
    /// key, so the work service attaches to the original submission instead of
    /// running a duplicate. No-op when nothing is pending.
    pub async fn resume_pending_turn(
        &self,
        record: &SessionRecord,
    ) -> Option<crate::harness_runner::HarnessRunResult> {
        // Read the persisted record: a recovery task may have already replayed
        // and cleared the turn since this in-memory copy was taken.
        let fresh = self.db.get(&record.id).ok().flatten()?;
        let pending = fresh.pending_turn.clone()?;
        Some(
            run_and_settle(
                self.db.clone(),
                self.bridge.clone(),
                fresh,
                pending.work,
                pending.key,
                None,
            )
            .await,
        )
    }

    pub async fn suspend(&self, id_or_name: &str) -> Result<SessionRecord, RigError> {
        let mut record = self
            .resolve(id_or_name)?
            .ok_or_else(|| RigError::new(format!("session '{id_or_name}' not found")))?;
        if let Some(backend) = self.backends.get(record.backend.as_str()) {
            backend.suspend(&mut record).await?;
        }
        self.db.upsert(&record)?;
        crate::analytics::suspend_session(&record);
        Ok(record)
    }

    pub async fn resume(&self, id_or_name: &str) -> Result<SessionRecord, RigError> {
        let mut record = self
            .resolve(id_or_name)?
            .ok_or_else(|| RigError::new(format!("session '{id_or_name}' not found")))?;
        let lock = self.runtime_lock(&record.id);
        let _guard = lock.lock().await;
        // A tombstoning DELETE holds this lock from its stop to its
        // tombstone, so under it the check is exact: start nothing (and unseal
        // no env) for a session deleted since it was read above.
        if self.db.is_tombstone(&record.id)? {
            return Err(RigError::new(format!("session '{id_or_name}' not found")));
        }
        if record.status == SessionStatus::Unbound {
            return Err(RigError::new(format!(
                "session '{id_or_name}' has no agent yet; pick one first"
            )));
        }
        let backend = self.backends.get(record.backend.as_str());
        if let Some(backend) = backend {
            if let Err(err) = backend.resume(&mut record).await {
                // A start that failed part-way can leave processes behind; on
                // a tombstone nothing else could reach them.
                if self.db.is_tombstone(&record.id).unwrap_or(false) {
                    self.stop_deleted(backend.as_ref(), &mut record, "a failed resume")
                        .await;
                }
                return Err(err);
            }
        }
        // Re-anchor the idle clock and clear the archive mark so a session woken
        // by a trigger/prompt/resume is not immediately re-archived before its
        // next turn settles. The HTTP, trigger, and prompt resume paths all
        // share this method.
        record.last_active_at = Some(now_rfc3339_millis());
        record.archived_at = None;
        record.stopped_at = None;
        if !self.db.upsert(&record)? {
            // Deleted (kept as a tombstone) before this resume took the lock.
            if let Some(backend) = backend {
                self.stop_deleted(backend.as_ref(), &mut record, "a resume")
                    .await;
            }
            return Err(RigError::new(format!("session '{id_or_name}' not found")));
        }
        crate::analytics::resume_session(&record);
        self.after_start(&record).await;
        Ok(record)
    }

    /// Give session `id` the env a trigger brought, when it changes the env the
    /// session holds. Keys the trigger does not send are kept.
    ///
    /// The create-time env can carry a credential that expires (a GitHub App
    /// installation token lives an hour); without this a reused session keeps
    /// the first one for good. Services read env when they start, so an idle
    /// session's services are restarted with the new env. A session in a turn
    /// is left running and gets the new env at its next start.
    pub async fn refresh_env(
        &self,
        id: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<SessionRecord, RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let mut record = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        let mut merged = record.env.clone();
        merged.extend(env.iter().map(|(k, v)| (k.clone(), v.clone())));
        if merged == record.env {
            return Ok(record);
        }
        let changed: Vec<&str> = merged
            .iter()
            .filter(|(k, v)| record.env.get(*k) != Some(*v))
            .map(|(k, _)| k.as_str())
            .collect();
        let label = record.name.clone().unwrap_or_else(|| record.id.clone());
        runtime_log(format!(
            "session {label}: trigger changed {} (names only)",
            changed.join(", ")
        ));
        record.env = merged;
        if !self.db.upsert(&record)? {
            return Err(RigError::new(format!("session '{id}' not found")));
        }
        if record.status != SessionStatus::Idle {
            return Ok(record);
        }
        let Some(backend) = self.backends.get(record.backend.as_str()) else {
            return Ok(record);
        };
        backend.park(&mut record).await?;
        backend.resume(&mut record).await?;
        runtime_log(format!(
            "session {label}: services restarted with the new env"
        ));
        self.db.upsert(&record)?;
        Ok(record)
    }

    pub async fn stop(&self, id_or_name: &str) -> Result<SessionRecord, RigError> {
        let mut record = self
            .resolve(id_or_name)?
            .ok_or_else(|| RigError::new(format!("session '{id_or_name}' not found")))?;
        // Nothing runs in an unbound session; the reaper deletes it.
        if record.status == SessionStatus::Unbound {
            return Ok(record);
        }
        if let Some(backend) = self.backends.get(record.backend.as_str()) {
            backend.stop(&mut record).await?;
        } else {
            record.status = SessionStatus::Stopped;
        }
        if record.status == SessionStatus::Stopped {
            record.stopped_at = Some(now_rfc3339_millis());
        }
        self.db.upsert(&record)?;
        crate::analytics::complete_session(&record);
        Ok(record)
    }

    /// End a session whose creating token was revoked. Its sealed copy of the
    /// token's bag goes first (the values must not outlive the token), then
    /// its processes stop and it is archived. One still being created is
    /// waited for; an unbound one is deleted. The files and the transcript
    /// stay, so an administrator can still read, export or resume it; a
    /// resume starts with no bag.
    pub async fn retire(&self, id: &str) -> Result<(), RigError> {
        // A create in flight holds this lock until its record is written.
        let create = self.lock_for(id);
        let create_guard = create.lock().await;
        let Some(mut record) = self.db.get(id)? else {
            return Ok(());
        };
        if record.status == SessionStatus::Unbound {
            drop(create_guard);
            self.delete_unbound(id).await?;
            return Ok(());
        }
        if !record.bag.is_empty() {
            record.bag.clear();
            self.db.upsert(&record)?;
        }
        if matches!(
            record.status,
            SessionStatus::Archived | SessionStatus::Recycled
        ) {
            return Ok(());
        }
        if let Err(err) = self.stop(id).await {
            runtime_log(format!(
                "session {id}: its token was revoked but it did not stop: {}",
                err.message
            ));
        }
        drop(create_guard);
        self.archive_session(id, &now_rfc3339_millis()).await?;
        Ok(())
    }

    pub async fn delete(&self, id_or_name: &str) -> Result<bool, RigError> {
        let Some(mut record) = self.resolve(id_or_name)? else {
            return Ok(false);
        };
        // A tombstone hides the session from every lookup, so nothing could
        // stop processes started after this stop. Hold the runtime lock from
        // the stop to the tombstone: a resume, recovery or runtime restart
        // then either finishes first (and this stop sees its processes) or
        // starts after and finds the tombstone. Retention 0 takes no lock and
        // stays as it was.
        let runtime = self.runtime_lock(&record.id);
        let _runtime = if self.transcript_retention().is_zero() {
            None
        } else {
            Some(runtime.lock().await)
        };
        if record.status == SessionStatus::Unbound {
            return self.forget(&record.id);
        }
        if let Some(backend) = self.backends.get(record.backend.as_str()) {
            let _ = backend.stop(&mut record).await;
        }
        crate::analytics::complete_session(&record);
        crate::session_logs::session_log_store().clear(&record.id);
        crate::acp::acp_bridge().clear(&record.id);
        self.forget(&record.id)
    }

    /// Delete a session that is still unbound. Under its create lock, so a
    /// bind that is running wins and the session stays.
    async fn delete_unbound(&self, id: &str) -> Result<bool, RigError> {
        let lock = self.lock_for(id);
        let _guard = lock.lock().await;
        match self.db.get(id)? {
            Some(record) if record.status == SessionStatus::Unbound => self.db.delete(id),
            _ => Ok(false),
        }
    }

    /// Park a due session as `archived`: an idle one has its processes
    /// stopped first, a stopped one has none left to stop.
    pub async fn archive_session(&self, id: &str, now: &str) -> Result<bool, RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let Some(mut fresh) = self.db.get(id)? else {
            return Ok(false);
        };
        match fresh.status {
            SessionStatus::Idle => {}
            SessionStatus::Stopped => {
                fresh.status = SessionStatus::Archived;
                fresh.archived_at = Some(now.to_string());
                self.db.upsert(&fresh)?;
                return Ok(true);
            }
            _ => return Ok(false),
        }
        // Fail closed: a backend that cannot park (the trait default errors)
        // must not let the record flip to `archived` while processes keep
        // running. `park` runs before any mutation, so an error leaves the
        // record untouched.
        let backend = self.backends.get(fresh.backend.as_str()).ok_or_else(|| {
            RigError::new(format!(
                "cannot park session {}: unknown backend '{}'",
                fresh.id, fresh.backend
            ))
        })?;
        backend.park(&mut fresh).await?;
        fresh.status = SessionStatus::Archived;
        fresh.archived_at = Some(now.to_string());
        self.db.upsert(&fresh)?;
        Ok(true)
    }

    /// Preserve declared state, remove home + workdir, mark `recycled`. A
    /// `persistentHome` session keeps its home; processes and the Nix overlay
    /// still go.
    pub async fn recycle_session(&self, id: &str, now: &str) -> Result<bool, RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let Some(mut fresh) = self.db.get(id)? else {
            return Ok(false);
        };
        if fresh.status != SessionStatus::Archived {
            return Ok(false);
        }
        self.preserve_state(&fresh)?;
        self.remove_session_dirs(&fresh);
        fresh.status = SessionStatus::Recycled;
        fresh.recycled_at = Some(now.to_string());
        self.db.upsert(&fresh)?;
        Ok(true)
    }

    /// Start a recycled session over under the same id: same agent, inner
    /// model, backend, workdir, guest workdir, name and create-time env, a
    /// fresh home. The ACP binding (`acp`) is carried over, so the create's
    /// harness start puts the harness back on the picked model.
    ///
    /// Reusing the id (rather than creating a new session and aliasing the old
    /// id to it) keeps every address the client holds working: an editor
    /// thread, a session-scoped token, and the name all still resolve, and the
    /// transcript stays one log under one id. What recycle kept in `state/`
    /// stays where it is; nothing is restored from it. Initial `work` is not
    /// replayed. Returns the `creating` record and the spec to hand to
    /// [`Self::run_create`].
    pub async fn renew_recycled(&self, id: &str) -> Result<(SessionRecord, SessionSpec), RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let old = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        if old.status != SessionStatus::Recycled {
            return Err(RigError::new(format!(
                "session '{id}' is {}, not recycled",
                old.status.as_str()
            )));
        }
        if !self.backends.contains_key(old.backend.as_str()) {
            return Err(RigError::new(format!("unknown backend '{}'", old.backend)));
        }
        // Only a bound session ever ran, so only a bound one can have been
        // recycled; one without an agent has nothing to start over with.
        if old.agent.is_empty() {
            return Err(RigError::new(format!(
                "session '{id}' has no agent to start over with"
            )));
        }
        let mut spec = spec_from_record(&old)
            .ok_or_else(|| RigError::new(format!("session '{id}' cannot be recreated")))?;
        spec.work = None;
        // Leftovers recycle does not trim (the per-session Nix overlay if GC
        // has not dropped it yet, the dev env record) belong to the old
        // start; only `state/` survives.
        let session_dir = crate::session_fs::SessionFsLayout::new(&self.data_dir, id).session_dir;
        let protected = protected_workdir(&old);
        let keep_home = keeps_home(&old);
        for (name, path) in crate::gc::list_dir(&session_dir) {
            if name != "state" && !(keep_home && name == "home") {
                remove_contained(&path, protected.as_deref());
            }
        }
        let mut record = SessionRecord::new(
            old.id.clone(),
            old.name.clone(),
            old.agent.clone(),
            old.backend.clone(),
            now_rfc3339_millis(),
        );
        record.workdir = old.workdir.clone();
        record.env = old.env.clone();
        record.workspace = old.workspace.clone();
        record.avatar_url = old.avatar_url.clone();
        record.extra = old.extra.clone();
        record.handed_to = old.handed_to.clone();
        record.home_token = old.home_token.clone();
        record.home_token_jti = old.home_token_jti.clone();
        record.acp = old.acp.clone().map(|mut acp| {
            if acp.guest_workdir.is_none() {
                acp.guest_workdir = spec.guest_workdir.clone();
            }
            acp
        });
        // The sealed bag is the creating token's, not the old home's: the
        // fresh start gets it back, and the token keeps owning the session.
        record.own_as(&spec);
        self.db.upsert(&record)?;
        runtime_log(format!(
            "session {} was recycled; starting it over in {}",
            record.address(),
            if keep_home {
                "its kept home"
            } else {
                "a fresh home"
            }
        ));
        crate::analytics::begin_session(&record);
        Ok((record, spec))
    }

    /// One reaper pass: archive then recycle everything due at `now`.
    pub async fn run_lifecycle_pass(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<crate::lifecycle::LifecycleReport, RigError> {
        let records = self.db.list()?;
        let actions = crate::lifecycle::due_actions(
            &records,
            now,
            self.lifecycle_defaults.idle_timeout_ms,
            self.lifecycle_defaults.recycle_after_ms,
            self.stopped_archive_after_ms.load(Ordering::Relaxed),
        );
        let unbound = crate::lifecycle::due_unbound(
            &records,
            now,
            u64::try_from(self.unbound_ttl().as_millis()).unwrap_or(u64::MAX),
        );
        let now = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut report = crate::lifecycle::LifecycleReport::default();
        for id in unbound {
            if self.delete_unbound(&id).await? {
                report.unbound += 1;
            }
        }
        for action in actions {
            // A single session that cannot transition (e.g. a backend with no
            // `park`) must not abort the whole pass; log it and keep aging the
            // rest. The record is left untouched on error.
            match action {
                crate::lifecycle::LifecycleAction::Archive(id) => {
                    match self.archive_session(&id, &now).await {
                        Ok(true) => report.archived += 1,
                        Ok(false) => {}
                        Err(err) => {
                            runtime_log(format!("lifecycle: archive {id} failed: {}", err.message))
                        }
                    }
                }
                crate::lifecycle::LifecycleAction::Recycle(id) => {
                    match self.recycle_session(&id, &now).await {
                        Ok(true) => report.recycled += 1,
                        Ok(false) => {}
                        Err(err) => {
                            runtime_log(format!("lifecycle: recycle {id} failed: {}", err.message))
                        }
                    }
                }
            }
        }
        Ok(report)
    }

    /// Remove orphan session dirs, unreferenced workdirs, unreferenced store
    /// paths older than `grace`, expired recycled state when `retention` is
    /// non-zero, and deleted sessions' transcripts past the transcript
    /// retention.
    ///
    /// Store GC queries the destination store for the closure of every
    /// referenced root. When that closure cannot be computed (no store Nix DB,
    /// nix unavailable) it is skipped entirely rather than risk deleting a live
    /// root's dependency.
    pub fn gc_pass(
        &self,
        grace: std::time::Duration,
        retention: std::time::Duration,
    ) -> crate::gc::GcReport {
        let data_dir = self.data_dir.clone();
        // The last time each session was seen working: when GC cannot read a
        // session's overlay database, it keeps every shared path registered
        // by then (`closure_basenames`).
        let pins: HashMap<String, i64> = self
            .db
            .list()
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.id.clone(), session_pin_secs(&r)))
            .collect();
        self.gc_pass_with(grace, retention, move |roots| {
            closure_basenames(&data_dir, roots, &pins)
        })
    }

    /// [`Self::gc_pass`] with the store-closure resolver injected, so tests can
    /// exercise the reference set without a real Nix store.
    pub(crate) fn gc_pass_with<F>(
        &self,
        grace: std::time::Duration,
        retention: std::time::Duration,
        closure_of: F,
    ) -> crate::gc::GcReport
    where
        F: Fn(&HashSet<String>) -> Option<HashSet<String>>,
    {
        use crate::gc::{list_dir, mtime, stale_entries, GcReport};
        let now = std::time::SystemTime::now();
        // Fail closed: without the record set every reference check below is
        // empty and the pass would delete live session dirs, workdirs, and
        // store paths. Abort without deleting anything if the DB cannot be read.
        let records = match self.db.list() {
            Ok(records) => records,
            Err(err) => {
                runtime_log(format!(
                    "gc pass aborted: cannot read session records: {}",
                    err.message
                ));
                return GcReport::default();
            }
        };
        let known: std::collections::HashSet<String> =
            records.iter().map(|r| r.id.clone()).collect();
        // Session roots contribute their basename; the store closure below adds
        // every dependency those roots need.
        // And the roots a create holds before its record names them
        // (`gc::hold_roots`).
        let in_flight = crate::gc::in_flight_roots();
        if !in_flight.is_empty() {
            runtime_log(format!(
                "gc: keeping {} roots of creates in flight: {}",
                in_flight.len(),
                in_flight.join(" ")
            ));
        }
        let referenced_store: HashSet<String> = records
            .iter()
            .filter_map(|r| r.fs.as_ref().map(|fs| store_basename(&fs.root_store_path)))
            .chain(in_flight.iter().map(|root| store_basename(root)))
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        let referenced_workdirs: std::collections::HashSet<String> = records
            .iter()
            .filter_map(|r| r.fs.as_ref().map(|fs| fs.workdir_host_path.clone()))
            .collect();
        let mut report = GcReport::default();

        let sessions_dir = self.data_dir.join("sessions");
        let session_entries: Vec<(String, std::time::SystemTime)> = list_dir(&sessions_dir)
            .into_iter()
            .filter(|(name, path)| path.is_dir() && !known.contains(name))
            .filter_map(|(name, path)| mtime(&path).map(|m| (name, m)))
            .collect();
        for name in stale_entries(&session_entries, now, grace) {
            if std::fs::remove_dir_all(sessions_dir.join(&name)).is_ok() {
                report.sessions += 1;
            }
        }

        let workdirs_dir = self.data_dir.join("workdirs");
        let workdir_entries: Vec<(String, std::time::SystemTime)> = list_dir(&workdirs_dir)
            .into_iter()
            .filter(|(name, path)| {
                let host = path.to_string_lossy().to_string();
                path.is_dir() && !referenced_workdirs.contains(&host) && !known.contains(name)
            })
            .filter_map(|(name, path)| mtime(&path).map(|m| (name, m)))
            .collect();
        for name in stale_entries(&workdir_entries, now, grace) {
            if std::fs::remove_dir_all(workdirs_dir.join(&name)).is_ok() {
                report.workdirs += 1;
            }
        }

        // No pull or create installs into the shared store while this runs
        // (`crate::gc::store_lock`), and a path installed within `grace`
        // (by its registration time; Nix sets every mtime to 1) is a root
        // with its whole closure, so an install that just finished keeps its
        // dependencies.
        // Never queue behind a reader: a queued writer stalls every new reader
        // (tokio's lock is fair), so one slow pull would stall every create.
        // Try for a while, then skip the store part of this pass.
        let deadline = std::time::Instant::now() + STORE_LOCK_WAIT;
        let store_guard = loop {
            if let Ok(guard) = crate::gc::store_lock().try_write() {
                break Some(guard);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        match store_guard {
            None => runtime_log(
                "gc: store GC skipped: a pull or import held the store too long; the next pass tries again",
            ),
            Some(_store) => {
                let (entries, registered) = store_entry_ages(&self.data_dir);
                let stale: HashSet<String> =
                    stale_entries(&entries, now, grace).into_iter().collect();
                let fresh: HashSet<String> = entries
                    .iter()
                    .map(|(name, _)| name.clone())
                    .filter(|name| !stale.contains(name))
                    .collect();
                let mut roots = referenced_store.clone();
                roots.extend(fresh.intersection(&registered).cloned());
                match self.referenced_store_keep(&roots, &closure_of) {
                    Some(keep) => {
                        let mut doomed: Vec<String> = stale
                            .into_iter()
                            .filter(|name| !keep.contains(name))
                            .collect();
                        doomed.sort();
                        report.store_paths +=
                            rig_core::registry::local_images::delete_store_paths(
                                &self.data_dir.join("store"),
                                &doomed,
                            );
                    }
                    None => runtime_log(
                        "gc: store GC skipped: cannot compute the store closure of referenced roots; \
                         keeping every store path (fail closed)",
                    ),
                }
            }
        }

        // A recycled session's Nix overlay (`nix/upper`: nixpkgs sources,
        // bootstrap toolchains, devenv shells, often 5-15 GiB) is never read
        // again: a renew starts it over empty. Recycle leaves it here because
        // this pass runs on a blocking thread. The runtime lock keeps this off
        // a session a renew is restarting; a busy lock means one is, and the
        // next pass tries again.
        for record in records
            .iter()
            .filter(|r| r.status == SessionStatus::Recycled)
        {
            let nix_dir = sessions_dir.join(&record.id).join("nix");
            if !nix_dir.exists() {
                continue;
            }
            let lock = self.runtime_lock(&record.id);
            let Ok(_guard) = lock.try_lock() else {
                continue;
            };
            let still_recycled = matches!(
                self.db.get(&record.id),
                Ok(Some(fresh)) if fresh.status == SessionStatus::Recycled
            );
            if still_recycled {
                remove_contained(&nix_dir, protected_workdir(record).as_deref());
                report.recycled_nix += 1;
            }
        }

        // T3 server versions (`t3::cache`): the newest two and any a live
        // `t3-env` process maps stay.
        let cache = crate::t3::cache::T3Cache::of(&self.data_dir);
        let in_use = crate::t3::cache::versions_in_use();
        let removed = cache.gc(&in_use, grace);
        if !removed.is_empty() {
            runtime_log(format!(
                "gc: removed T3 {} from the cache",
                removed.join(", ")
            ));
        }
        report.t3_versions += removed.len();

        if !retention.is_zero() {
            let old: Vec<String> = records
                .iter()
                .filter(|r| r.status == SessionStatus::Recycled)
                .filter(|r| {
                    r.recycled_at
                        .as_deref()
                        .and_then(crate::lifecycle::parse_time)
                        .map(|t| {
                            let age = now.duration_since(
                                std::time::SystemTime::UNIX_EPOCH
                                    + std::time::Duration::from_millis(
                                        t.timestamp_millis().max(0) as u64
                                    ),
                            );
                            age.map(|a| a >= retention).unwrap_or(false)
                        })
                        .unwrap_or(false)
                })
                .map(|r| r.id.clone())
                .collect();
            for id in old {
                let state = sessions_dir.join(&id).join("state");
                match std::fs::remove_dir_all(&state) {
                    Ok(()) => {
                        runtime_log(format!("gc: removed recycled state {}", state.display()))
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => runtime_log(format!(
                        "gc: failed to remove recycled state {}: {err}",
                        state.display()
                    )),
                }
                match self.forget(&id) {
                    Ok(true) => {
                        report.recycled += 1;
                        runtime_log(format!("gc: deleted expired recycled session {id}"));
                    }
                    Ok(false) => runtime_log(format!(
                        "gc: recycled session {id} already absent from the store"
                    )),
                    Err(err) => runtime_log(format!(
                        "gc: failed to delete recycled session {id}: {}",
                        err.message
                    )),
                }
            }
        }
        // Keeping no transcripts means no tombstone survives, whatever its
        // `deleted_at` (a clock step-back can leave one dated in the future).
        let retention = self.transcript_retention();
        let cutoff = if retention.is_zero() {
            "9999-12-31T23:59:59.999Z".to_string()
        } else {
            transcript_cutoff(now, retention)
        };
        match self.db.purge_tombstones(&cutoff) {
            Ok(0) => {}
            Ok(purged) => {
                report.transcripts = purged;
                runtime_log(format!(
                    "gc: purged {purged} deleted session transcript(s) deleted at or before {cutoff}"
                ));
            }
            Err(err) => runtime_log(format!(
                "gc: failed to purge deleted session transcripts: {}",
                err.message
            )),
        }
        report
    }

    /// Store basenames to keep: session roots plus every store path the local
    /// image index records, plus the closure of all of them. `None` when the
    /// image index cannot be read or the closure cannot be computed — store GC
    /// then fails closed and deletes nothing.
    fn referenced_store_keep<F>(
        &self,
        session_roots: &HashSet<String>,
        closure_of: &F,
    ) -> Option<HashSet<String>>
    where
        F: Fn(&HashSet<String>) -> Option<HashSet<String>>,
    {
        let mut keep = session_roots.clone();
        match image_store_references(&self.data_dir) {
            Ok(paths) => keep.extend(
                paths
                    .iter()
                    .map(|path| store_basename(path).to_string())
                    .filter(|name| !name.is_empty()),
            ),
            Err(err) => {
                runtime_log(format!(
                    "gc: store GC skipped: cannot read the image index: {}",
                    err.message
                ));
                return None;
            }
        }
        closure_of(&keep)
    }

    fn preserve_state(&self, record: &SessionRecord) -> Result<(), RigError> {
        let Some(fs) = &record.fs else {
            return Ok(());
        };
        let home = Path::new(&fs.home_dir);
        let Some(session_dir) = home.parent() else {
            return Ok(());
        };
        let state_dir = session_dir.join("state");
        let mut keep: Vec<String> = record
            .lifecycle
            .as_ref()
            .map(|l| l.keep_paths.clone())
            .unwrap_or_default();
        keep.push("context.json".to_string());
        for raw in keep {
            let Some(rel) = normalize_keep(&raw) else {
                continue;
            };
            let dst = state_dir.join(&rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    RigError::new(format!("cannot create {}: {e}", parent.display()))
                })?;
            }
            // The home is the session's: copy beneath it, never through a link
            // it planted on the way (a kept `a/b` under a linked `a` would
            // otherwise copy another session's files).
            let open = |path: &Path| {
                crate::beneath::Root::open(path)
                    .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))
            };
            let (from, into) = (open(home)?, open(&state_dir)?);
            match crate::beneath::copy_tree(&from, Path::new(&rel), &into, Path::new(&rel)) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => continue,
                Err(e) => {
                    runtime_log(format!("recycle: {rel} not kept: {e}"));
                    continue;
                }
            }
        }
        Ok(())
    }

    /// Remove what recycle trims: home, clone workdir, root-path, meta and
    /// socket, plus the default persistent workdir this session owns.
    ///
    /// A `host` workdir is never touched. On the host it is not under the
    /// session dir at all (bwrap binds it inside the sandbox's own mount
    /// namespace), and `home/workdir` is at most a symlink to the guest path,
    /// which on a box is the same host directory. The removal still refuses,
    /// by construction, to follow a symlink, to cross onto another filesystem,
    /// or to enter the bound directory, so a future layout that does put a
    /// link or a mount there cannot turn recycle into deleting the project.
    fn remove_session_dirs(&self, record: &SessionRecord) {
        let Some(fs) = &record.fs else {
            return;
        };
        let protected = protected_workdir(record);
        let home = Path::new(&fs.home_dir);
        if let Some(session_dir) = home.parent() {
            for name in [
                "home",
                "workdir",
                "root-path",
                "meta.json",
                "secretGuard.sock",
            ] {
                if name == "home" && keeps_home(record) {
                    continue;
                }
                remove_contained(&session_dir.join(name), protected.as_deref());
            }
            // The per-session Nix overlay (`nix/`) is left to the GC pass: it
            // is often 5-15 GiB of small files, and this runs on an async
            // worker that would stall /healthz for minutes. GC removes it
            // from a blocking thread.
        }
        if let Some(rig_core::session_wire::WorkdirSpec::Persistent { name }) = &record.workdir {
            if name == &record.id {
                remove_contained(
                    &self.data_dir.join("workdirs").join(name),
                    protected.as_deref(),
                );
            }
        }
    }

    /// Resume running/idle/creating sessions on listen. Only the `nix` backend
    /// is recoverable today (matching the TypeScript runtime).
    pub async fn recover(&self) {
        let records = match self.db.list() {
            Ok(records) => records,
            Err(_) => return,
        };
        // A root runtime runs session processes as the session user: hand
        // every session's files to it once (sessions an older runtime created
        // are root's), so a stopped one resumes, and a live one restarts,
        // with a home it can write.
        let owned: Vec<_> = records.iter().filter_map(|r| r.fs.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            for fs in owned {
                if !Path::new(&fs.home_dir).exists() {
                    continue;
                }
                if let Err(err) = crate::session_ns::own_session_files(&fs) {
                    runtime_log(err.message);
                }
            }
        })
        .await;
        for record in records {
            if !matches!(
                record.status,
                SessionStatus::Creating | SessionStatus::Running | SessionStatus::Idle
            ) {
                continue;
            }
            self.recover_one(record).await;
        }
    }

    async fn recover_one(&self, mut record: SessionRecord) {
        if record.backend != "nix" {
            return;
        }
        let Some(fs) = record.fs.clone() else {
            // A create the restart cut short before it had files (an ACP
            // session answers `session/new` and binds before its create
            // runs): run it again rather than leave it `creating` forever.
            if record.status == SessionStatus::Creating && !record.agent.is_empty() {
                if let Some(spec) = spec_from_record(&record) {
                    self.run_create(spec).await;
                }
            }
            return;
        };
        if !Path::new(&fs.home_dir).exists() {
            // Home is gone: a `creating` session can be recreated; anything else fails.
            if record.status == SessionStatus::Creating {
                let Some(spec) = spec_from_record(&record) else {
                    return;
                };
                let _ = std::fs::remove_dir_all(
                    Path::new(&fs.home_dir).parent().unwrap_or(Path::new("/")),
                );
                self.run_create(spec).await;
            } else {
                record.status = SessionStatus::Failed;
                record.error = Some("session home is missing".into());
                let _ = self.db.upsert(&record);
            }
            return;
        }
        // Re-lift the runtime (processes + services) if the backend is there.
        // A fresh runtime has no processes, so `resume` restarts them — but it
        // only accepts Idle/Suspended. Sessions left Running/Creating by the
        // restart must be marked idle first, or recovery errors and the whole
        // workflow stalls until a human recreates them.
        if let Some(backend) = self.backends.get("nix") {
            record.status = SessionStatus::Idle;
            let mut running = record.clone();
            // Hold the runtime lock for the whole start so a webhook delivered
            // during recovery waits for the service instead of POSTing to a
            // port that is not listening yet.
            let lock = self.runtime_lock(&running.id);
            let _guard = lock.lock().await;
            // Exact under the lock (see `resume`): a session deleted since
            // `recover` listed it is not started at all.
            if self.db.is_tombstone(&running.id).unwrap_or(false) {
                return;
            }
            if let Err(err) = backend.resume(&mut running).await {
                runtime_log(format!(
                    "session {} recovery failed: {}",
                    record.id, err.message
                ));
                if self.db.is_tombstone(&running.id).unwrap_or(false) {
                    self.stop_deleted(backend.as_ref(), &mut running, "a failed recovery")
                        .await;
                }
            } else if let Ok(false) = self.db.upsert(&running) {
                // Deleted (kept as a tombstone) while it was being recovered.
                self.stop_deleted(backend.as_ref(), &mut running, "its recovery")
                    .await;
            } else {
                self.after_start(&running).await;
                // A redeploy that killed the runtime mid-turn left the turn
                // pending. Replay it idempotently once the service is back so
                // the work service attaches instead of losing the turn.
                if let Some(pending) = running.pending_turn.clone() {
                    tokio::spawn(run_and_settle(
                        self.db.clone(),
                        self.bridge.clone(),
                        running,
                        pending.work,
                        pending.key,
                        None,
                    ));
                }
            }
        }
    }

    /// Refuse every new turn from now on. Idempotent; called by `shutdown`
    /// before it waits, and by tests that model a draining runtime.
    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Refuse work delivered while the runtime is draining. A turn started now
    /// would be killed by the shutdown already in flight.
    fn refuse_when_draining(&self, session: &SessionRecord, what: &str) -> Result<(), RigError> {
        if !self.draining.load(Ordering::SeqCst) {
            return Ok(());
        }
        runtime_log(format!(
            "session {} {what} refused: the runtime is shutting down",
            session.id
        ));
        Err(RigError::new("runtime is shutting down; retry"))
    }

    /// Wait (bounded) for the turns that were already running to settle.
    /// Returns how many were still running when the budget ran out.
    ///
    /// A turn that outlives the budget is not lost: an HTTP work turn keeps its
    /// `pendingTurn` and the runtime replays it after the restart, and an ACP
    /// turn resumes its harness conversation through `session/load`. No new
    /// turn starts while this waits, so the set only shrinks.
    pub async fn wait_for_turns(&self, grace: Duration) -> usize {
        let deadline = Instant::now() + grace;
        loop {
            let running: Vec<String> = self
                .db
                .list()
                .unwrap_or_default()
                .into_iter()
                .filter(|session| session.status == SessionStatus::Running)
                .map(|session| session.address().to_string())
                .collect();
            if running.is_empty() {
                return 0;
            }
            if Instant::now() >= deadline {
                runtime_log(format!(
                    "shutdown: {} session(s) still running after {}ms: {}",
                    running.len(),
                    grace.as_millis(),
                    running.join(", ")
                ));
                return running.len();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Graceful shutdown: refuse new turns, let the running ones settle, then
    /// SIGTERM every session's services and MCP servers, give them up to
    /// `service_grace` to exit (a Flue service drains its accepted work at the
    /// turn boundary), then SIGKILL whatever is left.
    pub async fn shutdown(&self, budget: ShutdownBudget) {
        self.begin_drain();
        self.wait_for_turns(budget.turn_grace).await;
        let grace = budget.service_grace;
        let sessions = self.db.list().unwrap_or_default();
        let mut pids: Vec<u32> = crate::session_services::tracked_pids();
        pids.extend(crate::session_processes::tracked_pids());
        for session in sessions.iter().filter(|s| s.status.is_live()) {
            crate::session_processes::stop_session_processes(session);
            crate::session_services::stop_session_services(session).await;
        }
        let deadline = std::time::Instant::now() + grace;
        loop {
            pids.retain(|pid| crate::session_processes::pid_alive(*pid));
            if pids.is_empty() || std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        for pid in pids {
            runtime_log(format!("shutdown: SIGKILL session pid {pid}"));
            crate::session_processes::sigkill(pid);
        }
    }
}

/// Drain an orphaned pending turn, then persist and run `work` as the new
/// pending turn. Re-reads the session from the store so it sees the latest
/// pending state even when the caller passed a stale copy.
async fn enqueue_with_drain(
    db: SessionStore,
    bridge: AcpBridge,
    session_id: String,
    work: SessionWork,
) {
    if let Ok(Some(fresh)) = db.get(&session_id) {
        if let Some(pending) = fresh.pending_turn.clone() {
            run_and_settle(
                db.clone(),
                bridge.clone(),
                fresh,
                pending.work,
                pending.key,
                None,
            )
            .await;
        }
    }
    let Ok(Some(mut fresh)) = db.get(&session_id) else {
        return;
    };
    // Only an HTTP work service can replay idempotently, so an ACP turn carries
    // no key and is never persisted as pending. ACP survives a restart by
    // resuming its conversation (see `acp-session.json`), not by re-delivery.
    let resumable = crate::harness_runner::session_work_is_resumable(&fresh);
    let key = if resumable {
        uuid::Uuid::new_v4().to_string()
    } else {
        String::new()
    };
    if resumable {
        fresh.pending_turn = Some(PendingTurn {
            key: key.clone(),
            work: work.clone(),
            receipt: None,
            started: false,
            cursor: None,
        });
        let _ = db.upsert(&fresh);
    }
    run_and_settle(db, bridge, fresh, work, key, None).await;
}

/// Run one work-service turn through the per-session FIFO, stream updates into
/// the ACP bridge, then settle: record analytics and clear the persisted
/// pending turn — unless the harness was interrupted, in which case it stays
/// pending for a replay on the next work delivery or restart.
async fn run_and_settle(
    db: SessionStore,
    bridge: AcpBridge,
    session: SessionRecord,
    work: SessionWork,
    key: String,
    turn_id: Option<String>,
) -> crate::harness_runner::HarnessRunResult {
    let started = std::time::Instant::now();
    // A re-delivery of an interrupted turn: its prompt is already in the
    // transcript when it started, and `cursor` is how far its updates got.
    let resumed = session
        .pending_turn
        .as_ref()
        .filter(|pending| !key.is_empty() && pending.key == key);
    let record_prompt = !resumed.is_some_and(|pending| pending.started);
    let after = resumed.and_then(|pending| pending.cursor.clone());
    let session_for_run = session.clone();
    let work_for_run = work.clone();
    let key_for_run = key.clone();
    let status_db = db.clone();
    let result = enqueue_session_turn_recording(
        &session,
        Some(&work),
        &bridge,
        turn_id.as_deref(),
        record_prompt,
        |on_update| async move {
            // Flip to `running` only once the FIFO admits this turn, and back to
            // `idle` when it finishes, so the web/API status reflects whether
            // the agent is actually working. Doing this inside the queued work
            // avoids a queued turn marking an idle session running while an
            // earlier turn is the one still executing.
            set_live_status(&status_db, &session_for_run.id, SessionStatus::Running);
            let turn = (!key_for_run.is_empty()).then(|| {
                update_pending_turn(&status_db, &session_for_run.id, &key_for_run, |pending| {
                    pending.started = true;
                });
                TurnDelivery {
                    on_cursor: Some(pending_cursor_saver(
                        status_db.clone(),
                        session_for_run.id.clone(),
                        key_for_run.clone(),
                    )),
                    key: key_for_run.clone(),
                    after,
                }
            });
            let result =
                run_session_harness(&session_for_run, Some(&work_for_run), Some(on_update), turn)
                    .await
                    .unwrap_or_else(|err| crate::harness_runner::HarnessRunResult {
                        code: 1,
                        stop_reason: "error".into(),
                        output: err.message,
                        transient: true,
                        ..Default::default()
                    });
            set_live_status(&status_db, &session_for_run.id, SessionStatus::Idle);
            touch_last_active(&status_db, &session_for_run.id);
            result
        },
    )
    .await;
    if let Some(receipt) = result.receipt.clone() {
        update_pending_receipt(&db, &session.id, receipt);
    }
    // The throttled saves may lag; the turn's last cursor is exact.
    if let Some(cursor) = result.cursor.clone().filter(|_| !key.is_empty()) {
        update_pending_turn(&db, &session.id, &key, |pending| {
            pending.cursor = Some(cursor);
        });
    }
    if !key.is_empty() && !result.transient {
        clear_pending_turn(&db, &session.id);
    }
    let duration_ms = started.elapsed().as_millis() as i64;
    crate::analytics::record_turn(
        &session,
        crate::analytics::TurnStats {
            prompt_count: work.prompt.is_some() as i64,
            response_count: (!result.output.is_empty() || result.updates.is_some()) as i64,
            prompt_to_first_response_duration_ms: duration_ms.max(1),
            response_duration_ms: duration_ms.max(1),
            result: if result.stop_reason == "error" {
                rig_core::analytics::event::AnalyticsResult::Failure
            } else {
                rig_core::analytics::event::AnalyticsResult::Success
            },
        },
    );
    runtime_log(format!(
        "session {} turn done stop={} code={} transient={}",
        session.id, result.stop_reason, result.code, result.transient
    ));
    result
}

/// Update a live session's status, ignoring sessions that have since left a
/// live state (stopped, failed, suspended) so a settling turn never resurrects
/// a session a client stopped.
fn set_live_status(db: &SessionStore, id: &str, status: SessionStatus) {
    if let Ok(Some(mut record)) = db.get(id) {
        let live = matches!(
            record.status,
            SessionStatus::Creating | SessionStatus::Running | SessionStatus::Idle
        );
        if live && record.status != status {
            record.status = status;
            let _ = db.upsert(&record);
        }
    }
}

fn clear_pending_turn(db: &SessionStore, id: &str) {
    if let Ok(Some(mut record)) = db.get(id) {
        record.pending_turn = None;
        let _ = db.upsert(&record);
    }
}

/// Change the pending turn `key` of session `id`, if it is still the pending one.
fn update_pending_turn(
    db: &SessionStore,
    id: &str,
    key: &str,
    change: impl FnOnce(&mut PendingTurn),
) {
    if let Ok(Some(mut record)) = db.get(id) {
        if let Some(pending) = record
            .pending_turn
            .as_mut()
            .filter(|pending| pending.key == key)
        {
            change(pending);
            let _ = db.upsert(&record);
        }
    }
}

/// How often a streaming turn saves its cursor. Each update already costs a
/// transcript row; saving the session record for every token would double the
/// writes, so a crash may repeat at most this much of the turn.
const PENDING_CURSOR_SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Save the cursors a work service streams onto the pending turn, at most once
/// per [`PENDING_CURSOR_SAVE_INTERVAL`].
fn pending_cursor_saver(db: SessionStore, id: String, key: String) -> CursorCallback {
    let last_saved = std::sync::Mutex::new(None::<Instant>);
    Arc::new(move |cursor: &Value| {
        {
            let mut last = last_saved.lock().expect("cursor save time");
            if last.is_some_and(|at| at.elapsed() < PENDING_CURSOR_SAVE_INTERVAL) {
                return;
            }
            *last = Some(Instant::now());
        }
        update_pending_turn(&db, &id, &key, |pending| {
            pending.cursor = Some(cursor.clone());
        });
    })
}

fn update_pending_receipt(db: &SessionStore, id: &str, receipt: Value) {
    if let Ok(Some(mut record)) = db.get(id) {
        if let Some(pending) = record.pending_turn.as_mut() {
            pending.receipt = Some(receipt);
            let _ = db.upsert(&record);
        }
    }
}

fn spec_from_record(record: &SessionRecord) -> Option<SessionSpec> {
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

/// The workdir recycle must leave alone: every workdir the session does not
/// own. A `clone` workdir and the default `persistent` one named after the
/// session are the session's; a `host` bind and a shared persistent name are
/// not. With no spec on the record, the host path is protected.
fn protected_workdir(record: &SessionRecord) -> Option<PathBuf> {
    let fs = record.fs.as_ref()?;
    let owned = match &record.workdir {
        Some(rig_core::session_wire::WorkdirSpec::Clone { .. }) => true,
        Some(rig_core::session_wire::WorkdirSpec::Persistent { name }) => name == &record.id,
        Some(rig_core::session_wire::WorkdirSpec::Host { .. }) | None => false,
    };
    if owned || fs.workdir_host_path.is_empty() {
        return None;
    }
    let path = Path::new(&fs.workdir_host_path);
    Some(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// Remove `path` and what is under it, but never through a symlink (the link
/// itself goes), never across a mount point onto another filesystem, and never
/// into `protected`. What it skips stays, and so do its parents.
fn remove_contained(path: &Path, protected: Option<&Path>) {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let parent_dev = path
        .parent()
        .and_then(|parent| std::fs::symlink_metadata(parent).ok())
        .map(|parent| parent.dev());
    if parent_dev.is_some_and(|dev| dev != meta.dev()) {
        runtime_log(format!(
            "recycle: kept {}: it is a mount point",
            path.display()
        ));
        return;
    }
    remove_dir_on_device(path, meta.dev(), protected);
}

fn remove_dir_on_device(dir: &Path, dev: u64, protected: Option<&Path>) {
    use std::os::unix::fs::MetadataExt;
    if let Some(protected) = protected {
        let here = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if here == protected {
            runtime_log(format!(
                "recycle: kept {}: it is a workdir the session does not own",
                dir.display()
            ));
            return;
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() {
                let _ = std::fs::remove_file(&path);
            } else if meta.dev() != dev {
                runtime_log(format!(
                    "recycle: kept {}: it is a mount point",
                    path.display()
                ));
            } else {
                remove_dir_on_device(&path, dev, protected);
            }
        }
    }
    // Fails, and keeps the directory, when something under it was kept.
    let _ = std::fs::remove_dir(dir);
}

/// Whether recycle keeps `record`'s home (`lifecycle.persistentHome`).
fn keeps_home(record: &SessionRecord) -> bool {
    record
        .lifecycle
        .as_ref()
        .is_some_and(|lifecycle| lifecycle.persistent_home)
}

/// Resolve a session's lifecycle policy from the materialized agent manifest,
/// falling back to the runtime's configured defaults.
pub fn read_lifecycle(home: &Path, defaults: LifecycleDefaults) -> SessionLifecycle {
    let mut lc = SessionLifecycle {
        idle_timeout_ms: defaults.idle_timeout_ms,
        recycle_after_ms: defaults.recycle_after_ms,
        keep_paths: Vec::new(),
        persistent_home: false,
    };
    let Ok(text) = crate::beneath::read_home_text(home, "runtime.json") else {
        return lc;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return lc;
    };
    let Some(lifecycle) = value.get("lifecycle") else {
        return lc;
    };
    if let Some(n) = lifecycle.get("idleTimeoutMs").and_then(Value::as_u64) {
        lc.idle_timeout_ms = n;
    }
    if let Some(n) = lifecycle.get("recycleAfterMs").and_then(Value::as_u64) {
        lc.recycle_after_ms = n;
    }
    if let Some(keep) = lifecycle.get("persistentHome").and_then(Value::as_bool) {
        lc.persistent_home = keep;
    }
    if let Some(arr) = lifecycle.get("keepPaths").and_then(Value::as_array) {
        lc.keep_paths = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    }
    lc
}

/// Basename of a `/nix/store/<name>` or realized dest-store path, `""` when
/// the path has no final component.
fn store_basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
}

/// Store paths the local pulled-image index references.
fn image_store_references(data_dir: &Path) -> Result<Vec<String>, RigError> {
    let db = open_rig_db(data_dir)?;
    all_referenced_store_paths(&db)
}

/// Each entry of the shared store (`store/nix/store`) with the time it was
/// installed, and the set the shared database registers. The time is the
/// path's `registrationTime` (Nix gives every store file an mtime of 1), or
/// its inode change time when no row registers it.
fn store_entry_ages(data_dir: &Path) -> (Vec<(String, std::time::SystemTime)>, HashSet<String>) {
    use std::os::unix::fs::MetadataExt;
    let store_dir = data_dir.join("store/nix/store");
    let db = data_dir.join("store/nix/var/nix/db/db.sqlite");
    let conn = db
        .is_file()
        .then(|| {
            rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .and_then(|conn| {
                conn.busy_timeout(std::time::Duration::from_secs(10))?;
                Ok(conn)
            })
            .ok()
        })
        .flatten();
    let registration = |name: &str| -> Option<i64> {
        let conn = conn.as_ref()?;
        let path = format!("/nix/store/{name}");
        conn.query_row(
            "SELECT registrationTime FROM ValidPaths WHERE path = ?1",
            [&path],
            |row| row.get::<_, i64>(0),
        )
        .ok()
    };
    let mut entries = Vec::new();
    let mut registered = HashSet::new();
    for (name, path) in crate::gc::list_dir(&store_dir) {
        // Only store paths: never `.links` (Nix's hard-link pool) or the
        // `<path>.lock` an install holds.
        if !is_store_name(&name) {
            continue;
        }
        let time = match registration(&name) {
            Some(secs) => {
                registered.insert(name.clone());
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs.max(0) as u64)
            }
            None => match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    std::time::UNIX_EPOCH
                        + std::time::Duration::from_secs(meta.ctime().max(0) as u64)
                }
                Err(_) => continue,
            },
        };
        entries.push((name, time));
    }
    (entries, registered)
}

/// Whether a store directory entry is a store path GC may consider: not a
/// dot entry (`.links`, Nix's hard-link pool) and not the `<path>.lock` an
/// install holds.
fn is_store_name(name: &str) -> bool {
    !name.starts_with('.') && !name.ends_with(".lock")
}

/// Seconds since the epoch of an RFC 3339 timestamp.
fn rfc3339_secs(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp())
}

/// The latest time the record shows the session working: created, last
/// active or stopped; now for one that is running.
fn session_pin_secs(record: &SessionRecord) -> i64 {
    let stopped = matches!(
        record.status,
        SessionStatus::Stopped
            | SessionStatus::Failed
            | SessionStatus::Archived
            | SessionStatus::Recycled
            | SessionStatus::Unbound
    ) || record.recycled_at.is_some();
    if !stopped {
        return chrono::Utc::now().timestamp();
    }
    [
        Some(record.created_at.as_str()),
        record.last_active_at.as_deref(),
        record.stopped_at.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(rfc3339_secs)
    .max()
    .unwrap_or(i64::MAX)
}

/// How long a GC pass waits for the store lock before it skips the store.
const STORE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Largest session overlay database GC copies to read.
const SESSION_DB_LIMIT: u64 = 256 << 20;

/// Copy `rel` beneath the session directory `session` to `dest`, refusing a
/// symlink anywhere on the way, anything but a regular file with one link,
/// and a file over [`SESSION_DB_LIMIT`]. A FIFO or a device never blocks:
/// it opens non-blocking and is refused by its type. `Ok(false)` when the
/// file is absent.
fn copy_session_file(session: &Path, rel: &str, dest: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let root = crate::beneath::Root::open(session)?;
    let fd = match root.open_at(
        Path::new(rel),
        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
        false,
    ) {
        Ok(fd) => fd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    let file = std::fs::File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > SESSION_DB_LIMIT {
        return Err(std::io::Error::other(
            "not a regular file with one link under the size limit",
        ));
    }
    let mut out = std::fs::File::create(dest)?;
    let copied = std::io::copy(&mut file.take(SESSION_DB_LIMIT + 1), &mut out)?;
    if copied > SESSION_DB_LIMIT {
        return Err(std::io::Error::other("grew past the size limit"));
    }
    Ok(true)
}

/// A readable copy of session `id`'s overlay database in `scratch`, `Ok(None)`
/// when the session has none. The copy has its write-ahead log folded in and
/// answers the queries [`store_closure`] makes.
fn session_db_copy(sessions: &Path, id: &str, scratch: &Path) -> Result<Option<PathBuf>, String> {
    let session = sessions.join(id);
    let dest = scratch.join(format!("{id}.sqlite"));
    let rel = "nix/state/db/db.sqlite";
    if !copy_session_file(&session, rel, &dest).map_err(|err| err.to_string())? {
        return Ok(None);
    }
    let wal = scratch.join(format!("{id}.sqlite-wal"));
    copy_session_file(&session, &format!("{rel}-wal"), &wal).map_err(|err| err.to_string())?;
    let conn = rusqlite::Connection::open(&dest).map_err(|err| err.to_string())?;
    conn.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))
        .map_err(|err| err.to_string())?;
    conn.query_row("SELECT count(*) FROM ValidPaths", [], |row| {
        row.get::<_, i64>(0)
    })
    .map_err(|err| err.to_string())?;
    conn.prepare(STORE_REFS).map_err(|err| err.to_string())?;
    Ok(Some(dest))
}

/// Closure basenames of `roots`, read from every Nix database that can
/// register a path the shared store holds: the shared store's
/// (`store/nix/var/nix/db`) and each session overlay's
/// (`sessions/<id>/nix/state/db`), whose paths (a fork's, a session's own
/// builds) may reference the shared lower store. A session database is read
/// from a copy taken without following links, so a session cannot stall or
/// redirect the pass. One that cannot be copied or read keeps, instead, every
/// shared path registered by the session's `pins` time (with its closure):
/// only paths installed after that session last ran can then go, which can
/// break nothing but that session's own builds. `None` (keep everything)
/// when the shared database is missing or unreadable, or when a root sits in
/// the shared store registered nowhere, so its references are unknown. A
/// root no store holds at all (an index entry for a path that was never
/// realized here, such as a card's layer root) needs nothing: it is skipped
/// and logged instead of stopping the pass.
fn closure_basenames(
    data_dir: &Path,
    roots: &HashSet<String>,
    pins: &HashMap<String, i64>,
) -> Option<HashSet<String>> {
    let shared = data_dir.join("store/nix/var/nix/db/db.sqlite");
    let sessions_dir = data_dir.join("sessions");
    let scratch = match GcScratch::new(data_dir) {
        Ok(dir) => dir,
        Err(err) => {
            runtime_log(format!("gc: cannot make a scratch directory: {err}"));
            return None;
        }
    };
    let mut ids: Vec<String> = std::fs::read_dir(&sessions_dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    let mut dbs = vec![shared.clone()];
    let mut pin_until: Option<i64> = None;
    for id in ids {
        match session_db_copy(&sessions_dir, &id, &scratch.0) {
            Ok(Some(copy)) => dbs.push(copy),
            Ok(None) => {}
            Err(err) => {
                let pin = pins.get(&id).copied().unwrap_or(i64::MAX);
                runtime_log(format!(
                    "gc: cannot read session {id}'s store database ({err}); \
                     keeping the shared paths registered by its last run"
                ));
                pin_until = Some(pin_until.map_or(pin, |p| p.max(pin)));
            }
        }
    }
    let mut roots = roots.clone();
    if let Some(until) = pin_until {
        roots.extend(registered_until(&shared, until)?);
    }
    store_closure(&dbs, &data_dir.join("store/nix/store"), &roots)
}

/// `<data dir>/.gc-scratch`, made fresh (mode 0700) for one pass and removed
/// with it. Only the GC pass, which holds the store lock, uses it.
struct GcScratch(PathBuf);

impl GcScratch {
    fn new(data_dir: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let path = data_dir.join(".gc-scratch");
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for GcScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Basenames of the shared paths registered at or before `until` (seconds).
fn registered_until(shared: &Path, until: i64) -> Option<Vec<String>> {
    let conn = rusqlite::Connection::open_with_flags(
        shared,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(10)).ok()?;
    let mut stmt = conn
        .prepare("SELECT path FROM ValidPaths WHERE registrationTime <= ?1")
        .ok()?;
    let rows = stmt
        .query_map([until], |row| row.get::<_, String>(0))
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Some(
        rows.iter()
            .map(|path| store_basename(path).to_string())
            .filter(|name| !name.is_empty())
            .collect(),
    )
}

const STORE_REFS: &str = "SELECT target.path FROM ValidPaths source \
    JOIN Refs ON Refs.referrer = source.id \
    JOIN ValidPaths target ON target.id = Refs.reference \
    WHERE source.path = ?1";

/// [`closure_basenames`] over explicit databases; `dbs[0]` is the shared
/// store's and must exist.
fn store_closure(
    dbs: &[PathBuf],
    shared_dir: &Path,
    roots: &HashSet<String>,
) -> Option<HashSet<String>> {
    if roots.is_empty() {
        return Some(HashSet::new());
    }
    if !dbs.first().is_some_and(|db| db.is_file()) {
        return None;
    }
    let mut conns = Vec::with_capacity(dbs.len());
    for db in dbs {
        let opened = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .and_then(|conn| {
            conn.busy_timeout(std::time::Duration::from_secs(10))?;
            Ok(conn)
        });
        match opened {
            Ok(conn) => conns.push(conn),
            Err(err) => {
                runtime_log(format!("gc: cannot read {}: {err}", db.display()));
                return None;
            }
        }
    }
    let registered = |base: &str| -> Option<bool> {
        let path = format!("/nix/store/{base}");
        for conn in &conns {
            let found = conn
                .query_row("SELECT 1 FROM ValidPaths WHERE path = ?1", [&path], |_| {
                    Ok(())
                })
                .map(|_| true)
                .or_else(|err| match err {
                    rusqlite::Error::QueryReturnedNoRows => Ok(false),
                    err => Err(err),
                });
            match found {
                Ok(true) => return Some(true),
                Ok(false) => {}
                Err(err) => {
                    runtime_log(format!("gc: cannot query a store database: {err}"));
                    return None;
                }
            }
        }
        Some(false)
    };
    let mut keep = HashSet::new();
    let mut queue = Vec::new();
    let mut missing = Vec::new();
    for root in roots {
        if registered(root)? {
            keep.insert(root.clone());
            queue.push(root.clone());
        } else if std::fs::symlink_metadata(shared_dir.join(root)).is_ok() {
            runtime_log(format!(
                "gc: store GC skipped: /nix/store/{root} is in the store but registered in no database"
            ));
            return None;
        } else {
            missing.push(root.clone());
        }
    }
    if !missing.is_empty() {
        missing.sort();
        runtime_log(format!(
            "gc: {} referenced store path(s) are in no store, skipped: {}",
            missing.len(),
            missing
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    while let Some(base) = queue.pop() {
        let path = format!("/nix/store/{base}");
        for conn in &conns {
            let refs: Result<Vec<String>, rusqlite::Error> =
                conn.prepare_cached(STORE_REFS).and_then(|mut stmt| {
                    stmt.query_map([&path], |row| row.get::<_, String>(0))?
                        .collect()
                });
            let refs = match refs {
                Ok(refs) => refs,
                Err(err) => {
                    runtime_log(format!("gc: cannot query a store database: {err}"));
                    return None;
                }
            };
            for reference in refs {
                let name = store_basename(&reference).to_string();
                if !name.is_empty() && keep.insert(name.clone()) {
                    queue.push(name);
                }
            }
        }
    }
    Some(keep)
}

/// Home-relative path for a keep entry, or `None` if it escapes `$HOME`.
///
/// Strips a `~/` or leading `/` prefix, then rejects anything absolute or with
/// an empty, `.`, or `..` component so a `//`-style entry can never resolve to
/// the host root.
pub fn normalize_keep(raw: &str) -> Option<String> {
    let trimmed = raw
        .strip_prefix("~/")
        .unwrap_or_else(|| raw.strip_prefix('/').unwrap_or(raw));
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .split('/')
        .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return None;
    }
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::CurDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some(trimmed.to_string())
}

fn touch_last_active(db: &SessionStore, id: &str) {
    if let Ok(Some(mut record)) = db.get(id) {
        record.last_active_at = Some(now_rfc3339_millis());
        let _ = db.upsert(&record);
    }
}

/// The latest `deleted_at` whose transcript has outlived `retention` at `now`.
fn transcript_cutoff(now: std::time::SystemTime, retention: Duration) -> String {
    let ms = now
        .checked_sub(retention)
        .unwrap_or(std::time::UNIX_EPOCH)
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    rig_core::core::time::rfc3339_millis(ms.div_euclid(1000), ms.rem_euclid(1000) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A work service on a std thread that answers one POST per script, in
    /// order, with a chunked NDJSON body, and hands back each request body.
    fn scripted_work_service(
        scripts: Vec<Vec<serde_json::Value>>,
    ) -> (u16, std::sync::mpsc::Receiver<serde_json::Value>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind work service");
        let port = listener.local_addr().expect("work service address").port();
        let (bodies, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for frames in scripts {
                let Ok((mut socket, _)) = listener.accept() else {
                    return;
                };
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let body = loop {
                    let Ok(read) = socket.read(&mut buffer) else {
                        return;
                    };
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break body.to_string();
                        }
                    }
                    if read == 0 {
                        return;
                    }
                };
                let _ = bodies.send(serde_json::from_str(&body).unwrap_or_default());
                let head = "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\n\r\n";
                let _ = socket.write_all(head.as_bytes());
                let settles = frames.last().is_some_and(|frame| frame.get("ok").is_some());
                for frame in frames {
                    let line = format!("{frame}\n");
                    let _ = socket.write_all(format!("{:x}\r\n", line.len()).as_bytes());
                    let _ = socket.write_all(line.as_bytes());
                    let _ = socket.write_all(b"\r\n");
                }
                // Without a settlement, no terminating chunk: the connection
                // reads as one that broke mid-turn.
                if settles {
                    let _ = socket.write_all(b"0\r\n\r\n");
                }
                let _ = socket.flush();
            }
        });
        (port, received)
    }

    #[tokio::test]
    async fn a_redelivered_turn_resumes_after_what_the_transcript_already_holds() {
        let chunk = |n: u64| {
            serde_json::json!({
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": format!("part {n}")}},
                "cursor": {"batch": n, "index": 0}
            })
        };
        let receipt = serde_json::json!({"receipt": {"submissionId": "sub_ik_1"}});
        let (port, bodies) = scripted_work_service(vec![
            // The first delivery breaks after two updates.
            vec![receipt.clone(), chunk(1), chunk(2)],
            // The re-delivery streams only what came after them, then settles.
            vec![
                receipt,
                chunk(3),
                serde_json::json!({"ok": true, "stopReason": "end_turn", "output": "done", "code": 0}),
            ],
        ]);

        let (dir, registry) = registry();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("harness.json"), r#"{"mode": "service"}"#).unwrap();
        std::fs::write(
            home.join("services.json"),
            serde_json::json!({"services": {"flue": {
                "command": ["flue-agent-server"],
                "work": {"kind": "http", "url": format!("http://127.0.0.1:{port}/v1/prompt")}
            }}})
            .to_string(),
        )
        .unwrap();
        // The bridge is one per process and other tests swap its store, so
        // the session id is unique and its transcript is held in memory from
        // the start (`transcript` marks it loaded).
        let id = format!("s-resume-{}", uuid::Uuid::new_v4());
        assert!(registry.bridge().transcript(&id).is_empty());
        let mut session = running_session(&registry, &id);
        session.fs = Some(
            serde_json::from_value(serde_json::json!({
                "homeDir": home.to_string_lossy(),
                "workdirHostPath": dir.path().to_string_lossy(),
                "rootStorePath": "/nix/store/none",
            }))
            .unwrap(),
        );
        let work = SessionWork {
            prompt: Some("do the thing".into()),
            context: None,
        };
        session.pending_turn = Some(PendingTurn {
            key: "turn-1".into(),
            work: work.clone(),
            receipt: None,
            started: false,
            cursor: None,
        });
        registry.db.upsert(&session).unwrap();

        let first = run_and_settle(
            registry.db.clone(),
            registry.bridge().clone(),
            session,
            work,
            "turn-1".into(),
            None,
        )
        .await;
        assert!(first.transient, "{}", first.output);
        let first_body = bodies.recv().unwrap();
        assert_eq!(first_body["idempotencyKey"], "turn-1");
        assert!(first_body.get("after").is_none(), "{first_body}");
        let pending = registry.db.get(&id).unwrap().unwrap().pending_turn.unwrap();
        assert!(pending.started);
        assert_eq!(
            pending.cursor,
            Some(serde_json::json!({"batch": 2, "index": 0}))
        );

        let fresh = registry.db.get(&id).unwrap().unwrap();
        let second = registry.resume_pending_turn(&fresh).await.unwrap();
        assert_eq!(second.stop_reason, "end_turn", "{}", second.output);
        let second_body = bodies.recv().unwrap();
        assert_eq!(second_body["idempotencyKey"], "turn-1");
        assert_eq!(
            second_body["after"],
            serde_json::json!({"batch": 2, "index": 0})
        );
        assert!(registry
            .db
            .get(&id)
            .unwrap()
            .unwrap()
            .pending_turn
            .is_none());

        // The break itself stays in the transcript as an error chunk.
        let (errors, texts): (Vec<_>, Vec<_>) = registry
            .bridge()
            .transcript(&id)
            .into_iter()
            .partition(|update| update.update["_meta"][crate::acp::ERROR_META_KEY] == true);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let texts: Vec<String> = texts
            .into_iter()
            .filter_map(|update| {
                update.update["content"]["text"]
                    .as_str()
                    .map(str::to_string)
            })
            .collect();
        assert_eq!(
            texts,
            ["do the thing", "part 1", "part 2", "part 3"],
            "the prompt and every update are recorded once"
        );
    }

    fn registry() -> (tempfile::TempDir, Arc<SessionRegistry>) {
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

    fn running_session(registry: &SessionRegistry, id: &str) -> SessionRecord {
        let mut record = SessionRecord::new(id.into(), None, "a".into(), "nix".into(), "t".into());
        record.status = SessionStatus::Running;
        registry.db.upsert(&record).unwrap();
        record
    }

    /// The one `SessionSpec` literal these tests build from.
    fn session_spec(id: String, name: &str, agent: String) -> SessionSpec {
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

    fn spec_named(name: &str) -> SessionSpec {
        session_spec(
            uuid::Uuid::new_v4().to_string(),
            name,
            "agency-developer".into(),
        )
    }

    fn message() -> Value {
        serde_json::json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}})
    }

    #[test]
    fn the_transcript_cutoff_is_now_minus_the_window() {
        let now = std::time::UNIX_EPOCH + Duration::from_millis(86_400_000 + 1_250);
        assert_eq!(
            transcript_cutoff(now, Duration::from_millis(1_000)),
            "1970-01-02T00:00:00.250Z"
        );
        assert_eq!(
            transcript_cutoff(now, Duration::ZERO),
            "1970-01-02T00:00:01.250Z"
        );
        assert_eq!(
            transcript_cutoff(now, Duration::from_secs(10 * 86_400)),
            "1970-01-01T00:00:00.000Z"
        );
    }

    #[tokio::test]
    async fn delete_without_transcript_retention_removes_the_transcript() {
        let (_dir, registry) = registry();
        assert_eq!(registry.transcript_retention(), Duration::ZERO);
        running_session(&registry, "s1");
        registry
            .db
            .append_session_update("s1", "2026-12-09T09:00:01.000Z", &message())
            .unwrap();
        assert!(registry.delete("s1").await.unwrap());
        assert!(registry.get("s1").unwrap().is_none());
        assert!(registry.db.session_updates("s1").unwrap().is_empty());
    }

    #[tokio::test]
    async fn delete_with_transcript_retention_tombstones_and_frees_the_name() {
        let (_dir, registry) = registry();
        registry.set_transcript_retention(Duration::from_secs(3600));
        let first = registry
            .begin_create(&mut spec_named("review-mr-42"))
            .unwrap();
        registry
            .db
            .append_session_update(&first.id, "2026-12-09T09:00:01.000Z", &message())
            .unwrap();

        assert!(registry.delete("review-mr-42").await.unwrap());

        assert!(registry.resolve("review-mr-42").unwrap().is_none());
        assert!(registry.resolve(&first.id).unwrap().is_none());
        assert!(registry.list().unwrap().is_empty());
        assert_eq!(registry.db.session_updates(&first.id).unwrap().len(), 1);
        let second = registry
            .begin_create(&mut spec_named("review-mr-42"))
            .expect("the name is free again");
        assert_ne!(second.id, first.id);
        assert!(
            !registry.delete(&first.id).await.unwrap(),
            "a tombstone is not deleted twice"
        );
    }

    /// One pause point: `pass` tells the test it arrived, then waits until
    /// the test releases it. `Notify` keeps a permit, so either side may go
    /// first.
    #[derive(Default)]
    struct Gate {
        arrived: tokio::sync::Notify,
        release: tokio::sync::Notify,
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
    struct Fake {
        start: Gate,
        first_stop: Option<Gate>,
        /// `resume` starts, then fails: a start that leaves processes behind.
        fail_resume: bool,
        stopped: AtomicBool,
        started: AtomicBool,
        stops_after_start: std::sync::atomic::AtomicUsize,
    }

    impl Fake {
        fn mark_started(&self, record: &mut SessionRecord, status: SessionStatus) {
            self.started.store(true, Ordering::SeqCst);
            record.status = status;
        }

        /// How many times the backend was stopped after a start finished: what
        /// stopping the processes that start left behind looks like here.
        fn stops_after_start(&self) -> usize {
            self.stops_after_start.load(Ordering::SeqCst)
        }
    }

    struct FakeBackend(Arc<Fake>);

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
    fn fake_registry(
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

    /// Records each park and resume, and the env the session holds at resume:
    /// what a service restart would start with.
    #[derive(Default)]
    struct EnvRestarts {
        parks: std::sync::atomic::AtomicUsize,
        resumed_with: std::sync::Mutex<Vec<BTreeMap<String, String>>>,
    }

    struct EnvBackend(Arc<EnvRestarts>);

    #[async_trait::async_trait]
    impl Backend for EnvBackend {
        fn id(&self) -> &'static str {
            "envtest"
        }

        fn capabilities(&self) -> crate::backends::Capabilities {
            crate::backends::Capabilities::nix()
        }

        async fn create(&self, _spec: &SessionSpec) -> Result<SessionRecord, RigError> {
            unreachable!("the tests seed their sessions")
        }

        async fn park(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
            self.0.parks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn resume(&self, record: &mut SessionRecord) -> Result<(), RigError> {
            self.0.resumed_with.lock().unwrap().push(record.env.clone());
            record.status = SessionStatus::Idle;
            Ok(())
        }
    }

    fn env_registry(
        status: SessionStatus,
    ) -> (tempfile::TempDir, Arc<SessionRegistry>, Arc<EnvRestarts>) {
        let (dir, mut registry) = registry();
        let restarts = Arc::new(EnvRestarts::default());
        Arc::get_mut(&mut registry)
            .expect("sole owner")
            .backends
            .insert("envtest", Box::new(EnvBackend(restarts.clone())));
        let mut record = SessionRecord::new(
            "s1".into(),
            Some("agency-1-4-scaffolder".into()),
            "a".into(),
            "envtest".into(),
            "t".into(),
        );
        record.status = status;
        record.env = env(&[("GITHUB_TOKEN", "ghs_old"), ("KIT_FORGE", "github")]);
        registry.db.upsert(&record).unwrap();
        (dir, registry, restarts)
    }

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn a_trigger_env_that_changes_restarts_an_idle_session_with_it() {
        let (_dir, registry, restarts) = env_registry(SessionStatus::Idle);
        let record = registry
            .refresh_env("s1", &env(&[("GITHUB_TOKEN", "ghs_new")]))
            .await
            .unwrap();
        let want = env(&[("GITHUB_TOKEN", "ghs_new"), ("KIT_FORGE", "github")]);
        assert_eq!(record.env, want);
        assert_eq!(registry.get("s1").unwrap().unwrap().env, want);
        assert_eq!(restarts.parks.load(Ordering::SeqCst), 1);
        assert_eq!(*restarts.resumed_with.lock().unwrap(), vec![want]);
    }

    #[tokio::test]
    async fn the_same_trigger_env_restarts_nothing() {
        let (_dir, registry, restarts) = env_registry(SessionStatus::Idle);
        registry
            .refresh_env("s1", &env(&[("GITHUB_TOKEN", "ghs_old")]))
            .await
            .unwrap();
        assert_eq!(restarts.parks.load(Ordering::SeqCst), 0);
        assert!(restarts.resumed_with.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_session_in_a_turn_keeps_running_and_stores_the_new_env() {
        let (_dir, registry, restarts) = env_registry(SessionStatus::Running);
        registry
            .refresh_env("s1", &env(&[("GITHUB_TOKEN", "ghs_new")]))
            .await
            .unwrap();
        assert_eq!(restarts.parks.load(Ordering::SeqCst), 0);
        assert_eq!(
            registry.get("s1").unwrap().unwrap().env.get("GITHUB_TOKEN"),
            Some(&"ghs_new".to_string())
        );
    }

    /// A settled session on backend `backend`, named `review-mr-42`.
    fn live_session(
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

    fn assert_unreachable(registry: &SessionRegistry, id: &str) {
        assert!(registry.resolve(id).unwrap().is_none());
        assert!(registry.resolve("review-mr-42").unwrap().is_none());
        assert!(registry.list().unwrap().is_empty());
    }

    /// Delete a session while its create is still running, then let the
    /// create finish.
    async fn delete_while_creating(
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
    fn unbound(registry: &SessionRegistry) -> SessionRecord {
        registry
            .begin_unbound(
                &uuid::Uuid::new_v4().to_string(),
                "fake",
                None,
                Some("/home/dev/project".into()),
            )
            .expect("unbound")
    }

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
    async fn the_reaper_deletes_unbound_sessions_after_their_ttl() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        registry.set_unbound_ttl(Duration::from_secs(600));
        let probe = unbound(&registry);
        let picked = unbound(&registry);
        fake.start.release.notify_one();
        registry
            .bind_agent(&picked.id, "echo", None)
            .await
            .expect("bind");
        registry.when_settled(&picked.id, 5_000).await;

        let soon = chrono::Utc::now() + chrono::Duration::minutes(5);
        let report = registry.run_lifecycle_pass(soon).await.unwrap();
        assert_eq!(report.unbound, 0, "not yet");
        let later = chrono::Utc::now() + chrono::Duration::minutes(11);
        let report = registry.run_lifecycle_pass(later).await.unwrap();
        assert_eq!(report.unbound, 1);
        assert!(registry.get(&probe.id).unwrap().is_none());
        assert!(
            registry.get(&picked.id).unwrap().is_some(),
            "a session that picked an agent stays"
        );
    }

    #[tokio::test]
    async fn an_unbound_session_is_deleted_without_its_backend() {
        let (_dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "fake", Fake::default());
        let record = unbound(&registry);
        // Count any stop from here on.
        fake.started.store(true, Ordering::SeqCst);
        assert!(registry.delete(&record.id).await.unwrap());
        assert!(registry.get(&record.id).unwrap().is_none());
        assert_eq!(fake.stops_after_start(), 0, "nothing ran, nothing stops");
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

    #[tokio::test]
    async fn a_resume_that_a_tombstone_overtakes_stops_what_it_started() {
        let (_dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "fake", Fake::default());
        let record = live_session(&registry, "fake", SessionStatus::Idle);
        let resume = tokio::spawn({
            let registry = registry.clone();
            let id = record.id.clone();
            async move { registry.resume(&id).await }
        });

        // The tombstone lands while the backend is starting the session.
        fake.start.arrived.notified().await;
        assert!(registry
            .db
            .tombstone(&record.id, "2026-12-10T09:00:00.000Z")
            .unwrap());
        fake.start.release.notify_one();

        let err = resume.await.unwrap().expect_err("the session is gone");
        assert!(err.message.contains("not found"), "{}", err.message);
        assert_eq!(
            fake.stops_after_start(),
            1,
            "what the resume started is stopped"
        );
        assert_unreachable(&registry, &record.id);
    }

    #[tokio::test]
    async fn a_runtime_restart_that_a_tombstone_overtakes_stops_what_it_started() {
        let (_dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "fake", Fake::default());
        // `Running` before and after: the restart changes no status, so no
        // write would notice the tombstone.
        let record = live_session(&registry, "fake", SessionStatus::Running);
        let ensure = tokio::spawn({
            let registry = registry.clone();
            let mut record = record.clone();
            async move { registry.ensure_session_runtime(&mut record).await }
        });

        fake.start.arrived.notified().await;
        assert!(registry
            .db
            .tombstone(&record.id, "2026-12-10T09:00:00.000Z")
            .unwrap());
        fake.start.release.notify_one();

        assert!(!ensure.await.unwrap(), "no turn runs on a deleted session");
        assert_eq!(fake.stops_after_start(), 1);
        assert_unreachable(&registry, &record.id);
    }

    #[tokio::test]
    async fn a_recovery_that_a_tombstone_overtakes_stops_what_it_started() {
        // Recovery only lifts `nix` sessions with a home on disk.
        let (dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "nix", Fake::default());
        let mut record = live_session(&registry, "nix", SessionStatus::Running);
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        record.fs = Some(crate::session_fs::SessionFs {
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: String::new(),
            guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
            root_store_path: String::new(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        assert!(registry.db.upsert(&record).unwrap());
        let recover = tokio::spawn({
            let registry = registry.clone();
            let record = record.clone();
            async move { registry.recover_one(record).await }
        });

        fake.start.arrived.notified().await;
        assert!(registry
            .db
            .tombstone(&record.id, "2026-12-10T09:00:00.000Z")
            .unwrap());
        fake.start.release.notify_one();

        recover.await.unwrap();
        assert_eq!(fake.stops_after_start(), 1);
        assert_unreachable(&registry, &record.id);
    }

    #[tokio::test]
    async fn a_resume_that_fails_after_a_tombstone_overtook_it_still_stops_what_it_started() {
        let (_dir, registry, fake) = fake_registry(
            Duration::from_secs(3600),
            "fake",
            Fake {
                fail_resume: true,
                ..Fake::default()
            },
        );
        let record = live_session(&registry, "fake", SessionStatus::Idle);
        let resume = tokio::spawn({
            let registry = registry.clone();
            let id = record.id.clone();
            async move { registry.resume(&id).await }
        });

        fake.start.arrived.notified().await;
        assert!(registry
            .db
            .tombstone(&record.id, "2026-12-10T09:00:00.000Z")
            .unwrap());
        fake.start.release.notify_one();

        assert!(resume.await.unwrap().is_err());
        assert_eq!(
            fake.stops_after_start(),
            1,
            "a start that failed part-way is stopped too"
        );
        assert_unreachable(&registry, &record.id);
    }

    #[tokio::test]
    async fn a_resume_that_finds_a_tombstone_under_the_lock_starts_nothing() {
        let (_dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "fake", Fake::default());
        let record = live_session(&registry, "fake", SessionStatus::Idle);
        // Hold the lock so the resume reads the live row, then waits on it.
        let lock = registry.runtime_lock(&record.id);
        let held = lock.lock().await;
        let resume = tokio::spawn({
            let registry = registry.clone();
            let id = record.id.clone();
            async move { registry.resume(&id).await }
        });
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(registry
            .db
            .tombstone(&record.id, "2026-12-10T09:00:00.000Z")
            .unwrap());
        // Were the resume to start anyway, it would not wait at the gate.
        fake.start.release.notify_one();
        drop(held);

        let err = resume.await.unwrap().expect_err("the session is gone");
        assert!(err.message.contains("not found"), "{}", err.message);
        assert!(
            !fake.started.load(Ordering::SeqCst),
            "nothing starts for a deleted session"
        );
        assert_unreachable(&registry, &record.id);
    }

    #[tokio::test]
    async fn a_delete_holds_off_a_resume_until_the_tombstone_is_written() {
        // Without the runtime lock, a resume could start and write the live
        // row between the delete's stop and its tombstone: the stop misses the
        // new processes, and the tombstone then hides them.
        let (_dir, registry, fake) = fake_registry(
            Duration::from_secs(3600),
            "fake",
            Fake {
                first_stop: Some(Gate::default()),
                ..Fake::default()
            },
        );
        let record = live_session(&registry, "fake", SessionStatus::Idle);
        let delete = tokio::spawn({
            let registry = registry.clone();
            let id = record.id.clone();
            async move { registry.delete(&id).await }
        });
        fake.first_stop.as_ref().unwrap().arrived.notified().await;

        // The delete is inside its stop; a resume arrives now.
        let resume = tokio::spawn({
            let registry = registry.clone();
            let id = record.id.clone();
            async move { registry.resume(&id).await }
        });
        fake.start.release.notify_one();
        // Let the resume run as far as it can: on this single-threaded test
        // runtime it either blocks on the runtime lock or, without that lock,
        // starts and writes the live row.
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        fake.first_stop.as_ref().unwrap().release.notify_one();

        assert!(delete.await.unwrap().unwrap());
        assert!(
            resume.await.unwrap().is_err(),
            "the resume finds a tombstone"
        );
        assert!(
            !fake.started.load(Ordering::SeqCst),
            "the resume started nothing: it checked under the lock"
        );
        assert_unreachable(&registry, &record.id);
    }

    #[tokio::test]
    async fn a_failed_create_reports_its_reason_instead_of_a_missing_filesystem() {
        let (_dir, registry) = registry();
        let mut record =
            SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());
        record.status = SessionStatus::Failed;
        record.error = Some(
            "service 'flue' exited with code 1: bwrap: Can't make symlink at \
             /home/agent/workdir"
                .to_string(),
        );
        registry.db.upsert(&record).unwrap();

        let result = registry.run_turn_and_wait(record, "hello".into()).await;
        assert_eq!(result.stop_reason, "error");
        assert!(
            result.output.contains("bwrap"),
            "the create failure must be what the editor sees: {}",
            result.output
        );
    }

    #[tokio::test]
    async fn drain_refuses_new_work_and_waits_for_running_turns() {
        let (_dir, registry) = registry();
        running_session(&registry, "s1");
        assert_eq!(registry.wait_for_turns(Duration::from_millis(50)).await, 1);

        let settle = {
            let registry = registry.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let mut record = registry.db.get("s1").unwrap().unwrap();
                record.status = SessionStatus::Idle;
                registry.db.upsert(&record).unwrap();
            })
        };
        let started = Instant::now();
        let left = registry.wait_for_turns(Duration::from_secs(2)).await;
        assert_eq!(left, 0, "the turn settled inside the budget");
        assert!(
            started.elapsed() >= Duration::from_millis(100),
            "the drain waited for the turn instead of returning at once"
        );
        settle.await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_stops_accepting_turns_before_it_drains() {
        let (_dir, registry) = registry();
        let record = running_session(&registry, "s1");
        registry.begin_drain();
        assert!(registry.is_draining());
        let work = SessionWork {
            prompt: Some("hello".into()),
            context: None,
        };
        let err = registry
            .enqueue_turn(record, work)
            .await
            .expect_err("a draining runtime refuses work");
        assert!(err.message.contains("shutting down"), "{}", err.message);

        // A turn that never settles does not hold the process past its budget.
        let started = Instant::now();
        registry
            .shutdown(ShutdownBudget {
                turn_grace: Duration::from_millis(100),
                service_grace: Duration::from_millis(10),
            })
            .await;
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    fn store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let mut record =
            SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());
        record.status = SessionStatus::Idle;
        store.upsert(&record).unwrap();
        (dir, store)
    }

    fn status(store: &SessionStore) -> SessionStatus {
        store.get("s1").unwrap().unwrap().status
    }

    fn archived_record(store: &SessionStore, home: &str, keep: Vec<String>) {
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
            keep_paths: keep,
            persistent_home: false,
        });
        store.upsert(&record).unwrap();
    }

    #[test]
    fn read_lifecycle_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let lc = read_lifecycle(
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 5,
                recycle_after_ms: 7,
            },
        );
        assert_eq!(lc.idle_timeout_ms, 5);
        assert_eq!(lc.recycle_after_ms, 7);
        assert!(lc.keep_paths.is_empty());
    }

    #[test]
    fn read_lifecycle_reads_runtime_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("runtime.json"),
            r#"{"path":"/p","lifecycle":{"idleTimeoutMs":11,"recycleAfterMs":22,"keepPaths":["a","b"],"persistentHome":true}}"#,
        )
        .unwrap();
        let lc = read_lifecycle(
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 5,
                recycle_after_ms: 7,
            },
        );
        assert_eq!(lc.idle_timeout_ms, 11);
        assert_eq!(lc.recycle_after_ms, 22);
        assert_eq!(lc.keep_paths, vec!["a".to_string(), "b".to_string()]);
        assert!(lc.persistent_home);
    }

    #[test]
    fn normalize_keep_rejects_parent_escape() {
        assert_eq!(
            normalize_keep("~/.local/share/x").as_deref(),
            Some(".local/share/x")
        );
        assert_eq!(normalize_keep("/etc").as_deref(), Some("etc"));
        assert!(normalize_keep("../etc").is_none());
    }

    #[test]
    fn normalize_keep_rejects_host_root_and_escape_components() {
        for raw in ["//", "~//", "///", "/", "~/"] {
            assert!(normalize_keep(raw).is_none(), "expected None for {raw:?}");
        }
        assert!(normalize_keep("a/../b").is_none());
        assert!(normalize_keep("./x").is_none());
        assert!(normalize_keep("a//b").is_none());
    }

    #[test]
    fn a_kept_path_under_a_linked_directory_copies_nothing_from_outside() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let state = dir.path().join("state");
        let other = dir.path().join("other-session-home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(other.join(".codex")).unwrap();
        std::fs::write(other.join(".codex/auth.json"), "OTHER-SECRET").unwrap();
        std::fs::write(home.join("regular.txt"), "ok").unwrap();
        // `~/a` -> another session's home; keep `a/.codex`.
        std::os::unix::fs::symlink(&other, home.join("a")).unwrap();
        let from = crate::beneath::Root::open(&home).unwrap();
        let into = crate::beneath::Root::open(&state).unwrap();
        let rel = Path::new("a/.codex");
        assert!(crate::beneath::copy_tree(&from, rel, &into, rel).is_err());
        // The link itself is kept as a link, never as what it points at.
        crate::beneath::copy_tree(&from, Path::new("a"), &into, Path::new("a")).unwrap();
        assert!(std::fs::symlink_metadata(state.join("a"))
            .unwrap()
            .file_type()
            .is_symlink());
        crate::beneath::copy_tree(
            &from,
            Path::new("regular.txt"),
            &into,
            Path::new("regular.txt"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(state.join("regular.txt")).unwrap(),
            "ok"
        );
    }

    #[tokio::test]
    async fn archive_parks_idle_session_and_only_archive_is_recyclable() {
        let (dir, store) = store();
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        assert!(registry.archive_session("s1", "now").await.unwrap());
        let record = store.get("s1").unwrap().unwrap();
        assert_eq!(record.status, SessionStatus::Archived);
        assert_eq!(record.archived_at.as_deref(), Some("now"));
        assert!(!registry.archive_session("s1", "later").await.unwrap());
    }

    #[tokio::test]
    async fn recycle_session_preserves_kept_state_and_removes_home() {
        let (dir, store) = store();
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(home.join(".local/share/x")).unwrap();
        std::fs::write(home.join("context.json"), "{}").unwrap();
        std::fs::write(home.join(".local/share/x/f.txt"), "hi").unwrap();
        let nix_upper = dir.path().join("sessions/s1/nix/upper/abc-source");
        std::fs::create_dir_all(&nix_upper).unwrap();
        archived_record(
            &store,
            home.to_str().unwrap(),
            vec!["~/.local/share/x".to_string()],
        );
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        assert!(registry
            .recycle_session("s1", "2026-10-05T00:00:00.000Z")
            .await
            .unwrap());
        assert_eq!(status(&store), SessionStatus::Recycled);
        assert!(!home.exists());
        assert!(
            dir.path().join("sessions/s1/nix").exists(),
            "recycle leaves the overlay to the GC pass"
        );
        assert!(dir.path().join("sessions/s1/state/context.json").exists());
        assert!(dir
            .path()
            .join("sessions/s1/state/.local/share/x/f.txt")
            .exists());
    }

    /// `lifecycle.persistentHome`: recycle and the start-over keep the home
    /// (a `t3-env` user's worktrees); the rest of recycle still runs.
    #[tokio::test]
    async fn a_persistent_home_survives_recycle_and_the_start_over() {
        let (dir, store) = store();
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(home.join(".t3/worktrees/p")).unwrap();
        std::fs::write(home.join(".t3/worktrees/p/f.txt"), "mine").unwrap();
        std::fs::create_dir_all(dir.path().join("sessions/s1/nix/upper")).unwrap();
        archived_record(&store, home.to_str().unwrap(), vec![]);
        let mut record = store.get("s1").unwrap().unwrap();
        record.lifecycle.as_mut().unwrap().persistent_home = true;
        store.upsert(&record).unwrap();
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        assert!(registry
            .recycle_session("s1", "2026-10-05T00:00:00.000Z")
            .await
            .unwrap());
        assert_eq!(status(&store), SessionStatus::Recycled);
        assert!(home.join(".t3/worktrees/p/f.txt").exists());

        registry.renew_recycled("s1").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(home.join(".t3/worktrees/p/f.txt")).unwrap(),
            "mine"
        );
        assert!(!dir.path().join("sessions/s1/nix").exists());
    }

    #[tokio::test]
    async fn archive_errors_without_transitioning_when_backend_cannot_park() {
        let (dir, store) = store();
        if let Some(mut record) = store.get("s1").unwrap() {
            record.backend = "firecracker".into();
            record.status = SessionStatus::Idle;
            store.upsert(&record).unwrap();
        }
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        let err = registry.archive_session("s1", "now").await.unwrap_err();
        assert!(err.message.contains("cannot park"), "got: {}", err.message);
        assert_eq!(
            status(&store),
            SessionStatus::Idle,
            "a failed park must not leave a half-transitioned archived record"
        );
    }

    #[tokio::test]
    async fn resume_reanchors_the_idle_clock_and_clears_archived_at() {
        let (dir, store) = store();
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(&home).unwrap();
        {
            let mut record = store.get("s1").unwrap().unwrap();
            record.status = SessionStatus::Archived;
            record.archived_at = Some("2020-01-01T00:00:00.000Z".into());
            record.last_active_at = Some("2020-01-01T00:00:00.000Z".into());
            record.fs = Some(crate::session_fs::SessionFs {
                home_dir: home.to_string_lossy().into_owned(),
                workdir_host_path: format!("{}/../workdir", home.display()),
                guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
                root_store_path: "/nix/store/x".into(),
                nix_upper: None,
                nix_work: None,
                nix_state: None,
                nix_bin: None,
                materialize_path: None,
            });
            record.lifecycle = Some(SessionLifecycle {
                idle_timeout_ms: 60000,
                recycle_after_ms: 1,
                keep_paths: vec![],
                persistent_home: false,
            });
            store.upsert(&record).unwrap();
        }
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 60000,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        let resumed = registry.resume("s1").await.unwrap();
        assert_eq!(resumed.status, SessionStatus::Idle);
        assert!(
            resumed.archived_at.is_none(),
            "resume clears the archive anchor"
        );
        assert!(resumed.last_active_at.is_some());
        let report = registry
            .run_lifecycle_pass(chrono::Utc::now())
            .await
            .unwrap();
        assert_eq!(report.archived, 0);
        assert_eq!(report.recycled, 0);
        assert_eq!(status(&store), SessionStatus::Idle);
    }

    /// A session an editor closed is `stopped`; the reaper archives it after
    /// the stopped window and then recycles it on the agent's own timer.
    #[tokio::test]
    async fn a_stopped_session_is_archived_then_recycled() {
        let (dir, store) = store();
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(&home).unwrap();
        archived_record(&store, home.to_str().unwrap(), vec![]);
        {
            let mut record = store.get("s1").unwrap().unwrap();
            record.status = SessionStatus::Stopped;
            record.stopped_at = Some("2026-10-05T00:00:00.000Z".into());
            record.lifecycle.as_mut().unwrap().recycle_after_ms = 7 * 86_400_000;
            store.upsert(&record).unwrap();
        }
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        registry.set_stopped_archive_after(Duration::from_millis(3_600_000));
        let at = |t: &str| crate::lifecycle::parse_time(t).unwrap();

        let report = registry
            .run_lifecycle_pass(at("2026-10-05T00:30:00.000Z"))
            .await
            .unwrap();
        assert_eq!(report.archived, 0, "still inside the stopped window");
        assert_eq!(status(&store), SessionStatus::Stopped);

        let report = registry
            .run_lifecycle_pass(at("2026-10-05T01:00:00.000Z"))
            .await
            .unwrap();
        assert_eq!(report.archived, 1);
        assert_eq!(status(&store), SessionStatus::Archived);

        let report = registry
            .run_lifecycle_pass(at("2026-10-07T01:00:00.000Z"))
            .await
            .unwrap();
        assert_eq!(report.recycled, 0, "the agent keeps it for 7 days");

        let report = registry
            .run_lifecycle_pass(at("2026-10-12T01:00:00.000Z"))
            .await
            .unwrap();
        assert_eq!(report.recycled, 1);
        assert_eq!(status(&store), SessionStatus::Recycled);
        assert!(!home.exists());
    }

    #[tokio::test]
    async fn stop_anchors_the_stopped_clock_and_resume_clears_it() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let record = live_session(&registry, "fake", SessionStatus::Idle);
        let stopped = registry.stop(&record.id).await.unwrap();
        assert_eq!(stopped.status, SessionStatus::Stopped);
        assert!(stopped.stopped_at.is_some());
        let persisted = registry.get(&record.id).unwrap().unwrap();
        assert_eq!(persisted.stopped_at, stopped.stopped_at);
        fake.start.release.notify_one();
        let resumed = registry.resume(&record.id).await.unwrap();
        assert!(resumed.stopped_at.is_none());
    }

    /// Recycling a `host` session must leave the bound directory and every
    /// file in it alone, even where the session dir links to it.
    #[tokio::test]
    async fn recycling_a_host_session_leaves_the_host_directory_intact() {
        let (dir, store) = store();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("src")).unwrap();
        std::fs::write(project.path().join("src/main.rs"), "fn main() {}").unwrap();
        let session_dir = dir.path().join("sessions/s1");
        let home = session_dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("context.json"), "{}").unwrap();
        // The client-path layout: `$HOME/workdir` links to the guest path,
        // which on a box is the host project itself.
        std::os::unix::fs::symlink(project.path(), home.join("workdir")).unwrap();
        // A layout that put a link where a clone workdir would live.
        std::os::unix::fs::symlink(project.path(), session_dir.join("workdir")).unwrap();
        archived_record(&store, home.to_str().unwrap(), vec![]);
        {
            let mut record = store.get("s1").unwrap().unwrap();
            let host = project.path().to_string_lossy().into_owned();
            record.workdir = Some(rig_core::session_wire::WorkdirSpec::Host { path: host.clone() });
            record.fs.as_mut().unwrap().workdir_host_path = host;
            store.upsert(&record).unwrap();
        }
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        assert!(registry
            .recycle_session("s1", "2026-10-05T00:00:00.000Z")
            .await
            .unwrap());
        assert_eq!(status(&store), SessionStatus::Recycled);
        assert!(!home.exists(), "the home is trimmed");
        assert!(
            std::fs::symlink_metadata(session_dir.join("workdir")).is_err(),
            "the link is removed, not followed"
        );
        assert_eq!(
            std::fs::read_to_string(project.path().join("src/main.rs")).unwrap(),
            "fn main() {}"
        );
    }

    /// Should a `host` bind ever sit inside the session dir, recycle keeps it.
    #[test]
    fn removal_never_enters_a_protected_workdir() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("workdir");
        let project = tree.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/lib.rs"), "").unwrap();
        std::fs::write(tree.join("scratch.txt"), "").unwrap();
        let protected = std::fs::canonicalize(&project).unwrap();
        remove_contained(&tree, Some(&protected));
        assert!(project.join("src/lib.rs").exists());
        assert!(!tree.join("scratch.txt").exists());
    }

    #[tokio::test]
    async fn renewing_a_recycled_session_keeps_its_id_name_and_workdir() {
        let (dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let mut old = live_session(&registry, "fake", SessionStatus::Recycled);
        old.workdir = Some(rig_core::session_wire::WorkdirSpec::Persistent {
            name: "t3-project".into(),
        });
        old.work = Some(SessionWork {
            prompt: Some("first prompt".into()),
            context: None,
        });
        old.recycled_at = Some("2026-10-05T00:00:00.000Z".into());
        old.set_bag(Some(&crate::session::SessionBag {
            jti: "j1".into(),
            values: [("GITLAB_TOKEN".to_string(), "glpat-bag".to_string())].into(),
        }));
        registry.db.upsert(&old).unwrap();
        let session_dir = dir.path().join("sessions").join(&old.id);
        std::fs::create_dir_all(session_dir.join("state")).unwrap();
        std::fs::write(session_dir.join("state/context.json"), "{}").unwrap();
        std::fs::create_dir_all(session_dir.join("nix/upper")).unwrap();

        let (record, spec) = registry.renew_recycled(&old.id).await.unwrap();
        assert_eq!(record.id, old.id);
        assert_eq!(record.status, SessionStatus::Creating);
        assert_eq!(record.name.as_deref(), Some("review-mr-42"));
        assert!(record.recycled_at.is_none());
        assert_eq!(spec.agent, old.agent);
        assert_eq!(spec.workdir, old.workdir);
        assert!(spec.work.is_none(), "initial work is not replayed");
        assert_eq!(
            record.token_jti.as_deref(),
            Some("j1"),
            "the token still owns it"
        );
        assert_eq!(
            spec.bag
                .as_ref()
                .map(|bag| bag.values["GITLAB_TOKEN"].as_str()),
            Some("glpat-bag"),
            "the fresh start gets the sealed bag back"
        );
        assert!(session_dir.join("state/context.json").exists());
        assert!(!session_dir.join("nix").exists());

        fake.start.release.notify_one();
        let settled = registry.run_create(spec).await;
        assert_eq!(settled.status, SessionStatus::Idle);
        let stored = registry.resolve("review-mr-42").unwrap().unwrap();
        assert_eq!(stored.id, old.id);
        assert_eq!(stored.secret_env()["GITLAB_TOKEN"], "glpat-bag");

        assert!(
            registry.renew_recycled(&old.id).await.is_err(),
            "only a recycled session starts over"
        );
    }

    /// The tenant identities a record holds: a token's bag (jti), an opaque
    /// creator token, a tokenless trigger's key.
    fn owned(record: &mut SessionRecord, trigger: Option<&str>, creator: Option<&str>) {
        record.trigger_key = trigger.map(str::to_string);
        record.creator_token = creator.map(str::to_string);
    }

    fn tenants(record: &SessionRecord) -> Vec<String> {
        crate::session_secrets::tenants_of_session(record)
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

    /// A tokenless trigger's session that a restart cut short mid-create is
    /// created again as the same trigger tenant, not as the operator.
    #[tokio::test]
    async fn a_recovered_trigger_session_keeps_its_trigger_tenant() {
        let (_dir, registry, fake) =
            fake_registry(Duration::from_secs(3600), "nix", Fake::default());
        let mut record = live_session(&registry, "nix", SessionStatus::Creating);
        owned(&mut record, Some("slack-agent:slack:webhooks/slack"), None);
        record.fs = None;
        registry.db.upsert(&record).unwrap();
        fake.start.release.notify_one();
        registry.recover_one(record.clone()).await;
        let settled = registry.when_settled(&record.id, 5_000).await;
        assert_eq!(settled.status, SessionStatus::Idle);
        assert_eq!(
            settled.trigger_key.as_deref(),
            Some("slack-agent:slack:webhooks/slack")
        );
        assert_eq!(
            tenants(&settled),
            ["trigger:slack-agent:slack:webhooks/slack"]
        );
    }

    #[tokio::test]
    async fn a_renewed_recycled_session_keeps_its_trigger_tenant_and_creator() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        for (trigger, creator) in [
            (Some("slack-agent:slack:webhooks/slack"), None),
            (None, Some("tok-1")),
        ] {
            let mut old = live_session(&registry, "fake", SessionStatus::Recycled);
            old.name = Some(uuid::Uuid::new_v4().to_string());
            owned(&mut old, trigger, creator);
            registry.db.upsert(&old).unwrap();
            let (record, spec) = registry.renew_recycled(&old.id).await.unwrap();
            assert_eq!(record.trigger_key.as_deref(), trigger);
            assert_eq!(record.creator_token.as_deref(), creator);
            fake.start.release.notify_one();
            let settled = registry.run_create(spec).await;
            assert_eq!(settled.status, SessionStatus::Idle);
            let stored = registry.get(&old.id).unwrap().unwrap();
            assert_eq!(stored.trigger_key.as_deref(), trigger);
            assert_eq!(stored.creator_token.as_deref(), creator);
            assert_ne!(
                tenants(&stored),
                ["operator"],
                "never the runtime's operator"
            );
        }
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
            tenants(&settled),
            ["trigger:slack-agent:slack:webhooks/slack"]
        );
    }

    /// A thread whose agent and harness model were picked with
    /// `session/set_config_option` comes back from recycle on both.
    #[tokio::test]
    async fn a_model_picked_session_restarts_after_recycle_on_its_agent_and_inner_model() {
        let (_dir, registry, fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let record = unbound(&registry);
        fake.start.release.notify_one();
        registry
            .bind_agent(&record.id, "echo", Some("small".into()))
            .await
            .expect("bind");
        let settled = registry.when_settled(&record.id, 10_000).await;
        assert_eq!(settled.status, SessionStatus::Idle);

        registry.stop(&record.id).await.unwrap();
        assert!(registry
            .archive_session(&record.id, "2026-12-19T01:00:00.000Z")
            .await
            .unwrap());
        assert!(registry
            .recycle_session(&record.id, "2026-12-20T01:00:00.000Z")
            .await
            .unwrap());

        let (renewed, spec) = registry.renew_recycled(&record.id).await.unwrap();
        assert_eq!(renewed.agent, "echo");
        assert_eq!(spec.agent, "echo");
        assert_eq!(spec.guest_workdir.as_deref(), Some("/home/dev/project"));
        let inner =
            |record: &SessionRecord| record.acp.as_ref().and_then(|acp| acp.inner_model.clone());
        assert_eq!(inner(&renewed).as_deref(), Some("small"));
        assert!(renewed.acp.as_ref().is_some_and(|acp| acp.selectable));

        fake.start.release.notify_one();
        let settled = registry.run_create(spec).await;
        assert_eq!(settled.status, SessionStatus::Idle);
        assert_eq!(settled.agent, "echo");
        assert_eq!(
            inner(&registry.get(&record.id).unwrap().unwrap()).as_deref(),
            Some("small"),
            "the harness start re-applies the stored model"
        );
    }

    /// A session without an agent never reaches recycle; if a row says
    /// otherwise, it is not started over with no agent.
    #[tokio::test]
    async fn a_recycled_row_without_an_agent_does_not_start_over() {
        let (_dir, registry, _fake) = fake_registry(Duration::ZERO, "fake", Fake::default());
        let mut record = unbound(&registry);
        record.status = SessionStatus::Recycled;
        registry.db.upsert(&record).unwrap();
        let err = registry.renew_recycled(&record.id).await.unwrap_err();
        assert!(err.message.contains("no agent"), "{}", err.message);
    }

    #[test]
    fn set_live_status_brackets_a_turn() {
        let (_dir, store) = store();
        set_live_status(&store, "s1", SessionStatus::Running);
        assert_eq!(status(&store), SessionStatus::Running);
        set_live_status(&store, "s1", SessionStatus::Idle);
        assert_eq!(status(&store), SessionStatus::Idle);
    }

    #[test]
    fn set_live_status_does_not_resurrect_terminal_sessions() {
        let (_dir, store) = store();
        if let Some(mut record) = store.get("s1").unwrap() {
            record.status = SessionStatus::Stopped;
            store.upsert(&record).unwrap();
        }
        set_live_status(&store, "s1", SessionStatus::Running);
        assert_eq!(status(&store), SessionStatus::Stopped);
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
