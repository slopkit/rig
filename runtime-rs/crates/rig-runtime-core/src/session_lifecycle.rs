//! Session lifecycle and recovery: suspend, resume, env refresh, stop,
//! retire, delete, archive, recycle, renewal, the reaper pass, drain and
//! shutdown, and recovery on listen.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;
use rig_core::core::time::now_rfc3339_millis;
use serde_json::Value;

use crate::backends::Backend;
use crate::gc::{keeps_home, protected_workdir, remove_contained};
use crate::log::runtime_log;
use crate::session::{SessionRecord, SessionSpec, SessionStatus};
use crate::session_create::spec_from_record;
use crate::session_turn::run_and_settle;
use crate::sessions::{LifecycleDefaults, SessionRegistry, ShutdownBudget};
use crate::store::SessionStore;
use rig_core::session_wire::SessionLifecycle;

/// Remove a session's row: outright when no transcript is kept, else as a
/// tombstone that keeps the transcript for the retention window.
fn forget(db: &SessionStore, retention: Duration, id: &str) -> Result<bool, RigError> {
    if retention.is_zero() {
        db.delete(id)
    } else {
        db.tombstone(id, &now_rfc3339_millis())
    }
}

impl SessionRegistry {
    /// [`forget`] in this registry's store.
    pub(crate) fn forget(&self, id: &str) -> Result<bool, RigError> {
        forget(&self.db, self.transcript_retention(), id)
    }

    /// Ensure the session's runtime (its services) is up before delivering
    /// work. A redeploy or crash leaves the record `Running` with no processes;
    /// without this the work POST hits a dead loopback port. Serialized with
    /// `resume`/recovery through the per-session runtime lock so a turn cannot
    /// read a half-started service's port.
    ///
    /// `false` when the session was deleted (kept as a tombstone) while its
    /// runtime started: what started is stopped again, and no turn may run.
    pub(crate) async fn ensure_session_runtime(&self, record: &mut SessionRecord) -> bool {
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
    pub(crate) async fn stop_deleted(
        &self,
        backend: &dyn Backend,
        record: &mut SessionRecord,
        during: &str,
    ) {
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
            Some(runtime.lock_owned().await)
        };
        if record.status == SessionStatus::Unbound {
            return self.forget(&record.id);
        }
        if let Some(backend) = self.backends.get(record.backend.as_str()) {
            let _ = backend.stop(&mut record).await;
        }
        crate::analytics::complete_session(&record);
        crate::session_logs::session_log_store().clear(&record.id);
        if !self.transcript_retention().is_zero() {
            // The transcript stays, with the text of a turn the delete cut off.
            self.bridge.flush(&record.id);
        }
        self.bridge.clear(&record.id);
        // A long session has many rows to delete. The lock goes with it, for a
        // caller that does not wait for the end.
        let (db, retention) = (self.db.clone(), self.transcript_retention());
        tokio::task::spawn_blocking(move || {
            let _runtime = _runtime;
            forget(&db, retention, &record.id)
        })
        .await
        .map_err(|e| RigError::new(format!("cannot delete the session: {e}")))?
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
                self.bridge.release(id);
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
        self.bridge.release(id);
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
        self.start_over(old, "was recycled")
    }

