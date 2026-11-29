//! Session overlays on the runtime: cut one from a session, and fork a new
//! session from one.
//!
//! An export queues behind the session's running turn (the same FIFO turns
//! use), so it never copies a half-written conversation; the hold lasts only
//! as long as a reflink snapshot of the home, the workdir and the `/nix`
//! upper. The parts are built from that snapshot after the hold is released.
//! The plain parts stream ([`rig_core::oci::overlay`]) leaves the runtime
//! only over its authenticated API; the CLI encrypts it.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    pub async fn export_overlay(
        &self,
        id_or_name: &str,
        now: bool,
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
        let built = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || build_parts(&store, &record, &fs_info, &dir))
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

fn label(record: &SessionRecord) -> String {
    record.name.clone().unwrap_or_else(|| record.id.clone())
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        remove_tree(&self.0);
    }
}

/// Copied store paths are read-only; make them writable so they can go.
fn remove_tree(dir: &Path) {
    if fs::symlink_metadata(dir).is_err() {
        return;
    }
    let _ = Command::new("chmod").args(["-R", "u+w"]).arg(dir).status();
    let _ = fs::remove_dir_all(dir);
}

/// Reflink copies of what a session may change, taken while turns are held.
fn snapshot(fs_info: &SessionFs, dir: &Path) -> Result<(), RigError> {
    fs::create_dir_all(dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
    copy(Path::new(&fs_info.home_dir), &dir.join("home"))?;
    snapshot_workdir(Path::new(&fs_info.workdir_host_path), &dir.join("workdir"))?;
    if let Some(upper) = fs_info.nix_upper.as_deref().map(Path::new) {
        let into = dir.join("upper");
        fs::create_dir_all(&into)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", into.display())))?;
        // Whiteouts are character devices, and `cp -a` cannot make those
        // unprivileged: copy only the store paths the session added.
        for entry in fs::read_dir(upper).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.') || !(kind.is_dir() || kind.is_file() || kind.is_symlink()) {
                continue;
            }
            copy(&entry.path(), &into.join(name))?;
        }
        if let Some(state) = &fs_info.nix_state {
            let db = Path::new(state).join("db");
            if db.is_dir() {
                copy(&db, &dir.join("db"))?;
            }
        }
    }
    Ok(())
}

/// The workdir as it travels. A git checkout carries `.git` and every file
/// git does not ignore (tracked, and untracked but not ignored), so build
/// output and dependency trees stay behind: the importer rebuilds them. Any
/// other directory travels whole.
fn snapshot_workdir(workdir: &Path, into: &Path) -> Result<(), RigError> {
    if !workdir.is_dir() {
        return fs::create_dir_all(into)
            .map_err(|e| RigError::new(format!("cannot create the workdir copy: {e}")));
    }
    let Some(files) = git_visible_files(workdir) else {
        return copy(workdir, into);
    };
    fs::create_dir_all(into)
        .map_err(|e| RigError::new(format!("cannot create the workdir copy: {e}")))?;
    copy(&workdir.join(".git"), &into.join(".git"))?;
    for rel in files {
        let from = workdir.join(&rel);
        let to = into.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&from) else {
            // Listed but gone: deleted in the worktree, which git records.
            continue;
        };
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
        }
        let copied = if meta.file_type().is_symlink() {
            fs::read_link(&from).and_then(|target| std::os::unix::fs::symlink(target, &to))
        } else if meta.is_dir() {
            // A submodule's checkout.
            copy(&from, &to).map_err(|e| io::Error::other(e.message))
        } else {
            // `copy_file_range` underneath: a reflink where the filesystem
            // has them. Permissions come along.
            fs::copy(&from, &to).map(|_| ())
        };
        copied.map_err(|e| RigError::new(format!("cannot snapshot {}: {e}", from.display())))?;
    }
    Ok(())
}

/// The files `git ls-files --cached --others --exclude-standard` lists, or
/// `None` when `dir` is not the top of a git checkout.
fn git_visible_files(dir: &Path) -> Option<Vec<PathBuf>> {
    if !dir.join(".git").exists() {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.quotePath=false",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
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

fn copy(from: &Path, to: &Path) -> Result<(), RigError> {
    let output = Command::new("cp")
        .args(["-a", "--reflink=auto", "--"])
        .arg(from)
        .arg(to)
        .output()
        .map_err(|e| RigError::new(format!("cannot run cp: {e}")))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "cannot snapshot {}: {}",
            from.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Build every part from the snapshot and write the parts stream.
fn build_parts(
    store: &SessionStore,
    record: &SessionRecord,
    fs_info: &SessionFs,
    dir: &Path,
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
    let secrets = serde_json::to_vec(&serde_json::json!({ "env": record.env }))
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
            .or_else(|| fs::read_to_string(home.join("copies.json")).ok())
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
        snapshot_workdir(&work, &into).unwrap();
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
        snapshot_workdir(&plain, &dir.join("snap2")).unwrap();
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
