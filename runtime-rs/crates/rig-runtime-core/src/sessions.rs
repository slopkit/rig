//! Session registry: the process-wide owner of sessions and backends.
//!
//! Ported from `runtime/src/sessions.ts`. One actor per session is approximated
//! here with a synchronous record plus a background create task; concurrency is
//! serialized through the SQLite store and the backend trait.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rig_core::core::error::RigError;
use tokio::sync::Mutex as AsyncMutex;

use crate::acp::AcpBridge;
use crate::backends::firecracker::FirecrackerBackend;
use crate::backends::nix::NixBackend;
use crate::backends::Backend;
use crate::session::{ListedSession, SessionRecord};
use crate::store::{SessionStore, SessionUsage};

pub use crate::gc::normalize_keep;
pub use crate::session_lifecycle::read_lifecycle;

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
    pub(crate) backends: HashMap<&'static str, Box<dyn Backend>>,
    pub(crate) db: SessionStore,
    pub(crate) bridge: AcpBridge,
    pub(crate) data_dir: PathBuf,
    pub(crate) lifecycle_defaults: LifecycleDefaults,
    pub(crate) create_locks: std::sync::Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Serializes runtime start/stop for a session so a work turn never races a
    /// recovery/resume that is still bringing the service up.
    pub(crate) runtime_locks: std::sync::Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Set by `shutdown` before it drains. No new turn starts after this, so
    /// the drain converges instead of chasing work that arrived behind it.
    pub(crate) draining: AtomicBool,
    /// `RIG_TRANSCRIPT_RETENTION_MS`: how long a deleted session's transcript
    /// stays readable. Zero, the default, deletes it with the session.
    pub(crate) transcript_retention_ms: AtomicU64,
    /// `RIG_UNBOUND_SESSION_TTL_MS`: how long an ACP session may stay without
    /// an agent before the reaper deletes it.
    pub(crate) unbound_ttl_ms: AtomicU64,
    /// Harness models per agent, for the ACP `model` option.
    pub(crate) models: crate::acp_catalog::ModelCache,
    /// `RIG_SESSION_STOPPED_ARCHIVE_AFTER_MS`: how long a stopped session waits
    /// before the reaper archives it.
    pub(crate) stopped_archive_after_ms: AtomicU64,
    /// `RIG_HOME_LOGINS`, set once at startup. None is set: no session is a
    /// personal home.
    pub(crate) homes: std::sync::OnceLock<crate::homes::HomeLogins>,
    /// When a GC pass last did its store part, for `gc_tick`. None until the
    /// first one after start.
    pub(crate) store_gc_at: std::sync::Mutex<Option<std::time::Instant>>,
}

/// Default for `RIG_UNBOUND_SESSION_TTL_MS`: ten minutes.
pub const DEFAULT_UNBOUND_TTL_MS: u64 = 600_000;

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
            homes: std::sync::OnceLock::new(),
            store_gc_at: std::sync::Mutex::new(None),
        }))
    }

    /// For tests: a bridge of its own, because the store of the shared one is
    /// swapped by every other registry the test process opens.
    #[doc(hidden)]
    pub fn own_bridge(self: &mut Arc<Self>) {
        let registry = Arc::get_mut(self).expect("sole owner");
        registry.bridge = AcpBridge::new(crate::session_logs::SessionLogStore::new(1024));
        registry.bridge.set_store(registry.db.clone());
    }

    /// Changes when a session record is written or removed.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.db.changes()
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

    /// The login names that open a personal home, once, before serving.
    pub fn set_homes(&self, homes: crate::homes::HomeLogins) {
        let _ = self.homes.set(homes);
    }

    pub fn homes(&self) -> &crate::homes::HomeLogins {
        self.homes.get_or_init(Default::default)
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

    /// [`Self::list`] with the env, token bag and home token left sealed: what
    /// a reader that only looks at the sessions uses.
    pub fn list_without_secrets(&self) -> Result<Vec<ListedSession>, RigError> {
        self.db.list_without_secrets()
    }

    /// The transcript `GET /v1/transcripts/{id}` serves, up to the last update
    /// of a running turn. Reads the store only: it never loads the session into
    /// the ACP bridge, resumes it, or touches its idle clock.
    pub fn transcript(
        &self,
        id: &str,
    ) -> Result<Option<crate::transcripts::SessionTranscript>, RigError> {
        self.bridge.flush(id);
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

    pub(crate) fn take_names(&self) -> Result<HashSet<String>, RigError> {
        Ok(self
            .db
            .list()?
            .into_iter()
            .filter_map(|record| record.name)
            .collect())
    }

    pub(crate) fn lock_for(&self, session_id: &str) -> Arc<AsyncMutex<()>> {
        self.create_locks
            .lock()
            .expect("create locks")
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Held while the processes of a session start or stop.
    pub fn runtime_lock(&self, session_id: &str) -> Arc<AsyncMutex<()>> {
        self.runtime_locks
            .lock()
            .expect("runtime locks")
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Refuse every new turn from now on. Idempotent; called by `shutdown`
    /// before it waits, and by tests that model a draining runtime.
    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }
}