    /// Start the personal home `id` over on its agent's current image: its
    /// processes and Nix overlay go, its home, workdir, id, name and tokens
    /// stay. A home lives for months, so this is how it gets a new version of
    /// its layers. The caller has checked that the image resolves
    /// ([`Self::home_image_changed`]). Returns what [`Self::renew_recycled`]
    /// does.
    pub async fn update_home(&self, id: &str) -> Result<(SessionRecord, SessionSpec), RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let mut old = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        if !keeps_home(&old) || matches!(old.status, SessionStatus::Creating) {
            return Err(RigError::new(format!(
                "session '{id}' is {}, not a home to start over",
                old.status.as_str()
            )));
        }
        let backend = self
            .backends
            .get(old.backend.as_str())
            .ok_or_else(|| RigError::new(format!("unknown backend '{}'", old.backend)))?;
        backend.park(&mut old).await?;
        // Parking takes a while. What another request wrote meanwhile counts,
        // such as a resealed token bag.
        let old = self
            .db
            .get(id)?
            .ok_or_else(|| RigError::new(format!("session '{id}' not found")))?;
        self.start_over(old, "is a home with a new image")
    }

    /// Whether the image of `record`'s agent is another one than `record` runs.
    /// `false` when it cannot be resolved (the registry is down): what runs
    /// keeps running.
    pub async fn home_image_changed(&self, record: &SessionRecord) -> bool {
        let Some(current) = record
            .fs
            .as_ref()
            .and_then(|fs| fs.materialize_path.as_deref())
        else {
            return false;
        };
        let fetch = crate::backends::Fetch::for_tenants(
            &crate::session_secrets::tenants_of_session(record),
        );
        match self.resolve_agent_materialize(&record.agent, fetch).await {
            Ok(latest) => latest != current,
            Err(err) => {
                runtime_log(format!(
                    "session {}: cannot look for a new image: {}",
                    record.address(),
                    err.message
                ));
                false
            }
        }
    }

    /// Replace `old` by a `creating` record with the same identity. The caller
    /// holds the session's runtime lock.
    fn start_over(
        &self,
        old: SessionRecord,
        why: &str,
    ) -> Result<(SessionRecord, SessionSpec), RigError> {
        let id = old.id.as_str();
        let mut spec = spec_from_record(&old)
            .ok_or_else(|| RigError::new(format!("session '{id}' cannot be recreated")))?;
        spec.work = None;
        // Leftovers recycle does not trim (the per-session Nix overlay if GC
        // has not dropped it yet, the dev env record) belong to the old
        // start; only `state/` survives. The GC pass deletes the trash.
        let session_dir = crate::session_fs::SessionFsLayout::new(&self.data_dir, id).session_dir;
        let protected = protected_workdir(&old);
        let keep_home = keeps_home(&old);
        for (name, path) in crate::gc::list_dir(&session_dir) {
            if name != "state" && name != crate::gc::TRASH && !(keep_home && name == "home") {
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
        // A start-over that fails keeps the limit on what `state/` and the
        // transcript hold; one that succeeds reads the policy again.
        record.lifecycle = old.lifecycle.clone();
        record.env = old.env.clone();
        record.workspace = old.workspace.clone();
        record.avatar_url = old.avatar_url.clone();
        record.extra = old.extra.clone();
        record.handed_to = old.handed_to.clone();
        record.acp = old.acp.clone().map(|mut acp| {
            if acp.guest_workdir.is_none() {
                acp.guest_workdir = spec.guest_workdir.clone();
            }
            acp
        });
        // The sealed bag is the creating token's, not the old home's: the
        // fresh start gets it back, and the token keeps owning the session.
        record.own_as(&spec);
        if !self.db.upsert(&record)? {
            return Err(RigError::new(format!("session '{id}' not found")));
        }
        // The store kept a home's token and time of use.
        let record = self.db.get(id)?.unwrap_or(record);
        runtime_log(format!(
            "session {} {why}; starting it over in {}",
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
        let records = self.db.list_without_secrets()?;
        // On every pass, not once when a session parks: its last process lines
        // come in after that, and opening an old session's log fills the ring.
        let parked: Vec<String> = records
            .iter()
            .map(AsRef::<SessionRecord>::as_ref)
            .filter(|r| matches!(r.status, SessionStatus::Archived | SessionStatus::Recycled))
            .map(|r| r.id.clone())
            .collect();
        let release = move || crate::session_logs::session_log_store().release(&parked);
        let _ = tokio::task::spawn_blocking(release).await;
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

    /// Resume running/idle/creating sessions on listen. Only the `nix` backend
    /// is recoverable today (matching the TypeScript runtime).
    ///
    /// Several start at once: a start can take minutes (a dev environment to
    /// evaluate, a harness that never gets ready), and the others do not wait
    /// for it. The ones a restart cut off in a turn go first, as that turn
    /// stands still until its session is back.
    pub async fn recover(self: &std::sync::Arc<Self>) {
        let records = match self.db.list() {
            Ok(records) => records,
            Err(_) => return,
        };
        let (mut live, ended): (Vec<_>, Vec<_>) = records.into_iter().partition(|record| {
            matches!(
                record.status,
                SessionStatus::Creating | SessionStatus::Running | SessionStatus::Idle
            )
        });
        live.sort_by_key(|record| record.pending_turn.is_none());
        let mut starting = tokio::task::JoinSet::new();
        for record in live {
            if starting.len() >= RECOVER_AT_ONCE {
                let _ = starting.join_next().await;
            }
            let registry = self.clone();
            starting.spawn(async move { registry.recover_one(record).await });
        }
        while starting.join_next().await.is_some() {}
        // A root runtime runs session processes as the session user, and
        // sessions an older runtime created are root's. A start hands the
        // session its files; do the same for the ended ones, which can be
        // many and large, after everyone who waits for a session has it.
        let owned: Vec<_> = ended.into_iter().filter_map(|r| r.fs).collect();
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
            let listed = std::mem::replace(&mut record.status, SessionStatus::Idle);
            let mut running = record.clone();
            // Hold the runtime lock for the whole start so a webhook delivered
            // during recovery waits for the service instead of POSTing to a
            // port that is not listening yet.
            let lock = self.runtime_lock(&running.id);
            let _guard = lock.lock().await;
            // Exact under the lock (see `resume`): a session deleted since
            // `recover` listed it is not started at all, and one that started
            // over since (a login to a home with a new image) is not put back.
            if !matches!(
                self.db.get(&running.id),
                Ok(Some(now)) if now.created_at == record.created_at && now.status == listed
            ) {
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

    /// Refuse work delivered while the runtime is draining. A turn started now
    /// would be killed by the shutdown already in flight.
    pub(crate) fn refuse_when_draining(
        &self,
        session: &SessionRecord,
        what: &str,
    ) -> Result<(), RigError> {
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
    /// SIGTERM every session's services, give them up to
    /// `service_grace` to exit (a Flue service drains its accepted work at the
    /// turn boundary), then SIGKILL whatever is left. What still runs in a
    /// session's namespace when the runtime exits, its hold ends.
    pub async fn shutdown(&self, budget: ShutdownBudget) {
        self.begin_drain();
        self.wait_for_turns(budget.turn_grace).await;
        let grace = budget.service_grace;
        let sessions = self.db.list().unwrap_or_default();
        let mut pids: Vec<u32> = crate::session_services::tracked_pids();
        for session in sessions.iter().filter(|s| s.status.is_live()) {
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
        self.bridge.close();
    }
}

/// Resolve a session's lifecycle policy from the materialized agent manifest,
/// falling back to the runtime's configured defaults.
pub fn read_lifecycle(home: &Path, defaults: LifecycleDefaults) -> SessionLifecycle {
    let mut lc = SessionLifecycle {
        idle_timeout_ms: defaults.idle_timeout_ms,
        recycle_after_ms: defaults.recycle_after_ms,
        retention_ms: 0,
        keep_paths: Vec::new(),
        persistent_home: false,
    };
    let Some(value) = crate::session_services::read_runtime_json(home) else {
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
    if let Some(n) = lifecycle.get("retentionMs").and_then(Value::as_u64) {
        lc.retention_ms = n;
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

/// How many sessions a restart starts at the same time.
const RECOVER_AT_ONCE: usize = 4;

/// The latest `deleted_at` whose transcript has outlived `retention` at `now`.
pub(crate) fn transcript_cutoff(now: std::time::SystemTime, retention: Duration) -> String {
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
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::test_support::*;
    use rig_core::session_wire::{SessionWork, WorkdirSpec};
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

    /// A session recovery starts: on the `nix` backend, with a home on disk.
    fn recoverable(registry: &SessionRegistry, dir: &Path, name: &str) -> SessionRecord {
        let home = dir.join(name);
        std::fs::create_dir_all(&home).unwrap();
        let mut record = SessionRecord::new(
            name.into(),
            Some(name.into()),
            "a".into(),
            "nix".into(),
            now_rfc3339_millis(),
        );
        record.status = SessionStatus::Idle;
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
        record
    }

    /// Notes which sessions start, and never finishes the start of one whose
    /// name says it hangs.
    #[derive(Default)]
    struct Starts {
        begun: std::sync::Mutex<Vec<String>>,
        at_once: std::sync::atomic::AtomicUsize,
        most_at_once: std::sync::atomic::AtomicUsize,
    }

    struct StartsBackend(Arc<Starts>);

    #[async_trait::async_trait]
    impl Backend for StartsBackend {
        fn id(&self) -> &'static str {
            "nix"
        }

        fn capabilities(&self) -> crate::backends::Capabilities {
            crate::backends::Capabilities::nix()
        }

        async fn create(&self, _spec: &SessionSpec) -> Result<SessionRecord, RigError> {
            unreachable!("the tests seed their sessions")
        }

        async fn resume(&self, record: &mut SessionRecord) -> Result<(), RigError> {
            self.0.begun.lock().unwrap().push(record.id.clone());
            let now = self.0.at_once.fetch_add(1, Ordering::SeqCst) + 1;
            self.0.most_at_once.fetch_max(now, Ordering::SeqCst);
            if record.id.starts_with("hangs") {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            self.0.at_once.fetch_sub(1, Ordering::SeqCst);
            if record.id.starts_with("fails") {
                return Err(RigError::new("service 'flue' exited with code 1"));
            }
            Ok(())
        }
    }

    fn starts_registry() -> (tempfile::TempDir, Arc<SessionRegistry>, Arc<Starts>) {
        let (dir, mut registry) = registry();
        let starts = Arc::new(Starts::default());
        Arc::get_mut(&mut registry)
            .expect("sole owner")
            .backends
            .insert("nix", Box::new(StartsBackend(starts.clone())));
        (dir, registry, starts)
    }

    #[tokio::test]
    async fn a_restart_starts_every_live_session_once_and_a_few_at_a_time() {
        let (dir, registry, starts) = starts_registry();
        let mut live: Vec<String> = (0..10).map(|n| format!("s{n}")).collect();
        live.push("fails".into());
        for name in &live {
            recoverable(&registry, dir.path(), name);
        }
        for (name, status) in [
            ("stopped", SessionStatus::Stopped),
            ("archived", SessionStatus::Archived),
            ("suspended", SessionStatus::Suspended),
        ] {
            let mut record = recoverable(&registry, dir.path(), name);
            record.status = status;
            registry.db.upsert(&record).unwrap();
        }
        registry.recover().await;
        let mut begun = starts.begun.lock().unwrap().clone();
        begun.sort();
        live.sort();
        assert_eq!(begun, live);
        assert_eq!(starts.at_once.load(Ordering::SeqCst), 0, "all are done");
        assert_eq!(starts.most_at_once.load(Ordering::SeqCst), RECOVER_AT_ONCE);
    }

    #[tokio::test]
    async fn a_session_that_hangs_at_a_restart_holds_up_no_other() {
        let (dir, registry, starts) = starts_registry();
        for name in ["hangs", "s1", "s2", "s3", "s4", "s5", "s6"] {
            recoverable(&registry, dir.path(), name);
        }
        let recover = tokio::spawn({
            let registry = registry.clone();
            async move { registry.recover().await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while starts.begun.lock().unwrap().len() < 7 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("every other session starts");
        recover.abort();
    }

    #[tokio::test]
    async fn a_session_with_an_interrupted_turn_starts_first() {
        let (dir, registry, starts) = starts_registry();
        for n in 0..8 {
            recoverable(&registry, dir.path(), &format!("s{n}"));
        }
        let mut record = recoverable(&registry, dir.path(), "in-a-turn");
        record.status = SessionStatus::Running;
        record.pending_turn = Some(rig_core::session_wire::PendingTurn {
            key: "k".into(),
            work: SessionWork {
                prompt: Some("go on".into()),
                context: None,
                author: None,
            },
            receipt: None,
            started: true,
            cursor: None,
            spent_usd: None,
        });
        registry.db.upsert(&record).unwrap();
        registry.recover().await;
        assert_eq!(starts.begun.lock().unwrap()[0], "in-a-turn");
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
            author: None,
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
        assert_eq!(lc.retention_ms, 0, "a manifest without it has no limit");
        assert!(lc.keep_paths.is_empty());
    }

    #[test]
    fn read_lifecycle_reads_runtime_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("runtime.json"),
            r#"{"path":"/p","lifecycle":{"idleTimeoutMs":11,"recycleAfterMs":22,"retentionMs":33,"keepPaths":["a","b"],"persistentHome":true}}"#,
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
        assert_eq!(lc.retention_ms, 33);
        assert_eq!(lc.keep_paths, vec!["a".to_string(), "b".to_string()]);
        assert!(lc.persistent_home);
    }

    #[tokio::test]
    async fn a_delete_during_a_turn_keeps_its_text_only_with_the_transcript() {
        for retention in [Duration::from_secs(3600), Duration::ZERO] {
            let (_dir, mut registry, _fake) = fake_registry(retention, "fake", Fake::default());
            registry.own_bridge();
            let bridge = registry.bridge().clone();
            let id = live_session(&registry, "fake", SessionStatus::Running).id;
            bridge.begin_turn(&id, "t1");
            bridge.push_update(&id, message());
            assert!(registry.delete(&id).await.unwrap());
            bridge.end_turn(&id, "cancelled");
            let kept = registry.db.session_updates(&id).unwrap().len();
            assert_eq!(kept, usize::from(!retention.is_zero()), "{retention:?}");
        }
    }

    #[tokio::test]
    async fn a_shutdown_stores_the_text_of_a_running_turn() {
        let (_dir, mut registry) = registry();
        registry.own_bridge();
        registry.bridge().begin_turn("s1", "t1");
        registry.bridge().push_update("s1", message());
        registry
            .shutdown(ShutdownBudget {
                turn_grace: Duration::ZERO,
                service_grace: Duration::ZERO,
            })
            .await;
        assert_eq!(registry.db.session_updates("s1").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn every_reader_of_a_stored_transcript_sees_a_running_turns_text() {
        let (dir, mut registry) = registry();
        registry.own_bridge();
        let bridge = registry.bridge().clone();
        let mut session = running_session(&registry, "s1");
        let session_dir = dir.path().join("sessions/s1");
        std::fs::create_dir_all(session_dir.join("home")).unwrap();
        std::fs::create_dir_all(session_dir.join("workdir")).unwrap();
        session.fs = Some(
            serde_json::from_value(serde_json::json!({
                "homeDir": session_dir.join("home"),
                "workdirHostPath": session_dir.join("workdir"),
                "rootStorePath": "/nix/store/none",
            }))
            .unwrap(),
        );
        registry.db.upsert(&session).unwrap();
        bridge.begin_turn("s1", "t1");

        bridge.push_update("s1", message());
        assert!(registry.has_run_a_turn("s1"));
        assert!(registry.db.has_session_updates("s1").unwrap());

        bridge.push_update("s1", message());
        let transcript = registry.transcript("s1").unwrap().unwrap();
        assert_eq!(transcript.updates.len(), 2);

        bridge.push_update("s1", message());
        registry
            .export_overlay("s1", true, |_| false)
            .await
            .map(|_| ())
            .unwrap();
        assert_eq!(registry.db.session_updates("s1").unwrap().len(), 3);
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
    async fn an_attached_client_follows_a_session_through_archive_and_resume() {
        let (dir, mut registry) = registry();
        registry.own_bridge();
        let store = registry.db.clone();
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(&home).unwrap();
        running_session(&registry, "s1");
        archived_record(&store, home.to_str().unwrap(), vec![]);
        for status in [SessionStatus::Idle, SessionStatus::Stopped] {
            let mut record = store.get("s1").unwrap().unwrap();
            record.status = status;
            store.upsert(&record).unwrap();
            let bridge = registry.bridge();
            bridge.push_update("s1", message());
            let (mut client, before) = bridge.subscribe_with_snapshot("s1");

            assert!(registry.archive_session("s1", "now").await.unwrap());
            assert!(bridge.drain_updates("s1").is_empty());
            registry.resume("s1").await.unwrap();
            bridge.push_update("s1", message());

            assert_eq!(client.try_recv().unwrap()["content"]["text"], "ok");
            assert_eq!(bridge.transcript("s1").len(), before.len() + 1);
        }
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

    const LATER: &str = "2026-10-05T00:00:00.000Z";

    /// An archived session `s1` on [`EnvBackend`], with `files` files in its
    /// home and a workdir of its own.
    fn archived_with_files(files: usize) -> (tempfile::TempDir, Arc<SessionRegistry>, PathBuf) {
        let (dir, registry, _) = env_registry(SessionStatus::Archived);
        let session = dir.path().join("sessions/s1");
        std::fs::create_dir_all(session.join("home/src")).unwrap();
        for n in 0..files {
            std::fs::write(session.join(format!("home/src/{n}")), "x").unwrap();
        }
        std::fs::write(session.join("home/context.json"), "{}").unwrap();
        std::fs::create_dir_all(dir.path().join("workdirs/s1/repo")).unwrap();
        archived_record(&registry.db, session.join("home").to_str().unwrap(), vec![]);
        let mut record = registry.db.get("s1").unwrap().unwrap();
        record.workdir = Some(WorkdirSpec::Persistent { name: "s1".into() });
        registry.db.upsert(&record).unwrap();
        (dir, registry, session)
    }

    fn gc(registry: &SessionRegistry) {
        registry.gc_tick(Duration::ZERO, Duration::ZERO);
    }

    /// Recycle deletes no file: the home and the workdir are renamed, in one
    /// poll that no caller can cut short, and the GC pass deletes them. What a
    /// link in them points to stays.
    #[tokio::test]
    async fn recycle_sets_files_aside_and_the_gc_pass_deletes_them() {
        let (dir, registry, session) = archived_with_files(3);
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("f"), "mine").unwrap();
        std::os::unix::fs::symlink(&outside, session.join("home/link")).unwrap();

        let recycle = registry.recycle_session("s1", LATER);
        let done = futures_util::FutureExt::now_or_never(recycle);
        assert!(done.expect("no await but the lock").unwrap());
        assert_eq!(status(&registry.db), SessionStatus::Recycled);
        assert!(!session.join("home").exists());
        assert!(!dir.path().join("workdirs/s1").exists());
        let (_, aside) = crate::gc::list_dir(&session.join("trash")).remove(0);
        assert_eq!(
            std::fs::read_dir(aside.join("home/src")).unwrap().count(),
            3
        );
        assert!(aside.join("s1/repo").exists());

        gc(&registry);
        assert!(!session.join("trash").exists());
        assert!(session.join("state/context.json").exists());
        assert!(outside.join("f").exists());
    }

    /// The runtime dies, or the disk is full, between the rename and the
    /// record. The next start's first pass frees the space, although the
    /// session is still `archived`, and the next recycle finishes.
    #[tokio::test]
    async fn a_recycle_cut_short_before_its_record_is_finished_later() {
        let (dir, registry, session) = archived_with_files(3);
        let db = rusqlite::Connection::open(dir.path().join("rigdb.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON sessions
             BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END",
        )
        .unwrap();
        assert!(registry.recycle_session("s1", LATER).await.is_err());
        db.execute_batch("DROP TRIGGER full").unwrap();
        assert_eq!(status(&registry.db), SessionStatus::Archived);
        assert!(session.join("trash").exists());
        drop(registry);

        let defaults = LifecycleDefaults {
            idle_timeout_ms: 0,
            recycle_after_ms: 0,
        };
        let restarted = SessionRegistry::new(dir.path(), dir.path(), defaults).unwrap();
        gc(&restarted);
        assert!(!session.join("trash").exists());
        assert!(restarted.recycle_session("s1", LATER).await.unwrap());
        assert_eq!(status(&restarted.db), SessionStatus::Recycled);
        assert!(session.join("state/context.json").exists());
    }

    /// Nothing can be renamed (here the trash cannot be made): the files are
    /// deleted at once.
    #[tokio::test]
    async fn recycle_deletes_what_it_cannot_set_aside() {
        let (dir, registry, session) = archived_with_files(3);
        std::fs::write(session.join("trash"), "in the way").unwrap();
        assert!(registry.recycle_session("s1", LATER).await.unwrap());
        assert_eq!(status(&registry.db), SessionStatus::Recycled);
        assert!(!session.join("home").exists());
        assert!(!dir.path().join("workdirs/s1").exists());
    }

    /// A project the session does not own keeps its path, even in its home.
    #[tokio::test]
    async fn recycle_does_not_move_a_workdir_the_session_does_not_own() {
        let (_dir, registry, session) = archived_with_files(3);
        let project = session.join("home/project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("f"), "mine").unwrap();
        let path = project.to_string_lossy().into_owned();
        let mut record = registry.db.get("s1").unwrap().unwrap();
        record.workdir = Some(WorkdirSpec::Host { path: path.clone() });
        record.fs.as_mut().unwrap().workdir_host_path = path;
        registry.db.upsert(&record).unwrap();
        assert!(registry.recycle_session("s1", LATER).await.unwrap());
        gc(&registry);
        assert!(project.join("f").exists());
        assert!(!session.join("home/src").exists());
    }

    /// A session that starts over before the GC pass gets its new home at the
    /// old path: the pass deletes the old one only, and the start-over leaves
    /// that to it.
    #[tokio::test]
    async fn a_start_over_before_the_gc_pass_keeps_its_new_home() {
        let (_dir, registry, session) = archived_with_files(3);
        assert!(registry.recycle_session("s1", LATER).await.unwrap());
        registry.renew_recycled("s1").await.unwrap();
        assert!(session.join("trash").exists());
        std::fs::create_dir(session.join("home")).unwrap();
        std::fs::write(session.join("home/new"), "x").unwrap();
        gc(&registry);
        assert!(session.join("home/new").exists());
        assert!(!session.join("trash").exists());
        assert!(session.join("state/context.json").exists());
    }

    /// What else can happen to a session while it is recycled. The start-over
    /// writes the file a create would.
    async fn beside(op: &str, registry: &SessionRegistry, home: &Path) {
        match op {
            "resume" => drop(registry.resume("s1").await),
            "suspend" => drop(registry.suspend("s1").await),
            "stop" => drop(registry.stop("s1").await),
            "archive" => drop(registry.archive_session("s1", LATER).await),
            "recycle" => drop(registry.recycle_session("s1", LATER).await),
            "refresh env" => {
                let changed = env(&[("GITHUB_TOKEN", "ghs_new")]);
                drop(registry.refresh_env("s1", &changed).await)
            }
            "retire" => drop(registry.retire("s1").await),
            "delete" => drop(registry.delete("s1").await),
            "export" => drop(registry.export_overlay("s1", true, |_| false).await),
            "gc" => gc(registry),
            "home update" => drop(registry.update_home("s1").await),
            "start over" => {
                if registry.renew_recycled("s1").await.is_ok() {
                    std::fs::create_dir_all(home).unwrap();
                    std::fs::write(home.join("new"), "x").unwrap();
                }
            }
            _ => unreachable!("{op}"),
        }
    }

    /// Whoever looks at the home while the session is recycled sees all of it
    /// or none, and after the next pass it is whole, new or gone: never a home
    /// with some of its files.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn no_operation_beside_a_recycle_sees_half_a_home() {
        const FILES: usize = 200;
        for op in [
            "resume",
            "suspend",
            "stop",
            "archive",
            "recycle",
            "refresh env",
            "retire",
            "delete",
            "export",
            "gc",
            "home update",
            "start over",
        ] {
            let mut ends = std::collections::BTreeSet::new();
            for round in 0..12 {
                let (dir, registry, session) = archived_with_files(FILES);
                if round % 2 == 1 {
                    registry.set_transcript_retention(Duration::from_secs(3600));
                }
                let home = session.join("home");
                let count = |home: &Path| Some(std::fs::read_dir(home.join("src")).ok()?.count());
                let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let watcher = {
                    let (home, done) = (home.clone(), done.clone());
                    std::thread::spawn(move || {
                        while !done.load(Ordering::SeqCst) {
                            assert!(matches!(count(&home), None | Some(FILES)), "half a home");
                        }
                    })
                };
                let other = {
                    let (registry, home) = (registry.clone(), home.clone());
                    tokio::spawn(async move { beside(op, &registry, &home).await })
                };
                // Around the operation, not always at the same point of it.
                std::thread::sleep(Duration::from_micros(round * 40));
                registry.recycle_session("s1", LATER).await.unwrap();
                other.await.unwrap();
                done.store(true, Ordering::SeqCst);
                watcher.join().expect(op);
                gc(&registry);
                let end = registry.db.get("s1").unwrap().map(|r| r.status);
                ends.insert((
                    end.map(|status| status.as_str()),
                    count(&home),
                    home.join("new").exists(),
                ));
                assert!(end.is_none() || !session.join("trash").exists(), "{op}");
                if end == Some(SessionStatus::Recycled) {
                    assert!(session.join("state/context.json").exists(), "{op}");
                    assert!(!home.exists(), "{op}");
                }
                if end == Some(SessionStatus::Creating) {
                    assert!(home.join("new").exists(), "{op}");
                }
                drop(dir);
            }
            println!("{op}: {ends:?}");
        }
    }

    /// `lifecycle.persistentHome`: recycle and the start-over keep the home
    /// (a personal home's worktrees); the rest of recycle still runs.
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

    /// A home in use for months takes a new image by starting over in place.
    #[tokio::test]
    async fn an_updated_home_keeps_its_files_name_and_tokens() {
        let (dir, store) = store();
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(home.join("projects")).unwrap();
        std::fs::write(home.join("projects/f.txt"), "mine").unwrap();
        std::fs::create_dir_all(dir.path().join("sessions/s1/nix/upper")).unwrap();
        archived_record(&store, home.to_str().unwrap(), vec![]);
        let mut record = store.get("s1").unwrap().unwrap();
        record.name = Some("desk-0123456789ab".into());
        record.status = SessionStatus::Idle;
        record.token_jti = Some("j-owner".into());
        store.upsert(&record).unwrap();
        assert!(store.set_home_token("s1", "secret", "j-home").unwrap());
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            LifecycleDefaults {
                idle_timeout_ms: 1,
                recycle_after_ms: 1,
            },
        )
        .unwrap();
        let err = registry.update_home("s1").await.unwrap_err();
        assert!(err.message.contains("not a home"), "{}", err.message);
        record.lifecycle.as_mut().unwrap().persistent_home = true;
        store.upsert(&record).unwrap();

        let (updated, spec) = registry.update_home("s1").await.unwrap();
        assert_eq!(updated.status, SessionStatus::Creating);
        assert_eq!(spec.id, "s1");
        assert_eq!(updated.name.as_deref(), Some("desk-0123456789ab"));
        assert_eq!(updated.token_jti.as_deref(), Some("j-owner"));
        assert_eq!(updated.home_token.as_deref(), Some("secret"));
        assert_eq!(updated.home_token_jti.as_deref(), Some("j-home"));
        assert_eq!(
            std::fs::read_to_string(home.join("projects/f.txt")).unwrap(),
            "mine"
        );
        assert!(!dir.path().join("sessions/s1/nix").exists());
        // The second of two connections waits for the first one's update.
        assert!(registry.update_home("s1").await.is_err());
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
                retention_ms: 0,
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

    #[tokio::test]
    async fn a_pass_frees_the_log_rings_of_parked_sessions_only() {
        let (_dir, registry) = registry();
        let logs =
            crate::session_logs::SessionLogStore::clone(crate::session_logs::session_log_store());
        let acp = crate::session_logs::LogStream::Session;
        let mut kept = Vec::new();
        for status in [
            SessionStatus::Idle,
            SessionStatus::Failed,
            SessionStatus::Archived,
            SessionStatus::Recycled,
        ] {
            let id = format!("ring-{}", status.as_str());
            let record = SessionRecord {
                id: id.clone(),
                status,
                created_at: now_rfc3339_millis(),
                ..Default::default()
            };
            registry.store().upsert(&record).unwrap();
            let mut frame = crate::session_logs::LogAppend::process(
                crate::session_logs::ProcessChannel::Stdout,
                "x",
            );
            frame.stream = acp;
            logs.append(&id, frame);
            kept.push(id);
        }
        registry
            .run_lifecycle_pass(chrono::Utc::now())
            .await
            .unwrap();
        // ACP frames are only in the ring, so they show whether it is there.
        kept.retain(|id| !logs.backlog(id, Some(acp)).is_empty());
        assert_eq!(kept, ["ring-idle", "ring-failed"]);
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
            author: None,
        });
        old.recycled_at = Some("2026-10-05T00:00:00.000Z".into());
        old.lifecycle = Some(SessionLifecycle {
            idle_timeout_ms: 1,
            recycle_after_ms: 1,
            retention_ms: 33,
            keep_paths: vec![],
            persistent_home: false,
        });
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
        assert_eq!(
            record.lifecycle, old.lifecycle,
            "a start-over that fails still ages out"
        );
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
            crate::session_secrets::tenants_of_session(&settled),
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
                crate::session_secrets::tenants_of_session(&stored),
                ["operator"],
                "never the runtime's operator"
            );
        }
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
}
