//! Session overlays on the runtime: cut one from a session, and fork a new
//! session from one.
//!
//! An export queues behind the session's running turn (the same FIFO turns
//! use), so it never copies a half-written conversation; the hold lasts only
//! as long as a reflink snapshot of the home, the workdir and the `/nix`
//! upper. The parts are built from that snapshot after the hold is released.
//! The plain parts stream ([`rig_core::oci::overlay`]) leaves the runtime
//! only over its authenticated API; the CLI encrypts it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rig_core::core::error::RigError;
use rig_core::oci::overlay::{
    store_part, OverlayRecord, OverlayStorePath, PartsWriter, PART_HOME, PART_LOGS, PART_SECRETS,
    PART_TRANSCRIPT, PART_WORKDIR,
};

use crate::session::{SessionRecord, SessionStatus};
use crate::session_fs::SessionFs;
use crate::sessions::SessionRegistry;
use crate::store::SessionStore;

/// zstd level for overlay parts: fast, since a session is exported once.
const PART_ZSTD_LEVEL: i32 = 3;

/// A parts stream on disk, removed with its directory when dropped.
pub struct OverlayExport {
    pub path: PathBuf,
    pub record: OverlayRecord,
    dir: PathBuf,
}

impl Drop for OverlayExport {
    fn drop(&mut self) {
        remove_tree(&self.dir);
    }
}

impl SessionRegistry {
    /// Cut an overlay from a session. Without `now`, wait for the running
    /// turn (and any queued before this call) to settle first; with it,
    /// snapshot at once and carry an interrupted turn as `pendingTurn`.
    ///
    /// `credential` says whether a value is a token of this runtime: the
    /// overlay's env leaves those out, with every runtime secret
    /// ([`exported_env`]).
    pub async fn export_overlay(
        &self,
        id_or_name: &str,
        now: bool,
        credential: impl Fn(&str) -> bool + Send + 'static,
    ) -> Result<OverlayExport, RigError> {
        let record = self
            .resolve(id_or_name)?
            .ok_or_else(|| RigError::new(format!("session {id_or_name} not found")))?;
        if record.status == SessionStatus::Creating {
            return Err(RigError::new(format!(
                "{} is still starting; export it once it is idle",
                label(&record)
            )));
        }
        let fs_info = record.fs.clone().ok_or_else(|| {
            RigError::new(format!("{} has no filesystem to export", label(&record)))
        })?;
        let dir = self
            .data_dir()
            .join("sessions")
            .join(&record.id)
            .join(format!("export-{}", uuid::Uuid::new_v4()));
        let snapshot = {
            let fs_info = fs_info.clone();
            let dir = dir.clone();
            move || snapshot(&fs_info, &dir)
        };
        let snapped = quiesced(&record.id, now, || async {
            tokio::task::spawn_blocking(snapshot).await
        })
        .await;
        let guard = Cleanup(dir.clone());
        snapped.map_err(|e| RigError::new(format!("the snapshot task failed: {e}")))??;
        // Re-read: the turn the export waited for changed the record.
        let record = self.store().get(&record.id)?.unwrap_or(record);
        let store = self.store().clone();
        self.bridge.flush(&record.id);
        let built = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || {
                build_parts(&store, &record, &fs_info, &dir, &credential)
            })
            .await
            .map_err(|e| RigError::new(format!("the export task failed: {e}")))??
        };
        std::mem::forget(guard);
        Ok(OverlayExport {
            path: built.0,
            record: built.1,
            dir,
        })
    }
}

/// Run `work` between turns: queued behind the running turn and any turn
/// already waiting, and ahead of every turn that arrives meanwhile. `now`
/// runs it at once instead.
async fn quiesced<T, F, Fut>(session_id: &str, now: bool, work: F) -> T
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    if now {
        work().await
    } else {
        crate::harness_runner::enqueue_session_work(session_id, work).await
    }
}

/// What a fork may override from the overlay.
#[derive(Debug, Clone, Default)]
pub struct ForkOptions {
    pub name: Option<String>,
    /// Merged over the overlay's create-time `env`.
    pub env: BTreeMap<String, String>,
    pub backend: Option<String>,
}

