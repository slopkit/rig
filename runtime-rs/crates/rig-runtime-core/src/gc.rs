//! Orphan session / workdir / store cleanup by timestamp.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rig_core::core::error::RigError;
use rig_core::registry::local_images::{all_referenced_store_paths, open_rig_db};

use crate::log::runtime_log;
use crate::session::{SessionRecord, SessionStatus};
use crate::session_lifecycle::transcript_cutoff;
use crate::sessions::SessionRegistry;

/// Where [`SessionRegistry::remove_session_dirs`] sets a session's files aside,
/// in its session dir. The GC pass deletes it.
pub(crate) const TRASH: &str = "trash";

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GcReport {
    pub sessions: usize,
    pub workdirs: usize,
    pub store_paths: usize,
    pub recycled: usize,
    /// Sessions deleted because their agent's `lifecycle.retentionMs` ended.
    /// Left out of the JSON when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub expired: usize,
    /// Per-session Nix overlays dropped from sessions recycled before recycle
    /// removed them. Left out of the JSON when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub recycled_nix: usize,
    /// Deleted sessions whose kept transcript outlived
    /// `RIG_TRANSCRIPT_RETENTION_MS`. Left out of the JSON when zero, so
    /// `POST /v1/gc` answers as before on a runtime that keeps none.
    #[serde(skip_serializing_if = "is_zero")]
    pub transcripts: usize,
    /// Release versions dropped from the personal homes' artifact cache
    /// ([`crate::homes::artifacts`]). Left out of the JSON when zero.
    #[serde(skip_serializing_if = "is_zero")]
    pub artifacts: usize,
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

impl SessionRegistry {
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
            .list_without_secrets()
            .unwrap_or_default()
            .iter()
            .map(AsRef::as_ref)
            .map(|r| (r.id.clone(), session_pin_secs(r)))
            .collect();
        self.gc_pass_with(grace, retention, move |roots| {
            closure_basenames(&data_dir, roots, &pins)
        })
    }

    /// The reaper's pass, every minute: [`Self::gc_pass`] when the last store
    /// part is [`STORE_GC_INTERVAL`] old, and otherwise everything but the
    /// store part, which copies every session's Nix database under the store
    /// lock. A store part skipped because the lock was busy stays due.
    pub fn gc_tick(
        &self,
        grace: std::time::Duration,
        retention: std::time::Duration,
    ) -> crate::gc::GcReport {
        let last = *self.store_gc_at.lock().expect("store gc time");
        if last.is_none_or(|at| at.elapsed() >= STORE_GC_INTERVAL) {
            self.gc_pass(grace, retention)
        } else {
            self.gc_pass_parts(grace, retention, None, |_| None)
        }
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
        self.gc_pass_parts(grace, retention, Some(STORE_LOCK_WAIT), closure_of)
    }

    /// One pass. `store_wait` is how long its store part waits for the store
    /// lock; `None` leaves that part out.
    fn gc_pass_parts<F>(
        &self,
        grace: std::time::Duration,
        retention: std::time::Duration,
        store_wait: Option<std::time::Duration>,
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
        let listed = match self.db.list_without_secrets() {
            Ok(listed) => listed,
            Err(err) => {
                runtime_log(format!(
                    "gc pass aborted: cannot read session records: {}",
                    err.message
                ));
                return GcReport::default();
            }
        };
        let records: Vec<&SessionRecord> = listed.iter().map(AsRef::as_ref).collect();
        let known: std::collections::HashSet<String> =
            records.iter().map(|r| r.id.clone()).collect();
        // Session roots contribute their basename; the store closure below adds
        // every dependency those roots need. Both of a session's roots: the
        // materialized home is no dependency of the root, and the image index
        // drops it when a newer image replaces the agent, while the session
        // still reads its declared secrets, services and runtime.json there.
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
            .filter_map(|r| r.fs.as_ref())
            .flat_map(|fs| [Some(&fs.root_store_path), fs.materialize_path.as_ref()])
            .flatten()
            .map(|path| store_basename(path))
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
        // In every state: a recycle can end between its rename and its record.
        // Nothing reads or restores what is here, so this takes no lock.
        for record in &records {
            let trash = sessions_dir.join(&record.id).join(TRASH);
            if trash.exists() {
                remove_contained(&trash, protected_workdir(record).as_deref());
            }
        }
        let session_entries: Vec<(String, std::time::SystemTime)> = list_dir(&sessions_dir)
            .into_iter()
            .filter(|(name, path)| path.is_dir() && !known.contains(name))
            .filter_map(|(name, path)| mtime(&path).map(|m| (name, m)))
            .collect();
        for name in stale_entries(&session_entries, now, grace) {
            // Not `remove_dir_all`: it stops at the overlay's `work/work`
            // (mode 0) on a runtime that is not root and leaves the rest.
            let dir = sessions_dir.join(&name);
            remove_contained(&dir, None);
            if !dir.exists() {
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
        let started = std::time::Instant::now();
        let store_guard = loop {
            let Some(wait) = store_wait else {
                break None;
            };
            if let Ok(guard) = crate::gc::store_lock().try_write() {
                break Some(guard);
            }
            if started.elapsed() >= wait {
                break None;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        match store_guard {
            None if store_wait.is_none() => {}
            None => runtime_log(
                "gc: store GC skipped: a pull or import held the store too long; the next pass tries again",
            ),
            Some(_store) => {
                *self.store_gc_at.lock().expect("store gc time") = Some(std::time::Instant::now());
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
                roots.extend(nix_roots(&records).intersection(&registered).cloned());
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
                        // Still under the store lock: no install runs.
                        let store = rig_core::registry::store_trust::StoreTarget::chroot(
                            &self.data_dir.join("store"),
                        );
                        if let Err(err) = store.forget_absent() {
                            runtime_log(format!(
                                "gc: cannot forget who installed the deleted paths: {}",
                                err.message
                            ));
                        }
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

        // Up to 0.5.81 the runtime kept T3 servers in a directory of their own.
        let _ = std::fs::remove_dir_all(self.data_dir.join("cache/t3"));
        report.artifacts += crate::homes::artifacts::ArtifactCache::of(&self.data_dir).gc(grace);

        report.expired = self.delete_expired(&records, now.into());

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

    /// Delete every session past its agent's own `lifecycle.retentionMs`, with
    /// its files, transcript and logs, whatever `RIG_TRANSCRIPT_RETENTION_MS`
    /// says: no tombstone. Files go first, so a pass cut short leaves the row
    /// and the next one finishes.
    fn delete_expired(
        &self,
        records: &[&SessionRecord],
        now: chrono::DateTime<chrono::Utc>,
    ) -> usize {
        let mut deleted = 0;
        for record in records {
            if !crate::lifecycle::is_expired(record, now) {
                continue;
            }
            // A busy lock means a resume, a delete or a turn's start holds the
            // session; the next pass looks again.
            let id = record.id.as_str();
            let lock = self.runtime_lock(id);
            let Ok(_guard) = lock.try_lock() else {
                continue;
            };
            let fresh = match self.db.get(id) {
                Ok(Some(fresh)) if crate::lifecycle::is_expired(&fresh, now) => fresh,
                _ => continue,
            };
            if crate::session_services::session_has_agent_process(id)
                || crate::harness_runner::turn_in_flight(id)
            {
                continue;
            }
            self.remove_session_dirs(&fresh);
            let session_dir = self.data_dir.join("sessions").join(id);
            remove_contained(&session_dir, protected_workdir(&fresh).as_deref());
            crate::session_logs::session_log_store().clear(id);
            crate::acp::acp_bridge().clear(id);
            match self.db.delete(id) {
                Ok(_) => {
                    deleted += 1;
                    runtime_log(format!("gc: deleted session {id}: its agent's limit ended"));
                }
                Err(err) => runtime_log(format!(
                    "gc: failed to delete expired session {id}: {}",
                    err.message
                )),
            }
        }
        deleted
    }

    /// The roots of every session as of now: those a create holds, then those
    /// the records name. In that order, because a create writes its record
    /// before it lets go of its roots.
    fn live_store_roots(&self) -> Result<HashSet<String>, RigError> {
        let mut roots = crate::gc::in_flight_roots();
        for record in self.db.list_without_secrets()? {
            if let Some(fs) = &record.as_ref().fs {
                roots.push(fs.root_store_path.clone());
                roots.extend(fs.materialize_path.clone());
            }
        }
        Ok(roots
            .iter()
            .map(|path| store_basename(path).to_string())
            .filter(|name| !name.is_empty())
            .collect())
    }

    /// Store basenames to keep: session roots plus every store path the local
    /// image index records, plus the closure of all of them. The session roots
    /// are read again here, under the store lock: a session created while the
    /// pass waited for it is not in `session_roots`. `None` when the records or
    /// the image index cannot be read or the closure cannot be computed — store
    /// GC then fails closed and deletes nothing.
    fn referenced_store_keep<F>(
        &self,
        session_roots: &HashSet<String>,
        closure_of: &F,
    ) -> Option<HashSet<String>>
    where
        F: Fn(&HashSet<String>) -> Option<HashSet<String>>,
    {
        let mut keep = session_roots.clone();
        match self.live_store_roots() {
            Ok(roots) => keep.extend(roots),
            Err(err) => {
                runtime_log(format!(
                    "gc: store GC skipped: cannot read the session records: {}",
                    err.message
                ));
                return None;
            }
        }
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

    pub(crate) fn preserve_state(&self, record: &SessionRecord) -> Result<(), RigError> {
        let Some(fs) = &record.fs else {
            return Ok(());
        };
        let home = Path::new(&fs.home_dir);
        let Some(session_dir) = home.parent() else {
            return Ok(());
        };
        // A recycle that did not get to its record kept the state already.
        if matches!(home.try_exists(), Ok(false)) {
            return Ok(());
        }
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
    ///
    /// A directory is renamed into the session's [`TRASH`], because it can
    /// hold 100k files and this runs on an async worker; where that is not
    /// possible it is deleted here.
    pub(crate) fn remove_session_dirs(&self, record: &SessionRecord) {
        let Some(fs) = &record.fs else {
            return;
        };
        let protected = protected_workdir(record);
        let home = Path::new(&fs.home_dir);
        let trash = home
            .with_file_name(TRASH)
            .join(uuid::Uuid::new_v4().to_string());
        let remove = |path: &Path| {
            if !set_aside(path, &trash, protected.as_deref()) {
                remove_contained(path, protected.as_deref());
            }
        };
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
                remove(&session_dir.join(name));
            }
            // The per-session Nix overlay (`nix/`) is left to the GC pass: it
            // is often 5-15 GiB of small files, and this runs on an async
            // worker that would stall /healthz for minutes. GC removes it
            // from a blocking thread.
        }
        if let Some(rig_core::session_wire::WorkdirSpec::Persistent { name }) = &record.workdir {
            if name == &record.id {
                remove(&self.data_dir.join("workdirs").join(name));
            }
        }
    }
}

/// The workdir recycle must leave alone: every workdir the session does not
/// own. A `clone` workdir and the default `persistent` one named after the
/// session are the session's; a `host` bind and a shared persistent name are
/// not. With no spec on the record, the host path is protected.
pub(crate) fn protected_workdir(record: &SessionRecord) -> Option<PathBuf> {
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

/// Rename the directory `path` into `trash`. `false`, with `path` as it was,
/// for anything else (a link too), for one that holds `protected`, and when
/// the rename fails: a mount point, another filesystem, a full disk.
fn set_aside(path: &Path, trash: &Path, protected: Option<&Path>) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        && !protected.is_some_and(|protected| {
            std::fs::canonicalize(path).map_or(true, |here| protected.starts_with(here))
        })
        && std::fs::create_dir_all(trash).is_ok()
        && std::fs::rename(path, trash.join(name)).is_ok()
}

/// Remove `path` and what is under it, but never through a symlink (the link
/// itself goes), never across a mount point onto another filesystem, and never
/// into `protected`. What it skips stays, and so do its parents.
pub(crate) fn remove_contained(path: &Path, protected: Option<&Path>) {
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
pub(crate) fn keeps_home(record: &SessionRecord) -> bool {
    record
        .lifecycle
        .as_ref()
        .is_some_and(|lifecycle| lifecycle.persistent_home)
}

/// Basename of a `/nix/store/<name>` or realized dest-store path, `""` when
/// the path has no final component.
fn store_basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
}

/// Basenames of the `nix` packages sessions mount: the runtime's own, which the
/// next create mounts, and those the sessions started with, which are older
/// after an upgrade. No session root depends on them. A recycled session starts
/// over with the runtime's own.
fn nix_roots(records: &[&SessionRecord]) -> HashSet<String> {
    records
        .iter()
        .filter(|record| record.status != SessionStatus::Recycled)
        .filter_map(|record| record.fs.as_ref()?.nix_bin.as_deref())
        .filter_map(|bin| Path::new(bin).parent()?.file_name()?.to_str())
        .map(str::to_string)
        .chain(crate::session_fs::runtime_nix().map(|(_, name)| name))
        .collect()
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
    .filter_map(|text| crate::lifecycle::parse_time(text).map(|time| time.timestamp()))
    .max()
    .unwrap_or(i64::MAX)
}

/// How often [`SessionRegistry::gc_tick`] does the store part of a pass.
/// Garbage waits that much longer on disk, on top of the grace.
const STORE_GC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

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
    // The copy is thrown away with the pass: waiting for the disk gains nothing.
    conn.execute_batch("PRAGMA synchronous=OFF")
        .map_err(|err| err.to_string())?;
    conn.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))
        .map_err(|err| err.to_string())?;
    // Only a plain table has a size its file bounds. Nothing before this reads
    // from either name.
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0));
    let tables = count(
        "SELECT count(*) FROM sqlite_schema \
         WHERE type = 'table' AND rootpage > 0 AND name IN ('ValidPaths', 'Refs')",
    )
    .map_err(|err| err.to_string())?;
    if tables != 2 {
        return Err("ValidPaths or Refs is not a table".to_string());
    }
    let too_long = count("SELECT count(*) FROM ValidPaths WHERE octet_length(path) > 4096")
        .map_err(|err| err.to_string())?;
    if too_long != 0 {
        return Err("a path is longer than 4096 bytes".to_string());
    }
    conn.prepare(STORE_PATHS).map_err(|err| err.to_string())?;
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
/// when the shared database is missing or unreadable, when the sessions
/// directory cannot be listed, or when a root sits in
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
    let mut ids = match session_dirs(&sessions_dir) {
        Ok(ids) => ids,
        Err(err) => {
            runtime_log(format!("gc: cannot list the sessions: {err}"));
            return None;
        }
    };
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

/// The names of the directories in `sessions`; none when it does not exist.
fn session_dirs(sessions: &Path) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(sessions) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            ids.extend(entry.file_name().to_str().map(str::to_string));
        }
    }
    Ok(ids)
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

const STORE_PATHS: &str = "SELECT id, path FROM ValidPaths";
const STORE_REFS: &str = "SELECT referrer, reference FROM Refs";

/// The store paths a set of Nix databases registers and what they reference:
/// the union over the databases, since a session's can give a path other
/// references than the shared one does. Each database is read once, whole:
/// with 200 sessions and 2000 paths, asking every database about every path
/// is 400,000 queries under the store lock.
#[derive(Default)]
struct StoreGraph {
    /// Basename to its place in `refs`.
    nodes: HashMap<String, usize>,
    /// What each node references; `None` for a name no database registers
    /// as `/nix/store/<name>`.
    refs: Vec<Option<HashSet<usize>>>,
}

impl StoreGraph {
    fn add(&mut self, db: &Path) -> rusqlite::Result<()> {
        let conn = rusqlite::Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // One transaction: both tables as of the same moment.
        let tx = conn.unchecked_transaction()?;
        // Row id to the path's node, and whether the row registers that node.
        let mut ids: HashMap<i64, (usize, bool)> = HashMap::new();
        let mut stmt = tx.prepare(STORE_PATHS)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let path = row.get_ref(1)?.as_str()?;
            let name = store_basename(path);
            if name.is_empty() {
                continue;
            }
            let node = match self.nodes.get(name) {
                Some(node) => *node,
                None => {
                    self.refs.push(None);
                    self.nodes.insert(name.to_string(), self.refs.len() - 1);
                    self.refs.len() - 1
                }
            };
            let registers = path.strip_prefix("/nix/store/") == Some(name);
            if registers {
                self.refs[node].get_or_insert_default();
            }
            ids.insert(row.get(0)?, (node, registers));
        }
        let mut stmt = tx.prepare(STORE_REFS)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (referrer, reference): (i64, i64) = (row.get(0)?, row.get(1)?);
            if let (Some((from, true)), Some((to, _))) = (ids.get(&referrer), ids.get(&reference)) {
                self.refs[*from].get_or_insert_default().insert(*to);
            }
        }
        Ok(())
    }

    /// The node of `name` when a database registers it.
    fn registered(&self, name: &str) -> Option<usize> {
        let node = *self.nodes.get(name)?;
        self.refs[node].is_some().then_some(node)
    }
}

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
    let mut graph = StoreGraph::default();
    for db in dbs {
        if let Err(err) = graph.add(db) {
            runtime_log(format!("gc: cannot read {}: {err}", db.display()));
            return None;
        }
    }
    let mut keep = HashSet::new();
    let mut queue = Vec::new();
    let mut missing = Vec::new();
    for root in roots {
        if let Some(node) = graph.registered(root) {
            keep.insert(node);
            queue.push(node);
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
    while let Some(node) = queue.pop() {
        for reference in graph.refs[node].iter().flatten() {
            if keep.insert(*reference) {
                queue.push(*reference);
            }
        }
    }
    Some(
        graph
            .nodes
            .into_iter()
            .filter(|(_, node)| keep.contains(node))
            .map(|(name, _)| name)
            .collect(),
    )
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

#[cfg(test)]
mod disk_tests {
    use super::*;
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

    /// The image index names only an agent's newest image: once a new one is
    /// published and pulled, a session of the old one is all that names its
    /// materialized home. Without it the session starts with no secrets.
    #[test]
    fn gc_pass_retains_the_materialized_home_of_a_replaced_image() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        for path in ["oldroot", "oldhome", "homedep", "newroot", "orphan"] {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        nix_db(
            &dir.path().join("store/nix/var/nix/db/db.sqlite"),
            &[
                ("oldroot", &[]),
                ("oldhome", &["homedep"]),
                ("homedep", &[]),
                ("newroot", &[]),
                ("orphan", &[]),
            ],
        );
        let mut fs = fs_for("", "/nix/store/oldroot");
        fs.materialize_path = Some(store_dir.join("oldhome").to_string_lossy().into_owned());
        store
            .upsert(&record("s1", SessionStatus::Archived, None, Some(fs)))
            .unwrap();
        pull_image_row(dir.path(), "a", "/nix/store/newroot");

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        for kept in ["oldroot", "oldhome", "homedep", "newroot"] {
            assert!(store_dir.join(kept).exists(), "{kept} is still needed");
        }
        assert!(!store_dir.join("orphan").exists());
        assert_eq!(report.store_paths, 1);
    }

    /// Sessions mount a `nix` no root depends on: the runtime's own, or an older
    /// one when they started before an upgrade. Deleted, `nix` is gone from the
    /// running sessions and the next create copies it again.
    #[test]
    fn gc_pass_retains_the_nix_sessions_mount() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let own = crate::session_fs::runtime_nix().map(|(_, name)| name);
        let own = own.as_deref().unwrap_or("no-nix-in-a-store-here");
        let store_dir = dir.path().join("store/nix/store");
        let paths = ["root", "oldnix", "oldnixdep", "recyclednix", own, "halfnix"];
        for path in paths {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        // `halfnix`: a copy that was cut off, which no database registers.
        nix_db(
            &dir.path().join("store/nix/var/nix/db/db.sqlite"),
            &[
                ("root", &[]),
                ("oldnix", &["oldnixdep"]),
                ("oldnixdep", &[]),
                ("recyclednix", &[]),
                (own, &[]),
            ],
        );
        for (id, status, nix) in [
            ("s1", SessionStatus::Archived, "oldnix"),
            ("s2", SessionStatus::Recycled, "recyclednix"),
            ("s3", SessionStatus::Idle, "halfnix"),
        ] {
            let mut fs = fs_for("", "/nix/store/root");
            fs.nix_bin = Some(format!("/nix/store/{nix}/bin"));
            store.upsert(&record(id, status, None, Some(fs))).unwrap();
        }

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        for kept in ["root", "oldnix", "oldnixdep"] {
            assert!(store_dir.join(kept).exists(), "{kept} is still needed");
        }
        assert!(!store_dir.join("recyclednix").exists());
        assert!(!store_dir.join("halfnix").exists());
        if crate::session_fs::runtime_nix().is_some() {
            assert!(store_dir.join(own).exists(), "the runtime's own nix");
            assert_eq!(report.store_paths, 2);
        }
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

    /// [`store_closure`] said the slow way: every database is asked about
    /// every path the walk meets.
    fn closure_by_queries(dbs: &[PathBuf], roots: &HashSet<String>) -> HashSet<String> {
        let conns: Vec<_> = dbs
            .iter()
            .map(|db| rusqlite::Connection::open(db).unwrap())
            .collect();
        let ask = |sql: &str, name: &str| -> Vec<String> {
            conns
                .iter()
                .flat_map(|conn| {
                    conn.prepare_cached(sql)
                        .unwrap()
                        .query_map([format!("/nix/store/{name}")], |row| {
                            row.get::<_, String>(0)
                        })
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap()
                })
                .map(|path| store_basename(&path).to_string())
                .collect()
        };
        let mut queue: Vec<String> = roots
            .iter()
            .filter(|root| !ask("SELECT path FROM ValidPaths WHERE path = ?1", root).is_empty())
            .cloned()
            .collect();
        let mut keep: HashSet<String> = queue.iter().cloned().collect();
        while let Some(name) = queue.pop() {
            let references = ask(
                "SELECT target.path FROM ValidPaths source \
                 JOIN Refs ON Refs.referrer = source.id \
                 JOIN ValidPaths target ON target.id = Refs.reference \
                 WHERE source.path = ?1",
                &name,
            );
            for reference in references {
                if keep.insert(reference.clone()) {
                    queue.push(reference);
                }
            }
        }
        keep
    }

    fn names(names: &[&str]) -> HashSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_closure_is_the_union_of_what_every_database_registers() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        std::fs::create_dir_all(&store).unwrap();
        let dbs = [
            dir.path().join("shared.sqlite"),
            dir.path().join("a.sqlite"),
            dir.path().join("b.sqlite"),
        ];
        nix_db(
            &dbs[0],
            &[
                ("root", &["root", "both"]),
                ("both", &["shareddep"]),
                ("shareddep", &["root"]),
                ("asdep", &["deep"]),
                ("bsdep", &[]),
                ("deep", &[]),
                ("elsewhere", &["orphan"]),
                ("orphan", &[]),
            ],
        );
        // Other row ids than the shared database, other references of `both`,
        // and a root only this session has.
        nix_db(
            &dbs[1],
            &[
                ("aroot", &["both"]),
                ("asdep", &[]),
                ("both", &["asdep"]),
                ("root", &[]),
            ],
        );
        nix_db(&dbs[2], &[("both", &["bsdep"]), ("bsdep", &[])]);
        let conn = rusqlite::Connection::open(&dbs[2]).unwrap();
        // A reference to a row that is gone, and a path outside the store
        // whose last part is the name of one in it.
        conn.execute_batch(
            "INSERT INTO Refs VALUES (1, 99), (99, 1);
             INSERT INTO ValidPaths (id, path) VALUES (50, '/other/both'), (51, '/nix/store/no');
             INSERT INTO Refs VALUES (50, 51);",
        )
        .unwrap();
        drop(conn);

        for (roots, expected) in [
            (
                &["root", "nowhere"][..],
                &["root", "both", "shareddep", "asdep", "bsdep", "deep"][..],
            ),
            (
                &["aroot"],
                &[
                    "aroot",
                    "both",
                    "shareddep",
                    "root",
                    "asdep",
                    "bsdep",
                    "deep",
                ],
            ),
            (&["bsdep"], &["bsdep"]),
            (&["nowhere"], &[]),
        ] {
            let roots = names(roots);
            assert_eq!(closure_by_queries(&dbs, &roots), names(expected));
            assert_eq!(store_closure(&dbs, &store, &roots), Some(names(expected)));
        }
    }

    /// What a pass over `data` may delete, by the rule of one query per path
    /// and database; `None` when it must keep everything. `unreadable` holds
    /// the last run of the sessions whose database cannot be read.
    fn deletable_by_queries(
        data: &Path,
        roots: &HashSet<String>,
        unreadable: &[i64],
        grace: i64,
        now: i64,
    ) -> Option<HashSet<String>> {
        let store = data.join("store/nix/store");
        let shared = data.join("store/nix/var/nix/db/db.sqlite");
        let conn = rusqlite::Connection::open(&shared).unwrap();
        let rows: HashMap<String, i64> = conn
            .prepare("SELECT path, registrationTime FROM ValidPaths")
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))
            .unwrap()
            .map(|row| row.map(|(path, at)| (store_basename(&path).to_string(), at)))
            .collect::<Result<_, _>>()
            .unwrap();
        let present: HashSet<String> = list_dir(&store).into_iter().map(|(name, _)| name).collect();
        // An unregistered path has the age of its directory: made just now.
        let stale = |name: &String| now - rows.get(name).copied().unwrap_or(now) >= grace;
        let mut roots = roots.clone();
        roots.extend(
            present
                .iter()
                .filter(|name| rows.contains_key(*name) && !stale(name))
                .cloned(),
        );
        if let Some(until) = unreadable.iter().max() {
            roots.extend(
                rows.iter()
                    .filter(|(_, at)| *at <= until)
                    .map(|(name, _)| name.clone()),
            );
        }
        let mut dbs = vec![shared];
        for (_, session) in list_dir(&data.join("sessions")) {
            let db = session.join("nix/state/db/db.sqlite");
            if db.is_file() && std::fs::read(&db).unwrap().starts_with(b"SQLite") {
                dbs.push(db);
            }
        }
        let keep = closure_by_queries(&dbs, &roots);
        if roots
            .iter()
            .any(|r| present.contains(r) && !keep.contains(r))
        {
            return None;
        }
        let mut doomed: HashSet<String> = present
            .into_iter()
            .filter(|name| stale(name) && !keep.contains(name))
            .collect();
        // Nothing a registered path that stays still references.
        loop {
            let outside: HashSet<String> = rows
                .keys()
                .filter(|name| !doomed.contains(*name))
                .cloned()
                .collect();
            let held = closure_by_queries(&dbs[..1], &outside);
            let before = doomed.len();
            doomed.retain(|name| !held.contains(name));
            if doomed.len() == before {
                return Some(doomed);
            }
        }
    }

    /// Whole passes over generated stores delete what the plain rule deletes:
    /// shared and session databases that disagree, references to rows that are
    /// gone, roots registered nowhere or only by a session, paths within the
    /// grace, and session databases that cannot be read.
    #[test]
    fn passes_over_generated_stores_delete_what_the_plain_rule_deletes() {
        let state = std::cell::Cell::new(0x9e37_79b9_u32);
        let below = |n: u32| {
            let mut seed = state.get();
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            state.set(seed);
            i64::from(seed % n)
        };
        let (mut deleted_some, mut kept_all, mut kept_by_reference) = (0, 0, 0);
        for case in 0..300 {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path();
            let store = SessionStore::open(data).unwrap();
            let reg = registry(data);
            let now = now_secs();
            let grace = if below(4) == 0 { 0 } else { 3600 };
            let store_dir = data.join("store/nix/store");
            std::fs::create_dir_all(&store_dir).unwrap();
            let fill = |db: &Path, rows: i64, refs: i64| {
                nix_db(db, &[]);
                let conn = rusqlite::Connection::open(db).unwrap();
                for _ in 0..rows {
                    // One in eight is recent; never near the edge of the grace.
                    let at = if below(8) == 0 {
                        now
                    } else {
                        now - 7200 - below(9) * 3600
                    };
                    conn.execute(
                        "INSERT OR IGNORE INTO ValidPaths VALUES (?1, ?2, ?3)",
                        rusqlite::params![below(30), format!("/nix/store/p{}", below(20)), at],
                    )
                    .unwrap();
                }
                for _ in 0..refs {
                    conn.execute("INSERT INTO Refs VALUES (?1, ?2)", [below(30), below(30)])
                        .unwrap();
                }
            };
            let shared = data.join("store/nix/var/nix/db/db.sqlite");
            fill(&shared, 24, 14);
            // Nix's foreign keys: both ends of a reference are registered. A
            // session may have written anything into its own.
            rusqlite::Connection::open(&shared)
                .unwrap()
                .execute_batch(
                    "DELETE FROM Refs WHERE referrer NOT IN (SELECT id FROM ValidPaths)
                        OR reference NOT IN (SELECT id FROM ValidPaths)",
                )
                .unwrap();
            let mut roots = HashSet::new();
            let mut unreadable = Vec::new();
            for n in 0..below(4) {
                let id = format!("s{n}");
                let db = data.join(format!("sessions/{id}/nix/state/db/db.sqlite"));
                let ran = now - 1800 - below(9) * 3600;
                std::fs::create_dir_all(db.parent().unwrap()).unwrap();
                match below(8) {
                    0 => {}
                    1 => {
                        std::fs::write(&db, b"not a database").unwrap();
                        unreadable.push(ran);
                    }
                    _ => fill(&db, 10, 16),
                }
                let names = [format!("p{}", below(20)), format!("p{}", below(20))];
                let mut fs = fs_for("", &format!("/nix/store/{}", names[0]));
                fs.materialize_path = Some(format!("/nix/store/{}", names[1]));
                let mut record = record(&id, SessionStatus::Stopped, None, Some(fs));
                record.created_at = chrono::DateTime::from_timestamp(ran, 0)
                    .unwrap()
                    .to_rfc3339();
                store.upsert(&record).unwrap();
                roots.extend(names);
            }
            for n in 0..below(3) {
                let name = format!("p{}", below(20));
                pull_image_row(data, &format!("a{n}"), &format!("/nix/store/{name}"));
                roots.insert(name);
            }
            // Nearly always what the shared database registers, so a pass
            // rarely stops at a root it knows nothing about.
            for n in 0..20 {
                let name = format!("p{n}");
                if registered(&shared, &name) || below(40) == 0 {
                    std::fs::create_dir_all(store_dir.join(name)).unwrap();
                }
            }
            let present = || -> HashSet<String> {
                list_dir(&store_dir)
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect()
            };
            let before = present();
            let expected = deletable_by_queries(data, &roots, &unreadable, grace, now);

            let report = reg.gc_pass(Duration::from_secs(grace as u64), Duration::ZERO);

            let after = present();
            let deleted: HashSet<String> = before.difference(&after).cloned().collect();
            assert_eq!(
                deleted,
                expected.clone().unwrap_or_default(),
                "case {case}: roots {roots:?}"
            );
            assert_eq!(report.store_paths, deleted.len(), "case {case}");
            deleted_some += usize::from(!deleted.is_empty());
            kept_all += usize::from(expected.is_none());
            kept_by_reference += usize::from(
                after
                    .iter()
                    .any(|name| !roots.contains(name) && registered(&shared, name)),
            );
        }
        assert!(
            deleted_some > 100 && kept_all > 5 && kept_by_reference > 100,
            "{deleted_some} {kept_all} {kept_by_reference}"
        );
    }

    /// Install `name` and its dependency as a pull does, registered long ago.
    fn install(data: &Path, name: &str) {
        let dep = format!("{name}-dep");
        let conn = rusqlite::Connection::open(data.join("store/nix/var/nix/db/db.sqlite")).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        for path in [name, &dep] {
            std::fs::create_dir_all(data.join("store/nix/store").join(path)).unwrap();
            conn.execute(
                "INSERT INTO ValidPaths (path) VALUES (?1)",
                [format!("/nix/store/{path}")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO Refs SELECT a.id, b.id FROM ValidPaths a, ValidPaths b
             WHERE a.path = ?1 AND b.path = ?2",
            [format!("/nix/store/{name}"), format!("/nix/store/{dep}")],
        )
        .unwrap();
    }

    fn installed(data: &Path, name: &str) -> bool {
        [name.to_string(), format!("{name}-dep")]
            .iter()
            .all(|path| {
                data.join("store/nix/store").join(path).exists()
                    && registered(&data.join("store/nix/var/nix/db/db.sqlite"), path)
            })
    }

    /// A pass lists the sessions, then waits for the store lock. A session
    /// created in between keeps its roots, whether its create still holds them
    /// or its record names them.
    #[test]
    fn a_session_created_while_a_pass_waits_keeps_its_roots() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        nix_db(&dir.path().join("store/nix/var/nix/db/db.sqlite"), &[]);
        let create = store_lock().blocking_read();
        for name in ["held-5e2a", "named-5e2a", "orphan-5e2a"] {
            install(dir.path(), name);
        }
        std::thread::scope(|scope| {
            let pass = scope.spawn(|| reg.gc_pass(Duration::ZERO, Duration::ZERO));
            // Long enough for the pass to have listed the sessions.
            std::thread::sleep(Duration::from_millis(500));
            hold_roots("held", &["/nix/store/held-5e2a"]);
            let fs = fs_for("", "/nix/store/named-5e2a");
            store
                .upsert(&record("named", SessionStatus::Idle, None, Some(fs)))
                .unwrap();
            drop(create);
            pass.join().unwrap();
        });
        release_roots("held");
        assert!(installed(dir.path(), "held-5e2a"));
        assert!(installed(dir.path(), "named-5e2a"));
        assert!(!installed(dir.path(), "orphan-5e2a"));
    }

    /// Creates, an attach's reads and deletes run while passes run one after
    /// the other: every live session has all its paths at every moment.
    #[test]
    fn sessions_created_while_passes_run_keep_every_path() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let store = SessionStore::open(data).unwrap();
        let reg = registry(data);
        nix_db(&data.join("store/nix/var/nix/db/db.sqlite"), &[]);
        let done = std::sync::atomic::AtomicBool::new(false);
        let passes = std::sync::atomic::AtomicUsize::new(0);
        let (mut live, mut lost) = (Vec::new(), Vec::new());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    reg.gc_pass(Duration::ZERO, Duration::ZERO);
                    passes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
            // Until five passes ran among the creates.
            for n in 0..5000 {
                if n >= 40 && passes.load(std::sync::atomic::Ordering::SeqCst) >= 5 {
                    break;
                }
                let (id, root) = (format!("live-{n}"), format!("root-{n}-9b41"));
                {
                    // As `Backend::create`: install and hold under the lock.
                    let _install = store_lock().blocking_read();
                    install(data, &root);
                    install(data, &format!("orphan-{n}-9b41"));
                    hold_roots(&id, &[&format!("/nix/store/{root}")]);
                }
                let held = HeldRoots(id.clone());
                std::thread::sleep(Duration::from_millis(n % 7));
                let fs = fs_for("", &format!("/nix/store/{root}"));
                store
                    .upsert(&record(&id, SessionStatus::Idle, None, Some(fs)))
                    .unwrap();
                drop(held);
                live.push((id, root));
                if live.len() > 20 {
                    let (gone, _) = live.remove(0);
                    store.delete(&gone).unwrap();
                }
                // Not an assertion: the passes would never be told to stop.
                let gone = |(_, root): &&(String, String)| !installed(data, root);
                lost.extend(live.iter().filter(gone).cloned());
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(lost.is_empty(), "{lost:?}");
        assert!(passes.into_inner() >= 5);
        reg.gc_pass(Duration::ZERO, Duration::ZERO);
        for (id, root) in &live {
            assert!(installed(data, root), "{id} lost a path");
        }
        // Everything else is gone: the passes did delete.
        let left = list_dir(&data.join("store/nix/store")).len();
        assert_eq!(left, live.len() * 2);
    }

    /// A pass that was killed leaves its scratch copies, which were never
    /// synced: the next one reads none of them.
    #[test]
    fn a_pass_does_not_read_what_a_killed_one_left() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let shared = dir.path().join("store/nix/var/nix/db/db.sqlite");
        nix_db(&shared, &[]);
        for name in ["root", "orphan"] {
            install(dir.path(), name);
        }
        let fork = fs_for("", "/nix/store/forkroot");
        store
            .upsert(&record("s", SessionStatus::Idle, None, Some(fork)))
            .unwrap();
        nix_db(
            &dir.path().join("sessions/s/nix/state/db/db.sqlite"),
            &[("forkroot", &["root"]), ("root", &[])],
        );
        let left = dir.path().join(".gc-scratch");
        std::fs::create_dir_all(&left).unwrap();
        for file in ["s.sqlite", "s.sqlite-wal", "s.sqlite-journal"] {
            std::fs::write(left.join(file), [0xff; 4096]).unwrap();
        }

        reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(installed(dir.path(), "root"), "the fork needs it");
        assert!(!installed(dir.path(), "orphan"));
        assert!(!left.exists());
    }

    /// Without the list of sessions their databases are missing from the
    /// closure, and with a damaged shared one nothing is known.
    #[test]
    fn a_pass_that_cannot_read_its_sources_deletes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("store/nix/var/nix/db/db.sqlite");
        nix_db(&shared, &[("root", &[])]);
        let closure = || closure_basenames(dir.path(), &names(&["root"]), &HashMap::new());
        assert_eq!(closure(), Some(names(&["root"])));
        std::fs::write(dir.path().join("sessions"), b"not a directory").unwrap();
        assert_eq!(closure(), None);
        std::fs::remove_file(dir.path().join("sessions")).unwrap();
        std::fs::write(&shared, b"not a database").unwrap();
        assert_eq!(closure(), None);
    }

    /// A session database that passes the probe of its copy and fails later
    /// stops the pass: what its paths reference is unknown.
    #[test]
    fn a_database_that_fails_while_it_is_read_keeps_everything() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let store_dir = dir.path().join("store/nix/store");
        for path in ["root", "orphan"] {
            std::fs::create_dir_all(store_dir.join(path)).unwrap();
        }
        let shared = dir.path().join("store/nix/var/nix/db/db.sqlite");
        nix_db(&shared, &[("root", &[]), ("orphan", &[])]);
        pull_image_row(dir.path(), "echo", "/nix/store/root");
        let session = dir.path().join("sessions/s/nix/state/db/db.sqlite");
        nix_db(&session, &[("root", &["orphan"]), ("orphan", &[])]);
        let page: u64 = rusqlite::Connection::open(&session)
            .unwrap()
            .query_row(
                "SELECT (rootpage - 1) * page_size FROM sqlite_schema, pragma_page_size \
                 WHERE name = 'Refs'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap() as u64;
        let file = std::fs::File::options().write(true).open(&session).unwrap();
        std::os::unix::fs::FileExt::write_all_at(&file, &[0xff; 64], page).unwrap();
        std::fs::create_dir_all(dir.path().join("scratch")).unwrap();
        let copy = session_db_copy(
            &dir.path().join("sessions"),
            "s",
            &dir.path().join("scratch"),
        );
        assert!(matches!(copy, Ok(Some(_))), "the probe does not see it");

        let report = reg.gc_pass(Duration::from_secs(3600), Duration::ZERO);

        assert!(store_dir.join("orphan").exists());
        assert_eq!(report.store_paths, 0);

        // Nor can a pass do without the shared database.
        assert_eq!(
            store_closure(&[dir.path().join("gone")], &store_dir, &names(&["root"])),
            None
        );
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
    fn a_session_database_that_is_not_made_of_tables_is_refused() {
        for schema in [
            "CREATE VIEW ValidPaths AS SELECT 1 AS id, '/nix/store/x' AS path;
             CREATE TABLE Refs (referrer, reference);",
            "CREATE TABLE ValidPaths (id INTEGER PRIMARY KEY, path TEXT);
             CREATE VIEW Refs AS SELECT 1 AS referrer, 1 AS reference;",
        ] {
            broken_session_gc(|db, _| {
                let conn = rusqlite::Connection::open(db).unwrap();
                conn.execute_batch(schema).unwrap();
            });
        }
    }

    #[test]
    fn a_session_database_with_an_overlong_path_is_refused() {
        broken_session_gc(|db, _| nix_db(db, &[(&"x".repeat(5000), &[])]));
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

    /// The kernel leaves the Nix overlay's `work/work` at mode 0, which a
    /// runtime that is not root cannot open: it must not stop the sweep, or a
    /// deleted session's home could stay for good.
    #[test]
    fn an_orphan_with_an_overlay_work_dir_goes_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let orphan = dir.path().join("sessions/orphan");
        let work = orphan.join("nix/work/work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(orphan.join("home")).unwrap();
        std::fs::write(orphan.join("home/context.json"), "{}").unwrap();
        std::fs::set_permissions(&work, std::fs::Permissions::from_mode(0o000)).unwrap();

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert!(!orphan.exists());
        assert_eq!(report.sessions, 1);
    }

    const DAY: Duration = Duration::from_secs(86_400);

    /// A session whose last turn was `age` ago, of an agent with a 30 day
    /// limit (`limited`) or none, holding `comment text` everywhere one does.
    fn aged(
        dir: &std::path::Path,
        store: &SessionStore,
        id: &str,
        status: SessionStatus,
        age: Duration,
        limited: bool,
    ) {
        let at = (chrono::Utc::now() - age).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let session = dir.join("sessions").join(id);
        let workdir = dir.join("workdirs").join(id);
        for path in [session.join("state"), session.join("home"), workdir.clone()] {
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("context.json"), "comment text").unwrap();
        }
        let mut fs = fs_for(&workdir.to_string_lossy(), "");
        fs.home_dir = session.join("home").to_string_lossy().into_owned();
        let mut record = record(id, status, Some(&at), Some(fs));
        record.workdir = Some(rig_core::session_wire::WorkdirSpec::Persistent { name: id.into() });
        record.created_at = at.clone();
        record.last_active_at = Some(at.clone());
        record.lifecycle = Some(rig_core::session_wire::SessionLifecycle {
            idle_timeout_ms: 60_000,
            recycle_after_ms: 60_000,
            retention_ms: if limited { 2_592_000_000 } else { 0 },
            keep_paths: vec![],
            persistent_home: false,
        });
        store.upsert(&record).unwrap();
        store.append_session_update(id, &at, &update()).unwrap();
        let log = (at, "process".to_string(), "{}".to_string());
        store.import_session_rows(id, &[], &[log]).unwrap();
    }

    fn log_rows(store: &SessionStore, id: &str) -> usize {
        store.tail_session_log_frames(id, usize::MAX).unwrap().len()
    }

    /// Nothing of the session is left on disk.
    fn assert_gone(dir: &std::path::Path, store: &SessionStore, id: &str) {
        assert!(!dir.join("sessions").join(id).exists(), "{id}: files");
        assert!(!dir.join("workdirs").join(id).exists(), "{id}: workdir");
        assert!(store.transcript(id).unwrap().is_none(), "{id}: row");
        assert!(!store.is_tombstone(id).unwrap(), "{id}: tombstone");
        assert!(store.session_updates(id).unwrap().is_empty(), "{id}");
        assert_eq!(log_rows(store, id), 0, "{id}: logs");
    }

    #[test]
    fn an_agents_own_limit_deletes_its_ended_sessions_without_a_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        reg.set_transcript_retention(30 * DAY);
        // `running` is what a crash leaves when the restart cannot recover it.
        let ends = [
            ("limit-recycled", SessionStatus::Recycled),
            ("limit-archived", SessionStatus::Archived),
            ("limit-stopped", SessionStatus::Stopped),
            ("limit-failed", SessionStatus::Failed),
            ("limit-running", SessionStatus::Running),
        ];
        for (id, status) in ends {
            aged(dir.path(), &store, id, status, 30 * DAY, true);
        }

        // Neither the orphan grace nor the global limit does this.
        let report = reg.gc_pass(DAY, Duration::ZERO);

        assert_eq!(report.expired, ends.len());
        assert_eq!((report.recycled, report.transcripts), (0, 0));
        for (id, _) in ends {
            assert_gone(dir.path(), &store, id);
        }
    }

    #[test]
    fn a_session_under_its_limit_and_one_of_another_agent_stay() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        reg.set_transcript_retention(30 * DAY);
        let under = 30 * DAY - Duration::from_secs(60);
        let recycled = SessionStatus::Recycled;
        aged(dir.path(), &store, "stay-under", recycled, under, true);
        aged(dir.path(), &store, "stay-other", recycled, 30 * DAY, false);
        aged(dir.path(), &store, "stay-old", recycled, 400 * DAY, false);

        let report = reg.gc_pass(DAY, Duration::ZERO);

        assert_eq!(report.expired, 0);
        for id in ["stay-under", "stay-other", "stay-old"] {
            let state = dir.path().join("sessions").join(id).join("state");
            assert!(state.join("context.json").exists(), "{id}: state");
            assert!(store.get(id).unwrap().is_some(), "{id}: row");
            assert_eq!(store.session_updates(id).unwrap().len(), 1, "{id}");
            assert_eq!(log_rows(&store, id), 1, "{id}: logs");
        }
    }

    /// Deleting by hand keeps the transcript for the runtime's window, but not
    /// past the agent's own limit.
    #[tokio::test]
    async fn a_tombstone_ends_with_the_agents_own_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        reg.set_transcript_retention(30 * DAY);
        let recycled = SessionStatus::Recycled;
        aged(dir.path(), &store, "tomb-past", recycled, 30 * DAY, true);
        aged(dir.path(), &store, "tomb-under", recycled, 29 * DAY, true);
        aged(dir.path(), &store, "tomb-other", recycled, 30 * DAY, false);
        for id in ["tomb-past", "tomb-under", "tomb-other"] {
            assert!(reg.delete(id).await.unwrap());
            assert!(store.is_tombstone(id).unwrap());
        }

        let report = reg.gc_pass(Duration::ZERO, Duration::ZERO);

        assert_eq!(report.transcripts, 1);
        assert_gone(dir.path(), &store, "tomb-past");
        for id in ["tomb-under", "tomb-other"] {
            assert!(store.is_tombstone(id).unwrap(), "{id}");
            assert_eq!(store.session_updates(id).unwrap().len(), 1, "{id}");
        }
    }

    #[tokio::test]
    async fn a_session_with_a_turn_in_flight_outlives_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());
        let running = SessionStatus::Running;
        aged(dir.path(), &store, "limit-busy", running, 31 * DAY, true);

        let report = crate::harness_runner::enqueue_session_work("limit-busy", || async {
            reg.gc_pass(DAY, Duration::ZERO)
        })
        .await;
        assert_eq!(report.expired, 0);
        assert!(store.get("limit-busy").unwrap().is_some());

        assert_eq!(reg.gc_pass(DAY, Duration::ZERO).expired, 1);
        assert_gone(dir.path(), &store, "limit-busy");
    }

    /// An empty shared store and one path in it that nothing names.
    fn orphan_store_path(dir: &std::path::Path) -> PathBuf {
        let db = dir.join("store/nix/var/nix/db/db.sqlite");
        if !db.exists() {
            nix_db(&db, &[]);
        }
        let orphan = dir.join("store/nix/store/orphan");
        std::fs::create_dir_all(&orphan).unwrap();
        orphan
    }

    #[test]
    fn a_tick_soon_after_a_store_pass_leaves_only_the_store_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let reg = registry(dir.path());

        let orphan = orphan_store_path(dir.path());
        assert_eq!(reg.gc_tick(Duration::ZERO, Duration::ZERO).store_paths, 1);
        assert!(
            !orphan.exists(),
            "the first tick after start does the store"
        );

        orphan_store_path(dir.path());
        aged(
            dir.path(),
            &store,
            "tick-limit",
            SessionStatus::Recycled,
            30 * DAY,
            true,
        );
        let recycled = record("tick-recycled", SessionStatus::Recycled, None, None);
        store.upsert(&recycled).unwrap();
        let overlay = dir.path().join("sessions/tick-recycled/nix");
        std::fs::create_dir_all(overlay.join("upper")).unwrap();

        let report = reg.gc_tick(Duration::ZERO, Duration::ZERO);

        assert_eq!(report.store_paths, 0);
        assert!(orphan.exists(), "a light pass deletes no store path");
        assert_eq!((report.expired, report.recycled_nix), (1, 1));
        assert_gone(dir.path(), &store, "tick-limit");
        assert!(!overlay.exists(), "a recycled overlay goes on every tick");

        // `POST /v1/gc` does the store whenever it is called.
        assert_eq!(reg.gc_pass(Duration::ZERO, Duration::ZERO).store_paths, 1);
        assert!(!orphan.exists());

        orphan_store_path(dir.path());
        *reg.store_gc_at.lock().unwrap() = std::time::Instant::now().checked_sub(STORE_GC_INTERVAL);
        assert_eq!(reg.gc_tick(Duration::ZERO, Duration::ZERO).store_paths, 1);
    }

    #[test]
    fn a_store_pass_the_lock_kept_out_runs_on_the_next_tick() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let orphan = orphan_store_path(dir.path());

        let install = store_lock().blocking_read();
        let report = reg.gc_pass_parts(Duration::ZERO, Duration::ZERO, Some(Duration::ZERO), |r| {
            Some(r.clone())
        });
        drop(install);
        assert_eq!(report.store_paths, 0);
        assert!(orphan.exists(), "an install held the store");

        assert_eq!(reg.gc_tick(Duration::ZERO, Duration::ZERO).store_paths, 1);
        assert!(!orphan.exists());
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