impl SessionRegistry {
    /// Where an import spools its body before `fork_overlay` reads it: on the
    /// data volume, so the store paths it carries never cross filesystems.
    pub fn import_spool(&self) -> Result<PathBuf, RigError> {
        let dir = self.data_dir().join("tmp");
        fs::create_dir_all(&dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        Ok(dir.join(format!("import-{}.tar", uuid::Uuid::new_v4())))
    }

    /// Start a new session from a plain parts stream on disk: its store paths
    /// installed, its workdir unpacked as a `persistent` workdir, its
    /// transcript and logs imported, and its home laid over the base image's
    /// home before anything starts. The create runs in the background, like
    /// `POST /v1/sessions`; the returned record is `creating`.
    pub async fn fork_overlay(
        self: &Arc<Self>,
        parts: PathBuf,
        options: ForkOptions,
    ) -> Result<SessionRecord, RigError> {
        let id = uuid::Uuid::new_v4().to_string();
        let staging = self.data_dir().join("tmp").join(format!("fork-{id}"));
        let unpacked = {
            let staging = staging.clone();
            let data_dir = self.data_dir().to_path_buf();
            let id = id.clone();
            tokio::task::spawn_blocking(move || unpack_fork(&parts, &data_dir, &staging, &id))
                .await
                .map_err(|e| RigError::new(format!("the import task failed: {e}")))?
        };
        let unpacked = match unpacked {
            Ok(unpacked) => unpacked,
            Err(err) => {
                remove_tree(&staging);
                let _ = fs::remove_dir_all(self.data_dir().join("workdirs").join(&id));
                let _ = fs::remove_dir_all(self.data_dir().join("sessions").join(&id));
                return Err(err);
            }
        };
        let record = &unpacked.record;
        let (store, into) = (self.store().clone(), id.clone());
        let (updates, logs) = (unpacked.updates, unpacked.logs);
        tokio::task::spawn_blocking(move || store.import_session_rows(&into, &updates, &logs))
            .await
            .map_err(|e| RigError::new(format!("the import task failed: {e}")))??;
        let taken: std::collections::HashSet<String> =
            self.list()?.into_iter().filter_map(|r| r.name).collect();
        let name = match options.name {
            Some(name) => Some(name),
            None => record
                .name
                .as_deref()
                .map(|name| fork_name_base(name, &record.agent))
                .and_then(|base| self.free_name(&base, taken).ok()),
        };
        let mut env = unpacked.env;
        env.extend(options.env);
        let agent = match &record.image_digest {
            // The fork applies to that exact base, wherever the tag moved.
            Some(digest) if !record.agent.contains('#') => format!("{}#{digest}", record.agent),
            _ => record.agent.clone(),
        };
        let guest = record.guest_workdir.clone();
        let mut spec = crate::session::SessionSpec {
            id: id.clone(),
            name,
            agent,
            backend: options.backend.unwrap_or_else(|| record.backend.clone()),
            work: None,
            workdir: Some(rig_core::session_wire::WorkdirSpec::Persistent { name: id.clone() }),
            guest_workdir: (guest != crate::bwrap::GUEST_WORKDIR && !guest.is_empty())
                .then_some(guest),
            env,
            workspace: None,
            pull: None,
            home_seed: Some(crate::session::HomeSeed {
                dir: staging.join("home").to_string_lossy().into_owned(),
                deleted: record.deleted.clone(),
            }),
            bag: None,
            creator_token: None,
            trigger_key: None,
        };
        let created = match self.begin_create(&mut spec) {
            Ok(created) => created,
            Err(err) => {
                remove_tree(&staging);
                return Err(err);
            }
        };
        let pending: Option<rig_core::session_wire::PendingTurn> = record
            .pending_turn
            .clone()
            .and_then(|turn| serde_json::from_value(turn).ok());
        let registry = self.clone();
        tokio::spawn(async move {
            let settled = registry.run_create(spec).await;
            remove_tree(&staging);
            // An interrupted turn resumes where it stopped, once the services
            // are up, through the same replay a restart uses.
            if let (Some(turn), crate::session::SessionStatus::Idle) = (pending, &settled.status) {
                if let Ok(Some(mut current)) = registry.store().get(&settled.id) {
                    current.pending_turn = Some(turn);
                    if registry.store().upsert(&current).is_ok() {
                        let _ = registry.resume_pending_turn(&current).await;
                    }
                }
            }
        });
        Ok(created)
    }
}

/// The name a fork counts siblings from: a session named after its image
/// (`support`, `support-alpha`) forks into the image's series (`support-bravo`),
/// never `support-alpha-alpha`; any other name gets its own series.
fn fork_name_base(name: &str, agent: &str) -> String {
    match crate::session_names::image_name_base(agent) {
        Ok(base) if crate::session_names::is_nato_sibling(&base, name) => base,
        _ => name.to_string(),
    }
}

struct Unpacked {
    record: OverlayRecord,
    env: BTreeMap<String, String>,
    updates: Vec<(String, String)>,
    logs: Vec<(String, String, String)>,
}

/// Read every part: the home into `<staging>/home`, the workdir into the new
/// session's persistent workdir, store paths into the new session's own
/// store overlay.
fn unpack_fork(
    parts: &Path,
    data_dir: &Path,
    staging: &Path,
    id: &str,
) -> Result<Unpacked, RigError> {
    let home = staging.join("home");
    let workdir = data_dir.join("workdirs").join(id);
    for dir in [&home, &workdir] {
        fs::create_dir_all(dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
    }
    // The paths a session built are its own: they go to the fork's overlay
    // (its upper and database), never into the shared store every session
    // reads, and a path the shared store has is reused only with the same
    // content ([`rig_core::registry::store_trust`]).
    let (lower, upper, state) = crate::session_fs::seed_session_store(data_dir, id)
        .map_err(|e| RigError::new(format!("cannot create the fork's store: {e}")))?;
    let mut installer = rig_core::oci::import::StoreInstaller::into_overlay(
        &staging.join("store"),
        &lower,
        &upper,
        &state,
    )?;
    let mut env = BTreeMap::new();
    let mut updates = Vec::new();
    let mut logs = Vec::new();
    let file = fs::File::open(parts)
        .map_err(|e| RigError::new(format!("cannot read the overlay: {e}")))?;
    let record =
        rig_core::oci::overlay::read_parts(io::BufReader::new(file), |record, name, reader| {
            match name {
                PART_SECRETS => {
                    let mut bytes = Vec::new();
                    reader
                        .take(16 * 1024 * 1024)
                        .read_to_end(&mut bytes)
                        .map_err(|e| RigError::new(format!("unreadable secrets: {e}")))?;
                    let parsed: serde_json::Value = serde_json::from_slice(&bytes)
                        .map_err(|e| RigError::new(format!("secrets.json is invalid: {e}")))?;
                    if let Some(map) = parsed.get("env").and_then(|e| e.as_object()) {
                        for (key, value) in map {
                            if let Some(value) = value.as_str() {
                                env.insert(key.clone(), value.to_string());
                            }
                        }
                    }
                }
                PART_HOME => unpack_tar_zst(reader, &home)?,
                PART_WORKDIR => unpack_tar_zst(reader, &workdir)?,
                PART_TRANSCRIPT => each_line(reader, |line| {
                    let at = line["at"].as_str().unwrap_or_default().to_string();
                    updates.push((at, line["update"].to_string()));
                })?,
                PART_LOGS => each_line(reader, |line| {
                    let at = line["at"].as_str().unwrap_or_default().to_string();
                    let stream = line["stream"].as_str().unwrap_or("process").to_string();
                    logs.push((at, stream, line["frame"].to_string()));
                })?,
                store if store.starts_with("store/") => {
                    let info = record
                        .store_paths
                        .iter()
                        .find(|p| store_part(&p.store_path).ok().as_deref() == Some(store))
                        .ok_or_else(|| RigError::new(format!("{store} is not in overlay.json")))?;
                    installer.add(info.into(), reader)?;
                }
                // `overlay.json` is the record; nothing else is expected.
                other => {
                    return Err(RigError::new(format!("unexpected overlay part {other}")));
                }
            }
            Ok(())
        })?;
    installer.finish()?;
    // An overlay from elsewhere (or from before the export stripped them)
    // may carry this runtime's secrets: the fork never stores them.
    let env = crate::harness_runner::withhold_runtime_secrets(&record.session_id, env)
        .into_iter()
        .collect();
    Ok(Unpacked {
        record,
        env,
        updates,
        logs,
    })
}

fn unpack_tar_zst(reader: &mut dyn Read, into: &Path) -> Result<(), RigError> {
    let decoder = zstd::stream::read::Decoder::new(reader)
        .map_err(|e| RigError::new(format!("unreadable overlay part: {e}")))?;
    let mut archive = tar::Archive::new(decoder);
    archive.set_preserve_permissions(true);
    archive.set_overwrite(true);
    // `unpack` refuses entries that climb out of `into`, through `..` or a
    // symlink the archive planted.
    archive
        .unpack(into)
        .map_err(|e| RigError::new(format!("cannot unpack into {}: {e}", into.display())))
}

fn each_line(
    reader: &mut dyn Read,
    mut visit: impl FnMut(serde_json::Value),
) -> Result<(), RigError> {
    let decoder = zstd::stream::read::Decoder::new(reader)
        .map_err(|e| RigError::new(format!("unreadable overlay part: {e}")))?;
    for line in io::BufRead::lines(io::BufReader::new(decoder)) {
        let line = line.map_err(|e| RigError::new(format!("unreadable overlay part: {e}")))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str(&line) {
            visit(value);
        }
    }
    Ok(())
}

fn label(record: &SessionRecord) -> String {
    record.name.clone().unwrap_or_else(|| record.id.clone())
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

/// Copied store paths are read-only; they are made writable on the way out,
/// by descriptor and never through a link.
fn remove_tree(dir: &Path) {
    let _ = crate::beneath::remove_tree(dir);
}

/// Reflink copies of what a session may change, taken while turns are held.
fn snapshot(fs_info: &SessionFs, dir: &Path) -> Result<(), RigError> {
    if fs_info.is_home_mapped() {
        return Err(RigError::new(
            "this session works in its owner's home; export the home session instead",
        ));
    }
    fs::create_dir_all(dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
    copy(Path::new(&fs_info.home_dir), &dir.join("home"))?;
    // Everything below reads the session's own files while its processes may
    // run, so every copy goes by descriptor from the session's directories.
    let user = crate::session_ns::session_identity(fs_info)?;
    snapshot_workdir(
        Path::new(&fs_info.workdir_host_path),
        user,
        &dir.join("workdir"),
    )?;
    if let Some(upper) = fs_info.nix_upper.as_deref().map(Path::new) {
        let into = dir.join("upper");
        fs::create_dir_all(&into)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", into.display())))?;
        // Whiteouts are character devices, and `cp -a` cannot make those
        // unprivileged: copy only the store paths the session added.
        // `upper` sits in the session's own `nix/` dir, which the session can
        // rearrange: open it beneath the session dir, through no link.
        let upper_root = open_in_session(fs_info, upper)?;
        let into_root = crate::beneath::Root::open(&into)
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", into.display())))?;
        for entry in fs::read_dir(upper).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            // Whiteouts (character devices) and other special files are
            // skipped by the copy itself.
            crate::beneath::copy_tree(&upper_root, Path::new(name), &into_root, Path::new(name))
                .map_err(|e| RigError::new(format!("cannot snapshot {name}: {e}")))?;
        }
        if let Some(state) = &fs_info.nix_state {
            let db = Path::new(state).join("db");
            if db.is_dir() {
                let state_root = open_in_session(fs_info, Path::new(state))?;
                let into_root = crate::beneath::Root::open(dir)
                    .map_err(|e| RigError::new(format!("cannot open {}: {e}", dir.display())))?;
                crate::beneath::copy_tree(
                    &state_root,
                    Path::new("db"),
                    &into_root,
                    Path::new("db"),
                )
                .map_err(|e| RigError::new(format!("cannot snapshot {}: {e}", db.display())))?;
            }
        }
    }
    Ok(())
}

/// The workdir as it travels. A git checkout carries `.git` and every file
/// git does not ignore (tracked, and untracked but not ignored), so build
/// output and dependency trees stay behind: the importer rebuilds them. Any
/// other directory travels whole.
fn snapshot_workdir(
    workdir: &Path,
    user: Option<crate::session_ns::Identity>,
    into: &Path,
) -> Result<(), RigError> {
    if !workdir.is_dir() {
        return fs::create_dir_all(into)
            .map_err(|e| RigError::new(format!("cannot create the workdir copy: {e}")));
    }
    let Some(files) = git_visible_files(workdir, user) else {
        return copy(workdir, into);
    };
    fs::create_dir_all(into)
        .map_err(|e| RigError::new(format!("cannot create the workdir copy: {e}")))?;
    let open = |path: &Path| {
        crate::beneath::Root::open(path)
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))
    };
    let (from_root, into_root) = (open(workdir)?, open(into)?);
    let snap = |rel: &Path| {
        // `copy_file_range` underneath: a reflink where the filesystem has
        // them. Modes come along; links stay links; nothing is followed.
        match crate::beneath::copy_tree(&from_root, rel, &into_root, rel) {
            Ok(()) => Ok(()),
            // Listed but gone: deleted in the worktree, which git records.
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(()),
            Err(e) => Err(RigError::new(format!(
                "cannot snapshot {}: {e}",
                workdir.join(rel).display()
            ))),
        }
    };
    snap(Path::new(".git"))?;
    for rel in files {
        snap(&rel)?;
    }
    Ok(())
}

/// The files `git ls-files --cached --others --exclude-standard` lists, or
/// `None` when `dir` is not the top of a git checkout.
fn git_visible_files(
    dir: &Path,
    user: Option<crate::session_ns::Identity>,
) -> Option<Vec<PathBuf>> {
    if !dir.join(".git").exists() {
        return None;
    }
    // Sandboxed as the session's user: the repository config is the session's.
    let output = crate::session_git::git_output(
        dir,
        user,
        &[
            "-c",
            "core.quotePath=false",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )
    .ok()
    .filter(|o| o.status.success())?;
    let mut files: Vec<PathBuf> = output
        .stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(std::ffi::OsStr::from_bytes(p)))
        // Never a path that climbs out, whatever git printed.
        .filter(|p| {
            p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        })
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

/// A directory of the session's, opened beneath its session dir (the home's
/// parent, which is the runtime's) with no link on the way.
fn open_in_session(fs_info: &SessionFs, path: &Path) -> Result<crate::beneath::Root, RigError> {
    let fail = |e: io::Error| RigError::new(format!("cannot open {}: {e}", path.display()));
    let session_dir = Path::new(&fs_info.home_dir)
        .parent()
        .ok_or_else(|| fail(io::ErrorKind::InvalidInput.into()))?;
    let rel = path
        .strip_prefix(session_dir)
        .map_err(|_| fail(io::ErrorKind::InvalidInput.into()))?;
    let session = crate::beneath::Root::open(session_dir).map_err(fail)?;
    let fd = session
        .open_at(rel, libc::O_PATH | libc::O_DIRECTORY, false)
        .map_err(fail)?;
    crate::beneath::Root::from_fd(fd).map_err(fail)
}

/// Copy the directory or file `from` to `to` (inside a directory of the
/// runtime's) by descriptor: `from`'s parent is the session dir or the data
/// dir, which the session cannot change, and nothing below it is followed.
fn copy(from: &Path, to: &Path) -> Result<(), RigError> {
    let fail = |e: io::Error| RigError::new(format!("cannot snapshot {}: {e}", from.display()));
    let (Some(from_dir), Some(from_name), Some(to_dir), Some(to_name)) =
        (from.parent(), from.file_name(), to.parent(), to.file_name())
    else {
        return Err(fail(io::ErrorKind::InvalidInput.into()));
    };
    fs::create_dir_all(to_dir).map_err(fail)?;
    let src = crate::beneath::Root::open(from_dir).map_err(fail)?;
    let dst = crate::beneath::Root::open(to_dir).map_err(fail)?;
    crate::beneath::copy_tree(&src, Path::new(from_name), &dst, Path::new(to_name)).map_err(fail)
}

/// Build every part from the snapshot and write the parts stream.
fn build_parts(
    store: &SessionStore,
    record: &SessionRecord,
    fs_info: &SessionFs,
    dir: &Path,
    credential: &dyn Fn(&str) -> bool,
) -> Result<(PathBuf, OverlayRecord), RigError> {
    let parts = dir.join("parts");
    fs::create_dir_all(&parts)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", parts.display())))?;
    let home = dir.join("home");
    let base = BaseHome::of(fs_info, &home);
    let diff = diff_home(&home, &base)?;
    write_tar_zst(&parts.join(PART_HOME), |tar| {
        for rel in &diff.changed {
            tar.append_path_with_name(home.join(rel), rel)?;
        }
        Ok(())
    })?;
    write_zst(&parts.join(PART_TRANSCRIPT), |out| {
        store
            .each_session_update_row(&record.id, |at, json| {
                writeln!(
                    out,
                    "{{\"at\":{},\"update\":{json}}}",
                    serde_json::Value::String(at.into())
                )
                .map_err(io_error)
            })
            .map_err(|e| io::Error::other(e.message))
    })?;
    write_zst(&parts.join(PART_LOGS), |out| {
        store
            .each_session_log_row(&record.id, |at, stream, json| {
                writeln!(
                    out,
                    "{{\"at\":{},\"stream\":{},\"frame\":{json}}}",
                    serde_json::Value::String(at.into()),
                    serde_json::Value::String(stream.into())
                )
                .map_err(io_error)
            })
            .map_err(|e| io::Error::other(e.message))
    })?;
    let workdir = dir.join("workdir");
    write_tar_zst(&parts.join(PART_WORKDIR), |tar| {
        tar.append_dir_all(".", &workdir)
    })?;

    let store_paths = upper_store_paths(&dir.join("upper"), &dir.join("db").join("db.sqlite"))?;
    let mut store_files = Vec::new();
    for info in &store_paths {
        let name = store_part(&info.store_path)?;
        let base = name.trim_start_matches("store/").to_string();
        let file = parts.join(&base);
        let out = fs::File::create(&file)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", file.display())))?;
        let mut out = BufWriter::new(out);
        let source = dir
            .join("upper")
            .join(info.store_path.trim_start_matches("/nix/store/"));
        rig_core::oci::layer::encode_store_path(&source, &info.store_path, &mut out)
            .and_then(|_| out.flush())
            .map_err(|e| RigError::new(format!("cannot encode {}: {e}", info.store_path)))?;
        store_files.push((name, file));
    }

    let overlay = OverlayRecord {
        version: 1,
        session_id: record.id.clone(),
        name: record.name.clone(),
        agent: record.agent.clone(),
        image_digest: record.image_digest.clone(),
        system: rig_nix::system::host_nix_system()
            .map(|s| s.as_str().to_string())
            .unwrap_or_default(),
        backend: record.backend.clone(),
        guest_workdir: fs_info.guest_workdir().to_string(),
        workdir: record
            .workdir
            .as_ref()
            .and_then(|w| serde_json::to_value(w).ok()),
        pending_turn: record
            .pending_turn
            .as_ref()
            .and_then(|t| serde_json::to_value(t).ok()),
        lifecycle: record
            .lifecycle
            .as_ref()
            .and_then(|l| serde_json::to_value(l).ok()),
        deleted: diff.deleted,
        store_paths,
        rig_version: crate::version::runtime_version().to_string(),
        exported_at: rig_core::core::time::now_rfc3339_secs(),
    };
    let env = exported_env(&record.id, &record.env, credential);
    let secrets = serde_json::to_vec(&serde_json::json!({ "env": env }))
        .map_err(|e| RigError::new(format!("cannot encode secrets: {e}")))?;

    let path = dir.join("overlay.tar");
    let file = fs::File::create(&path)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))?;
    let mut writer = PartsWriter::new(BufWriter::new(file));
    writer.record(&overlay)?;
    writer.bytes(PART_SECRETS, &secrets)?;
    for part in [PART_HOME, PART_TRANSCRIPT, PART_LOGS, PART_WORKDIR] {
        writer.file(part, &parts.join(part))?;
    }
    for (name, file) in &store_files {
        writer.file(name, file)?;
    }
    writer
        .finish()?
        .flush()
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))?;
    Ok((path, overlay))
}

/// The create-time env an overlay carries: without a runtime secret
/// ([`crate::harness_runner::withhold_runtime_secrets`], as at every start)
/// and without a token of this runtime (`credential`), such as the control
/// token a session was created with. An overlay is a file that outlives the
/// session and leaves the runtime; a fork gets fresh tokens from its creator.
pub fn exported_env(
    id: &str,
    env: &BTreeMap<String, String>,
    credential: &dyn Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    crate::harness_runner::withhold_runtime_secrets(
        id,
        env.iter().map(|(k, v)| (k.clone(), v.clone())),
    )
    .into_iter()
    .filter(|(key, value)| {
        let token = credential(value.trim());
        if token {
            crate::log::runtime_log(format!(
                "session {id}: export leaves env {key} out (a token of this runtime)"
            ));
        }
        !token
    })
    .collect()
}

fn io_error(e: io::Error) -> RigError {
    RigError::new(format!("cannot write the overlay: {e}"))
}

fn write_zst(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<(), RigError> {
    let run = || -> io::Result<()> {
        let file = BufWriter::new(fs::File::create(path)?);
        let mut encoder = zstd::stream::Encoder::new(file, PART_ZSTD_LEVEL)?;
        write(&mut encoder)?;
        encoder.finish()?.flush()
    };
    run().map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

fn write_tar_zst(
    path: &Path,
    add: impl FnOnce(&mut tar::Builder<&mut dyn Write>) -> io::Result<()>,
) -> Result<(), RigError> {
    write_zst(path, |out| {
        let mut tar = tar::Builder::new(out);
        tar.follow_symlinks(false);
        add(&mut tar)?;
        tar.finish()
    })
}

/// Where each `$HOME` path came from when the session was created: the
/// materialized home, or a `copies.json` source for its destinations.
struct BaseHome {
    materialize: Option<PathBuf>,
    copies: Vec<(String, PathBuf)>,
}

impl BaseHome {
    fn of(fs_info: &SessionFs, home: &Path) -> Self {
        let materialize = fs_info.materialize_path.as_ref().map(PathBuf::from);
        let mut copies = Vec::new();
        if let Some(text) = materialize
            .as_ref()
            .and_then(|m| fs::read_to_string(m.join("copies.json")).ok())
            .or_else(|| crate::beneath::read_home_text(home, "copies.json").ok())
        {
            if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&text) {
                for (dest, src) in map {
                    if let Some(src) = src.as_str() {
                        copies.push((
                            dest.trim_end_matches('/').to_string(),
                            PathBuf::from(crate::session_fs::resolve_copied_store_path(
                                &fs_info.root_store_path,
                                src,
                            )),
                        ));
                    }
                }
            }
        }
        // Longest destination first: a nested copy wins over its parent.
        copies.sort_by_key(|c| std::cmp::Reverse(c.0.len()));
        Self {
            materialize,
            copies,
        }
    }

    fn source(&self, rel: &str) -> Option<PathBuf> {
        for (dest, src) in &self.copies {
            if rel == dest {
                return Some(src.clone());
            }
            if let Some(rest) = rel
                .strip_prefix(dest.as_str())
                .and_then(|r| r.strip_prefix('/'))
            {
                return Some(src.join(rest));
            }
        }
        self.materialize.as_ref().map(|m| m.join(rel))
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct HomeDiff {
    /// Paths to carry (relative, parents before children).
    changed: Vec<String>,
    /// Base paths the session removed.
    deleted: Vec<String>,
}

/// `$HOME/workdir` is the runtime's link to the workdir, rebuilt on import.
fn layout_managed(rel: &str) -> bool {
    rel == "workdir"
}

fn diff_home(home: &Path, base: &BaseHome) -> Result<HomeDiff, RigError> {
    let mut diff = HomeDiff::default();
    walk(home, "", &mut |rel, meta| {
        if layout_managed(rel) {
            return Ok(false);
        }
        let kind = meta.file_type();
        if !(kind.is_dir() || kind.is_file() || kind.is_symlink()) {
            return Ok(false);
        }
        let ours = home.join(rel);
        let theirs = base.source(rel);
        let same = match theirs.as_deref().map(fs::symlink_metadata) {
            Some(Ok(base_meta)) => {
                same_entry(&ours, &meta, theirs.as_deref().unwrap(), &base_meta)?
            }
            _ => false,
        };
        if !same {
            diff.changed.push(rel.to_string());
        }
        Ok(kind.is_dir())
    })?;
    // A base path the home no longer has was deleted by the session.
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    if let Some(m) = &base.materialize {
        roots.push((String::new(), m.clone()));
    }
    roots.extend(base.copies.iter().cloned());
    let mut deleted = BTreeSet::new();
    for (prefix, root) in roots {
        if !root.exists() {
            continue;
        }
        if !prefix.is_empty() && fs::symlink_metadata(home.join(&prefix)).is_err() {
            deleted.insert(prefix);
            continue;
        }
        walk(&root, "", &mut |rel, _| {
            let rel = if prefix.is_empty() {
                rel.to_string()
            } else {
                format!("{prefix}/{rel}")
            };
            if layout_managed(&rel) {
                return Ok(false);
            }
            if fs::symlink_metadata(home.join(&rel)).is_err() {
                deleted.insert(rel);
                return Ok(false);
            }
            Ok(true)
        })?;
    }
    diff.deleted = deleted.into_iter().collect();
    Ok(diff)
}

/// Walk `root` depth first in name order; `visit` returns whether to descend.
fn walk(
    root: &Path,
    rel: &str,
    visit: &mut dyn FnMut(&str, fs::Metadata) -> Result<bool, RigError>,
) -> Result<(), RigError> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    for name in names {
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let meta = fs::symlink_metadata(root.join(&child))
            .map_err(|e| RigError::new(format!("cannot read {child}: {e}")))?;
        let is_dir = meta.is_dir();
        if visit(&child, meta)? && is_dir {
            walk(root, &child, visit)?;
        }
    }
    Ok(())
}

fn same_entry(
    ours: &Path,
    ours_meta: &fs::Metadata,
    theirs: &Path,
    theirs_meta: &fs::Metadata,
) -> Result<bool, RigError> {
    let (a, b) = (ours_meta.file_type(), theirs_meta.file_type());
    if a.is_symlink() || b.is_symlink() {
        return Ok(a.is_symlink()
            && b.is_symlink()
            && fs::read_link(ours).ok() == fs::read_link(theirs).ok());
    }
    if a.is_dir() || b.is_dir() {
        return Ok(a.is_dir() && b.is_dir());
    }
    if ours_meta.len() != theirs_meta.len() || executable(ours_meta) != executable(theirs_meta) {
        return Ok(false);
    }
    same_bytes(ours, theirs)
        .map_err(|e| RigError::new(format!("cannot compare {}: {e}", ours.display())))
}

fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (fs::File::open(a)?, fs::File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = read_full(&mut a, &mut x)?;
        let m = read_full(&mut b, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(file: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// The store paths in a session's `/nix` upper, with their path info from
/// the session's own store database.
fn upper_store_paths(upper: &Path, db: &Path) -> Result<Vec<OverlayStorePath>, RigError> {
    let mut names: Vec<String> = fs::read_dir(upper)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    if !db.is_file() {
        return Err(RigError::new(
            "the session added store paths but has no store database to describe them",
        ));
    }
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", db.display())))?;
    let mut infos = Vec::new();
    for name in names {
        let store_path = format!("/nix/store/{name}");
        let row: Option<(i64, String, i64)> = conn
            .query_row(
                "SELECT id, hash, narSize FROM ValidPaths WHERE path = ?1",
                [&store_path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        // A path the store never registered is an unfinished build: skip it.
        let Some((id, hash, size)) = row else {
            crate::log::runtime_log(format!(
                "overlay export: {store_path} is not a valid store path; leaving it out"
            ));
            continue;
        };
        let mut stmt = conn
            .prepare(
                "SELECT v.path FROM Refs r JOIN ValidPaths v ON v.id = r.reference WHERE r.referrer = ?1",
            )
            .map_err(|e| RigError::new(format!("cannot read references: {e}")))?;
        let references: Vec<String> = stmt
            .query_map([id], |r| r.get(0))
            .map_err(|e| RigError::new(format!("cannot read references: {e}")))?
            .filter_map(|r| r.ok())
            .collect();
        infos.push(OverlayStorePath {
            nar_hash: rig_nix::hash::normalize_sri(&hash)
                .map_err(|e| RigError::new(format!("{store_path}: {}", e.message)))?,
            store_path,
            nar_size: size as u64,
            references,
        });
    }
    Ok(infos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn an_export_leaves_out_runtime_tokens_and_secrets() {
        use crate::token_bags::{MintRequest, TokenBags};
        use crate::tokens::{TokenSpec, TokenStore};
        let dir = tempfile::tempdir().unwrap();
        let runner = dir.path().join("runner");
        let identity =
            std::sync::Arc::new(rig_core::runner::RunnerIdentity::load_or_create(&runner).unwrap());
        let tokens =
            TokenStore::with_durable_file("admin-secret", 60_000, &runner.join("tokens.json"))
                .unwrap()
                .with_jwt(TokenBags::load(identity, &runner).unwrap());
        let admin = tokens.validate("admin-secret").unwrap();
        let bags = tokens.jwt().unwrap();
        let mint = |ttl_ms: i64| {
            bags.mint(
                &admin,
                MintRequest {
                    label: Some("t".into()),
                    scopes: Some(vec!["acp".into()]),
                    ttl_ms: Some(ttl_ms),
                    ..MintRequest::default()
                },
            )
            .unwrap()
        };
        let live = mint(60_000);
        let expiring = mint(1_000);
        let revoked = mint(60_000);
        bags.revoke(&admin, &revoked.jti).unwrap();
        let opaque = tokens.mint(TokenSpec {
            session_id: None,
            scopes: vec!["acp".into()],
            ttl_ms: 60_000,
            one_time: false,
        });
        tokens.revoke(&opaque.token);
        std::thread::sleep(std::time::Duration::from_millis(2_100));
        assert!(tokens.validate(&expiring.token).is_none());
        assert!(tokens.validate(&revoked.token).is_none());
        assert!(tokens.validate(&opaque.token).is_none());
        let env: BTreeMap<String, String> = [
            ("RIG_RUNTIME_TOKEN", "anything"),
            ("RIG_TOKEN_DEVELOPER", "eyJ.old"),
            ("KIT_SESSION_CONTROL_TOKEN", live.token.as_str()),
            ("OLD_CONTROL_TOKEN", expiring.token.as_str()),
            ("REVOKED_CONTROL_TOKEN", revoked.token.as_str()),
            ("REVOKED_OPAQUE", opaque.token.as_str()),
            ("PASTED_ADMIN", " admin-secret "),
            ("GIT_AUTHOR_NAME", "kit"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let credential = |value: &str| tokens.looks_issued_here(value);
        let kept = exported_env("s1", &env, &credential);
        assert_eq!(
            kept.into_iter().collect::<Vec<_>>(),
            vec![("GIT_AUTHOR_NAME".to_string(), "kit".to_string())]
        );
    }

    #[test]
    fn a_fork_continues_its_image_series() {
        let agent = "support#sha256:".to_string() + &"a".repeat(64);
        assert_eq!(fork_name_base("support-alpha", &agent), "support");
        assert_eq!(fork_name_base("support", &agent), "support");
        assert_eq!(fork_name_base("review-mr-42", &agent), "review-mr-42");
        assert_eq!(
            fork_name_base("dw-alpha", "oci://localhost:5055/agents/dw:latest"),
            "dw"
        );
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rig-ovl-{name}-{}", std::process::id()));
        remove_tree(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn an_export_waits_for_the_running_turn_unless_told_not_to() {
        use std::sync::{Arc, Mutex};
        for (now, expected) in [(false, ["turn", "export"]), (true, ["export", "turn"])] {
            let id = format!("quiesce-{now}");
            let order = Arc::new(Mutex::new(Vec::new()));
            let (started_tx, started_rx) = tokio::sync::oneshot::channel();
            let turn = {
                let order = order.clone();
                let id = id.clone();
                tokio::spawn(async move {
                    crate::harness_runner::enqueue_session_work(&id, || async {
                        let _ = started_tx.send(());
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        order.lock().unwrap().push("turn");
                    })
                    .await
                })
            };
            started_rx.await.unwrap();
            quiesced(&id, now, || async { order.lock().unwrap().push("export") }).await;
            turn.await.unwrap();
            assert_eq!(*order.lock().unwrap(), expected, "now={now}");
        }
    }

    #[test]
    fn a_git_workdir_travels_without_what_git_ignores() {
        if !crate::session_git::sandboxed_git_available() {
            return;
        }
        let dir = tmp("git");
        let work = dir.join("work");
        fs::create_dir_all(work.join("target/debug")).unwrap();
        fs::create_dir_all(work.join("src")).unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&work)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        fs::write(work.join(".gitignore"), "target/\n").unwrap();
        fs::write(work.join("src/main.rs"), "fn main() {}").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        fs::write(work.join("src/new.rs"), "// untracked").unwrap();
        fs::write(work.join("target/debug/huge"), vec![0u8; 4096]).unwrap();
        std::os::unix::fs::symlink("src/main.rs", work.join("link")).unwrap();

        let into = dir.join("snap");
        snapshot_workdir(&work, None, &into).unwrap();
        assert!(into.join(".git/HEAD").is_file());
        assert!(into.join("src/main.rs").is_file());
        assert!(into.join("src/new.rs").is_file(), "untracked files travel");
        assert!(fs::symlink_metadata(into.join("link"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!into.join("target").exists(), "ignored files stay behind");

        // Not a checkout: everything travels.
        let plain = dir.join("plain");
        fs::create_dir_all(plain.join("target")).unwrap();
        fs::write(plain.join("target/x"), "x").unwrap();
        snapshot_workdir(&plain, None, &dir.join("snap2")).unwrap();
        assert!(dir.join("snap2/target/x").is_file());
        remove_tree(&dir);
    }

    #[test]
    fn a_home_diff_carries_only_what_changed_and_lists_deletions() {
        let dir = tmp("diff");
        let base = dir.join("base");
        let home = dir.join("home");
        let copied = dir.join("copied");
        for d in [&base, &home, &copied] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(base.join("same.txt"), "same").unwrap();
        fs::write(base.join("edited.txt"), "old").unwrap();
        fs::write(base.join("gone.txt"), "x").unwrap();
        fs::create_dir_all(base.join("cfg")).unwrap();
        fs::write(base.join("cfg/a"), "a").unwrap();
        std::os::unix::fs::symlink("same.txt", base.join("link")).unwrap();
        fs::create_dir_all(copied.join("node_modules")).unwrap();
        fs::write(copied.join("node_modules/x.js"), "x").unwrap();
        fs::write(
            base.join("copies.json"),
            format!(r#"{{".config/tool": "{}"}}"#, copied.display()),
        )
        .unwrap();

        fs::copy(base.join("copies.json"), home.join("copies.json")).unwrap();
        fs::write(home.join("same.txt"), "same").unwrap();
        fs::write(home.join("edited.txt"), "new").unwrap();
        fs::create_dir_all(home.join("cfg")).unwrap();
        fs::write(home.join("cfg/a"), "a").unwrap();
        std::os::unix::fs::symlink("same.txt", home.join("link")).unwrap();
        fs::create_dir_all(home.join(".config/tool/node_modules")).unwrap();
        fs::write(home.join(".config/tool/node_modules/x.js"), "x").unwrap();
        fs::create_dir_all(home.join(".claude/projects")).unwrap();
        fs::write(home.join(".claude/projects/t.jsonl"), "{}").unwrap();
        std::os::unix::fs::symlink("/elsewhere", home.join("workdir")).unwrap();

        let fs_info = SessionFs {
            home_dir: home.display().to_string(),
            workdir_host_path: String::new(),
            guest_workdir: String::new(),
            root_store_path: "/nix/store/x-root".into(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: Some(base.display().to_string()),
        };
        let diff = diff_home(&home, &BaseHome::of(&fs_info, &home)).unwrap();
        assert_eq!(
            diff.changed,
            vec![
                ".claude",
                ".claude/projects",
                ".claude/projects/t.jsonl",
                ".config",
                "edited.txt"
            ]
        );
        assert_eq!(diff.deleted, vec!["gone.txt"]);
        remove_tree(&dir);
    }
}
