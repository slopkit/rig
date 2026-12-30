//! A layer's flake source: find it, validate it, archive it.
//!
//! Ported from `rig/src/lib/publish.ts`. Publishing a layer ships that layer's
//! own source tree. This module answers which directory the layer is and what
//! bytes its archive carries. Tags, cards, sizes, and the binary cache belong to
//! `publish`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde_json::json;

use crate::core::error::RigError;
use crate::core::fs::chmod_tree_writable;
use crate::core::paths::normalize_lexical;
use rig_nix::bin::resolve_nix;
use rig_nix::command;
use rig_nix::eval::LayerMeta;
use rig_nix::prefetch;
use rig_nix::process::failure_detail;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LayerFlakeArchive {
    pub bytes: Vec<u8>,
    pub file_name: String,
}

fn safe_layer_rel(path: &str) -> Result<String, RigError> {
    if path.is_empty()
        || Path::new(path).is_absolute()
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(RigError::new(format!("unsafe layer path '{path}'")));
    }
    Ok(path.to_string())
}

/// Reject layer imports that escape the layer root. Pure, filesystem-read only
/// (no `nix`), so it is directly testable. `root` must already be absolute.
fn check_layer_imports(root: &Path, name: &str) -> Result<(), RigError> {
    let root = normalize_lexical(root);
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut queue = vec![root.join("flake.nix")];
    while let Some(file) = queue.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        if !file.is_file() {
            continue;
        }
        let body = std::fs::read_to_string(&file)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", file.display())))?;
        for raw in rig_nix::source::import_targets(&body) {
            let base = file.parent().unwrap_or(Path::new("."));
            let target = normalize_lexical(&base.join(&raw));
            if target.strip_prefix(&root).is_err() {
                return Err(RigError::new(format!(
                    "layer '{name}' imports a path outside the layer ({}); the flake archive must be self-contained",
                    target.display()
                )));
            }
            if target.is_file() {
                queue.push(target);
            }
        }
    }
    Ok(())
}

/// The exact `nix eval --impure --raw --expr <typeOf layer>` argv.
fn layer_eval_argv(nix: &Path, source_dir: &Path) -> Vec<String> {
    let expr = format!(
        "builtins.typeOf ((builtins.getFlake \"path:{}\").layer)",
        source_dir.display()
    );
    let mut argv = command::prefix(nix);
    argv.push("eval".to_string());
    argv.push("--impure".to_string());
    argv.push("--raw".to_string());
    argv.push("--expr".to_string());
    argv.push(expr);
    argv
}

/// The exact `nix hash path <local path>` argv.
///
/// A local-only command: it hashes a directory on this host and never touches a
/// flake, so it asks for `nix-command` alone. A NAR records names, contents,
/// link targets and the executable bit: no time, owner, other mode bit, path or
/// system, so one source has one hash everywhere.
fn hash_path_argv(nix: &Path, source: &Path) -> Vec<String> {
    let mut argv = command::local_prefix(nix);
    argv.push("hash".to_string());
    argv.push("path".to_string());
    argv.push(source.to_string_lossy().into_owned());
    argv
}

/// Make sure the source tree is a self-contained, evaluable layer flake.
fn validate_layer_flake(source_dir: &Path, name: &str) -> Result<(), RigError> {
    let root = normalize_lexical(
        &std::path::absolute(source_dir).unwrap_or_else(|_| source_dir.to_path_buf()),
    );
    if !root.join("flake.nix").exists() {
        return Err(RigError::new(format!(
            "layer '{name}' cannot be published: missing flake.nix"
        )));
    }
    check_layer_imports(&root, name)?;

    let nix = resolve_nix()?;
    let argv = layer_eval_argv(&nix, &root);
    let output = command::run(&argv, &command::cache_dir(), None)?;
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != "lambda" {
        return Err(RigError::new(format!(
            "layer '{name}' cannot be published: flake has no evaluable layer output"
        )));
    }
    Ok(())
}

fn unique_staging(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("rig-{tag}-{}-{n}", std::process::id()))
}

/// Remove publish staging, tolerating Nix's read-only trees.
fn remove_publish_staging(path: &Path) {
    if !path.exists() {
        return;
    }
    chmod_tree_writable(path);
    let _ = std::fs::remove_dir_all(path);
}

pub(crate) fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), RigError> {
    std::fs::create_dir_all(dst)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dst.display())))?;
    for entry in std::fs::read_dir(src)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", src.display())))?
    {
        let entry =
            entry.map_err(|e| RigError::new(format!("cannot read {}: {e}", src.display())))?;
        let file_type = entry
            .file_type()
            .map_err(|e| RigError::new(format!("cannot stat {:?}: {e}", entry.path())))?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| RigError::new(format!("cannot copy {:?}: {e}", entry.path())))?;
        }
    }
    Ok(())
}

/// The `narHash` a card locks a layer's source with, and by which the next
/// publish sees whether that source changed.
fn hash_layer_source(source_dir: &Path, name: &str) -> Result<String, RigError> {
    let nix = resolve_nix()?;
    let source = std::path::absolute(source_dir).unwrap_or_else(|_| source_dir.to_path_buf());
    let output = command::run(&hash_path_argv(&nix, &source), &command::cache_dir(), None)
        .map_err(|e| RigError::new(format!("could not hash layer '{name}': {e}")))?;
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || !printed.starts_with("sha256-") {
        return Err(RigError::new(format!(
            "could not hash layer '{name}': {}",
            failure_detail(&output)
        )));
    }
    Ok(printed)
}

/// Deterministic gzip archive of a layer flake.
fn archive_layer_flake(source_dir: &Path, name: &str) -> Result<LayerFlakeArchive, RigError> {
    validate_layer_flake(source_dir, name)?;
    let staging = unique_staging("layer");
    let archive = staging.join("flake.tar.gz");
    let result = (|| {
        std::fs::create_dir_all(staging.join("layer"))
            .map_err(|e| RigError::new(format!("cannot create staging: {e}")))?;
        copy_dir_all(source_dir, &staging.join("layer"))?;
        let status = Command::new("tar")
            .args([
                "-czf",
                archive.to_string_lossy().as_ref(),
                "--sort=name",
                "--mtime=@0",
                "--owner=0",
                "--group=0",
                "--numeric-owner",
                "-C",
                staging.to_string_lossy().as_ref(),
                "layer",
            ])
            .status()
            .map_err(|e| RigError::new(format!("could not archive layer '{name}': {e}")))?;
        if !status.success() {
            return Err(RigError::new(format!(
                "could not archive layer '{name}': tar exited with {status}"
            )));
        }
        let bytes = std::fs::read(&archive)
            .map_err(|e| RigError::new(format!("cannot read archive: {e}")))?;
        Ok(LayerFlakeArchive {
            bytes,
            file_name: "flake.tar.gz".to_string(),
        })
    })();
    remove_publish_staging(&staging);
    result
}

/// A layer's source tree, removed again when publish wrote it itself.
#[derive(Debug)]
struct ResolvedLayerSource {
    dir: PathBuf,
    ephemeral: bool,
}

impl Drop for ResolvedLayerSource {
    fn drop(&mut self) {
        if self.ephemeral {
            remove_publish_staging(&self.dir);
        }
    }
}

fn existing_layer_source(root: &Path, layer: &LayerMeta) -> Option<PathBuf> {
    if !layer.dir.is_empty() {
        let dir = PathBuf::from(&layer.dir);
        if dir.exists() {
            return Some(dir);
        }
    }
    let checkout = root.join("layers").join(&layer.name);
    if checkout.join("flake.nix").exists() {
        return Some(checkout);
    }
    None
}

fn locked_input_url(locked: &serde_json::Value) -> Option<String> {
    if let Some(url) = locked.get("url").and_then(serde_json::Value::as_str) {
        if !url.is_empty() {
            return Some(url.to_string());
        }
    }
    let node_type = locked.get("type").and_then(serde_json::Value::as_str);
    if node_type == Some("github") {
        let owner = locked.get("owner").and_then(serde_json::Value::as_str)?;
        let repo = locked.get("repo").and_then(serde_json::Value::as_str)?;
        let rev = locked.get("rev").and_then(serde_json::Value::as_str)?;
        return Some(format!("github:{owner}/{repo}/{rev}"));
    }
    None
}

/// The source tree of a layer's locked input, fetched when the workspace has no
/// copy of it.
///
/// The answer has two shapes, and they are not the same question:
///
/// - `Ok(None)` — there is nothing remote to fetch: no lock, no node for the
///   layer, or a `path` node that is not on this disk. The caller falls through
///   to publishing the layer from its eval export, as it always has.
/// - `Err` — the lock names something to fetch and the fetch did not produce a
///   usable tree: nix missing, a non-zero exit, output that is not the prefetch
///   JSON, no store path in it, or a store path without a `flake.nix`. The
///   operator can act on every one of those, and none of them is "the layer has
///   no source".
///
/// Collapsing the second into `.ok()?` is what used to turn a certificate
/// failure into "layer '<name>' source directory is missing; cannot publish a
/// flake archive", with nix's own words dropped on the floor.
fn prefetch_locked_layer_input(root: &Path, name: &str) -> Result<Option<PathBuf>, RigError> {
    let lock_path = root.join("flake.lock");
    if !lock_path.exists() {
        return Ok(None);
    }
    let Ok(text) = std::fs::read_to_string(&lock_path) else {
        return Ok(None);
    };
    let Ok(lock) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(None);
    };
    let Some(locked) = lock
        .get("nodes")
        .and_then(|nodes| nodes.get(name))
        .and_then(|node| node.get("locked"))
    else {
        return Ok(None);
    };
    if locked.get("type").and_then(serde_json::Value::as_str) == Some("path") {
        // A local path input: whatever is on disk is the answer, and its absence
        // is the fall-through the caller has always taken.
        return Ok(locked
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(PathBuf::from)
            .filter(|candidate| candidate.join("flake.nix").exists()));
    }
    let Some(url) = locked_input_url(locked) else {
        return Ok(None);
    };
    let nix = resolve_nix().map_err(|err| locked_input_fetch_error(name, &url, &err.message))?;
    let argv = prefetch::argv(&nix, &url);
    let output = command::run(&argv, &command::cache_dir(), None)
        .map_err(|err| locked_input_fetch_error(name, &url, &err.message))?;
    if !output.status.success() {
        return Err(locked_input_fetch_error(
            name,
            &url,
            &failure_detail(&output),
        ));
    }
    let parsed = prefetch::parse(&output.stdout).map_err(|err| {
        locked_input_fetch_error(name, &url, &format!("unreadable prefetch output: {err}"))
    })?;
    let store_path = parsed
        .store_path
        .ok_or_else(|| locked_input_fetch_error(name, &url, "nix printed no store path"))?;
    let candidate = PathBuf::from(&store_path);
    if !candidate.join("flake.nix").exists() {
        return Err(locked_input_fetch_error(
            name,
            &url,
            &format!("the prefetched tree at {store_path} has no flake.nix"),
        ));
    }
    Ok(Some(candidate))
}

/// Report a locked-input fetch that ran and failed, naming the layer, the ref as
/// the lock holds it, and what nix said.
fn locked_input_fetch_error(name: &str, url: &str, detail: &str) -> RigError {
    RigError::new(format!(
        "layer '{name}' cannot be published: could not fetch its locked input '{url}': {detail}"
    ))
}

fn assert_reconstructable(layer: &LayerMeta) -> Result<(), RigError> {
    let blocked = !layer.packages.is_empty()
        || !layer.mcp.is_empty()
        || !layer.models.providers.is_empty()
        || layer.models.default.is_some()
        || !layer.scripts.is_empty()
        || !layer.triggers.is_empty()
        || layer.trigger_provider.is_some();
    if blocked {
        return Err(RigError::new(format!(
            "layer '{}' source directory is missing; cannot publish a flake archive",
            layer.name
        )));
    }
    Ok(())
}

/// Skill-only layers are fully described by the eval export; write that as a
/// self-contained flake when no source tree exists.
fn materialize_layer_source(layer: &LayerMeta) -> Result<PathBuf, RigError> {
    assert_reconstructable(layer)?;
    if !Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]*$")
        .unwrap()
        .is_match(&layer.name)
    {
        return Err(RigError::new(format!("unsafe layer name '{}'", layer.name)));
    }
    let dir = unique_staging("layer-src");
    std::fs::create_dir_all(&dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
    let mut skills = Vec::new();
    for skill in &layer.skills {
        safe_layer_rel(&skill.name)?;
        let mut path_json = serde_json::Value::Null;
        if let Some(path) = &skill.path {
            let source = PathBuf::from(path);
            if !source.exists() {
                return Err(RigError::new(format!(
                    "layer '{}' skill '{}' source is missing",
                    layer.name, skill.name
                )));
            }
            let rel = if source.is_dir() {
                format!("skills/{}", skill.name)
            } else {
                let base = source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("skills/{}/{base}", skill.name)
            };
            let target = dir.join(&rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    RigError::new(format!("cannot create {}: {e}", parent.display()))
                })?;
            }
            if source.is_dir() {
                copy_dir_all(&source, &target)?;
            } else {
                std::fs::copy(&source, &target)
                    .map_err(|e| RigError::new(format!("cannot copy {}: {e}", source.display())))?;
            }
            path_json = serde_json::Value::String(rel);
        }
        skills.push(json!({
            "name": skill.name,
            "repo": skill.repo,
            "skill": skill.skill,
            "rev": skill.rev,
            "hash": skill.hash,
            "path": path_json,
        }));
    }
    let mut files = serde_json::Map::new();
    for file in &layer.files {
        let rel = format!("files/{}", safe_layer_rel(&file.path)?);
        let source = PathBuf::from(&file.source);
        if !source.exists() {
            return Err(RigError::new(format!(
                "layer '{}' file '{}' source is missing",
                layer.name, file.path
            )));
        }
        let target = dir.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
        }
        if source.is_dir() {
            copy_dir_all(&source, &target)?;
        } else {
            std::fs::copy(&source, &target)
                .map_err(|e| RigError::new(format!("cannot copy {}: {e}", source.display())))?;
        }
        files.insert(
            file.path.clone(),
            json!({ "source": rel, "mergeable": file.mergeable }),
        );
    }
    let spec = json!({
        "description": layer.description.clone(),
        "compose": layer.depends.clone(),
        "skills": skills,
        "files": files,
        "hooks": layer.hooks.iter().map(|hook| json!({ "id": hook.id, "command": hook.command })).collect::<Vec<_>>(),
        "secrets": layer.secrets.iter().map(|(name, secret)| (name.clone(), json!({
            "description": secret.description.clone(),
            "required": secret.required,
            "default": secret.default.clone(),
            "secret": secret.secret,
        }))).collect::<serde_json::Map<_, _>>(),
        "sandbox": {
            "networkAllow": layer.sandbox.network_allow.iter().map(|rule| json!({
                "domain": rule.domain.clone(),
                "ip": rule.ip.clone(),
                "cidr": rule.cidr.clone(),
            })).collect::<Vec<_>>(),
            "networkDeny": layer.sandbox.network_deny.iter().map(|rule| json!({
                "domain": rule.domain.clone(),
                "ip": rule.ip.clone(),
                "cidr": rule.cidr.clone(),
            })).collect::<Vec<_>>(),
            "fsWriteAllow": layer.sandbox.fs_write_allow.clone(),
            "fsWriteDeny": layer.sandbox.fs_write_deny.clone(),
        },
    });
    std::fs::write(
        dir.join("spec.json"),
        serde_json::to_string(&spec).unwrap_or_default(),
    )
    .map_err(|e| RigError::new(format!("cannot write spec.json: {e}")))?;
    std::fs::write(
        dir.join("flake.nix"),
        "{\n  description = \"rig layer\";\n  outputs = { self, ... }: {\n    layer = import ./default.nix;\n  };\n}\n",
    )
    .map_err(|e| RigError::new(format!("cannot write flake.nix: {e}")))?;
    const DEFAULT_NIX: &str = r#"{ lib, layers, ... }:
let
  spec = builtins.fromJSON (builtins.readFile ./spec.json);
  rel = p: ./. + ("/" + p);
  skill = s: {
    inherit (s) name;
  }
  // lib.optionalAttrs (s.repo != null) { inherit (s) repo; }
  // lib.optionalAttrs (s.skill != null) { inherit (s) skill; }
  // lib.optionalAttrs (s.rev != null) { inherit (s) rev; }
  // lib.optionalAttrs (s.hash != null) { inherit (s) hash; }
  // lib.optionalAttrs (s.path != null) { path = rel s.path; };
  file = f: {
    source = rel f.source;
    mergeable = f.mergeable;
  };
in
{
  description = spec.description;
  skills = map skill spec.skills;
  sandbox = {
    network.allow = spec.sandbox.networkAllow;
    network.deny = spec.sandbox.networkDeny;
    fs.writeAllow = spec.sandbox.fsWriteAllow;
    fs.writeDeny = spec.sandbox.fsWriteDeny;
  };
}
// lib.optionalAttrs (spec.compose != [ ]) {
  compose = map (name: layers.${name}) spec.compose;
}
// lib.optionalAttrs (spec.files != { }) {
  files = lib.mapAttrs (_: file) spec.files;
}
// lib.optionalAttrs (spec.hooks != [ ]) {
  hooks = spec.hooks;
}
// lib.optionalAttrs (spec.secrets != { }) {
  secrets = spec.secrets;
}
"#;
    std::fs::write(dir.join("default.nix"), DEFAULT_NIX)
        .map_err(|e| RigError::new(format!("cannot write default.nix: {e}")))?;
    Ok(dir)
}

/// Where the eval export's source paths live when they come from a flake.
const NIX_STORE_PREFIX: &str = "/nix/store/";

/// Whether a source the eval export names under the Nix store is not on disk.
///
/// Nix 2.35 hashes flake sources without copying them ("Sources are copied to
/// the store more lazily"): `toString` of a path in a flake input, or in the
/// workspace flake itself, still names its content-addressed store path, but
/// no store object is written until something asks for one. The export is a
/// string without context, so nothing does, and every layer directory, skill
/// path and file source it names can be missing. A path outside the store is
/// not a lazy copy, and keeps the fall-through it has always had.
fn store_sources_missing(layer: &LayerMeta, exists: impl Fn(&Path) -> bool) -> bool {
    let skills = layer
        .skills
        .iter()
        .filter_map(|skill| skill.path.as_deref());
    let files = layer.files.iter().map(|file| file.source.as_str());
    std::iter::once(layer.dir.as_str())
        .chain(skills)
        .chain(files)
        .any(|path| path.starts_with(NIX_STORE_PREFIX) && !exists(Path::new(path)))
}

/// The exact `nix flake archive` argv: copy the workspace flake and every input
/// it locks into the store, without touching the lock.
fn flake_archive_argv(nix: &Path) -> Vec<String> {
    let mut argv = command::prefix(nix);
    argv.extend(
        [
            "flake",
            "archive",
            "--no-update-lock-file",
            "--no-write-lock-file",
            ".",
        ]
        .into_iter()
        .map(String::from),
    );
    argv
}

/// Copy the workspace flake and its inputs into the store, once per root.
///
/// The layers of one publish run on their own threads; the lock is held across
/// the copy so the others wait for it instead of starting their own.
fn copy_flake_sources_to_store(root: &Path) -> Result<(), RigError> {
    static COPIED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let mut copied = COPIED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if copied.contains(root) {
        return Ok(());
    }
    let nix = resolve_nix()?;
    let output = command::run(&flake_archive_argv(&nix), &command::cache_dir(), Some(root))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "could not copy the workspace flake sources to the store: {}",
            failure_detail(&output)
        )));
    }
    copied.insert(root.to_path_buf());
    Ok(())
}

/// Source tree for the published flake. Never skip the archive.
fn resolve_layer_source(root: &Path, layer: &LayerMeta) -> Result<ResolvedLayerSource, RigError> {
    if let Some(dir) = existing_layer_source(root, layer) {
        return Ok(ResolvedLayerSource {
            dir,
            ephemeral: false,
        });
    }
    if let Some(dir) = prefetch_locked_layer_input(root, &layer.name)? {
        return Ok(ResolvedLayerSource {
            dir,
            ephemeral: false,
        });
    }
    Ok(ResolvedLayerSource {
        dir: materialize_layer_source(layer)?,
        ephemeral: true,
    })
}

/// The source one publish ships for a layer.
#[derive(Debug)]
pub(crate) struct LayerSource {
    name: String,
    source: ResolvedLayerSource,
    pub nar_hash: String,
}

impl LayerSource {
    /// Find and hash the layer's source. Cheap enough to ask for every layer of
    /// a publish: the checks and the archive wait for [`Self::archive`].
    pub(crate) fn resolve(root: &Path, layer: &LayerMeta) -> Result<Self, RigError> {
        if store_sources_missing(layer, Path::exists) {
            copy_flake_sources_to_store(root)?;
        }
        let source = resolve_layer_source(root, layer)?;
        let nar_hash = hash_layer_source(&source.dir, &layer.name)?;
        Ok(Self {
            name: layer.name.clone(),
            source,
            nar_hash,
        })
    }

    pub(crate) fn archive(&self) -> Result<LayerFlakeArchive, RigError> {
        archive_layer_flake(&self.source.dir, &self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::test_support::TempTree;
    use rig_nix::eval::{Trigger, TriggerProvider};

    #[test]
    fn layer_eval_argv_asks_for_the_layer_output() {
        assert_eq!(
            layer_eval_argv(Path::new("/nix/bin/nix"), Path::new("/w/layers/x")),
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    [
                        "eval",
                        "--impure",
                        "--raw",
                        "--expr",
                        "builtins.typeOf ((builtins.getFlake \"path:/w/layers/x\").layer)",
                    ]
                    .into_iter()
                    .map(String::from),
                );
                expected
            }
        );
    }

    #[test]
    fn hash_path_argv_asks_for_nix_command_only() {
        assert_eq!(
            hash_path_argv(Path::new("/nix/bin/nix"), Path::new("/w/layers/x")),
            {
                let mut expected = command::local_prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    ["hash", "path", "/w/layers/x"]
                        .into_iter()
                        .map(String::from),
                );
                expected
            }
        );
    }

    #[test]
    fn flake_archive_argv_copies_the_workspace_without_relocking() {
        assert_eq!(flake_archive_argv(Path::new("/nix/bin/nix")), {
            let mut expected = command::prefix(Path::new("/nix/bin/nix"));
            expected.extend(
                [
                    "flake",
                    "archive",
                    "--no-update-lock-file",
                    "--no-write-lock-file",
                    ".",
                ]
                .into_iter()
                .map(String::from),
            );
            expected
        });
    }

    #[test]
    fn a_lazily_hashed_store_source_needs_the_flake_copied() {
        // Nix 2.35 names `/nix/store/<hash>-source/...` for a flake input it
        // only hashed. Every source the archive reads is checked: the layer
        // directory (kit `base`), a skill path, and a file source (agency's own
        // `osmani-security` checklist).
        let on_disk = |_: &Path| false;
        let dir = LayerMeta {
            name: "base".into(),
            dir: "/nix/store/86q0dq5kbr5g8qmir4dzjqcz2kjgblfd-source/layers/base".into(),
            ..LayerMeta::default()
        };
        assert!(store_sources_missing(&dir, on_disk));

        let skill = LayerMeta {
            name: "skilled".into(),
            skills: vec![rig_nix::eval::Skill {
                name: "s".into(),
                path: Some("/nix/store/aaaa-source/layers/s/SKILL.md".into()),
                ..Default::default()
            }],
            ..LayerMeta::default()
        };
        assert!(store_sources_missing(&skill, on_disk));

        let file = LayerMeta {
            name: "osmani-security".into(),
            files: vec![rig_nix::eval::FileSpec {
                path: "references/security-checklist.md".into(),
                source: "/nix/store/1wm9-source/layers/fetched-skills/security-checklist.md".into(),
                mergeable: true,
            }],
            ..LayerMeta::default()
        };
        assert!(store_sources_missing(&file, on_disk));
        assert!(!store_sources_missing(&file, |_| true));
    }

    #[test]
    fn a_source_outside_the_store_is_not_a_lazy_copy() {
        let layer = LayerMeta {
            name: "local".into(),
            dir: "/w/layers/local".into(),
            files: vec![rig_nix::eval::FileSpec {
                path: "a.md".into(),
                source: "/w/layers/local/a.md".into(),
                mergeable: false,
            }],
            ..LayerMeta::default()
        };
        assert!(!store_sources_missing(&layer, |_| false));
        assert!(!store_sources_missing(&LayerMeta::default(), |_| false));
    }

    #[test]
    fn reconstructable_rejects_layers_with_triggers() {
        let mut triggers = LayerMeta {
            name: "webhook".into(),
            ..LayerMeta::default()
        };
        triggers
            .triggers
            .insert("mention".into(), Trigger::default());
        assert!(assert_reconstructable(&triggers).is_err());

        let provider = LayerMeta {
            name: "webhook".into(),
            trigger_provider: Some(TriggerProvider::default()),
            ..LayerMeta::default()
        };
        assert!(assert_reconstructable(&provider).is_err());

        // A skill-only layer is still reconstructable.
        let skills_only = LayerMeta {
            name: "skills-only".into(),
            ..LayerMeta::default()
        };
        assert!(assert_reconstructable(&skills_only).is_ok());
    }

    #[test]
    fn transitive_dotdot_import_inside_root_is_accepted() {
        let tmp = TempTree::new("inside");
        tmp.write("flake.nix", "import ./sub/x.nix\n");
        tmp.write("sub/x.nix", "import ../common.nix\n");
        tmp.write("common.nix", "{ }\n");
        assert!(check_layer_imports(tmp.path(), "inside").is_ok());
    }

    #[test]
    fn dotdot_import_escaping_root_is_rejected() {
        // `outside.nix` sits next to (not inside) the layer root.
        let parent = TempTree::new("outside");
        parent.write("outside.nix", "{ }\n");
        let root = parent.path().join("layer");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("flake.nix"), "import ./sub/x.nix\n").unwrap();
        std::fs::write(root.join("sub/x.nix"), "import ../../outside.nix\n").unwrap();
        let err = check_layer_imports(&root, "escape").unwrap_err();
        assert!(
            err.message.contains("imports a path outside the layer"),
            "got: {}",
            err.message
        );
    }

    fn catalog_layer(name: &str, dir: &str) -> LayerMeta {
        LayerMeta {
            name: name.to_string(),
            dir: dir.to_string(),
            ..LayerMeta::default()
        }
    }

    fn write_lock_node(root: &Path, name: &str, locked: serde_json::Value) {
        let lock = serde_json::json!({ "nodes": { name: { "locked": locked } } });
        std::fs::write(root.join("flake.lock"), lock.to_string()).unwrap();
    }

    #[test]
    fn resolve_layer_source_prefers_the_eval_exported_dir() {
        let tmp = TempTree::new("resolve-exported");
        tmp.write("layers/demo/flake.nix", "{ }\n");
        tmp.write("elsewhere/demo/flake.nix", "{ }\n");

        // The catalog's `dir` is where the composed layer came from.
        let resolved = resolve_layer_source(
            tmp.path(),
            &catalog_layer("demo", tmp.path().join("elsewhere/demo").to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(resolved.dir, tmp.path().join("elsewhere/demo"));
        assert!(!resolved.ephemeral);

        // A stale export falls back to the workspace checkout.
        let resolved = resolve_layer_source(
            tmp.path(),
            &catalog_layer("demo", tmp.path().join("gone/demo").to_str().unwrap()),
        )
        .unwrap();
        assert_eq!(resolved.dir, tmp.path().join("layers/demo"));
        assert!(!resolved.ephemeral);
    }

    #[test]
    fn resolve_layer_source_prefers_the_workspace_copy_over_the_locked_input() {
        let tmp = TempTree::new("resolve-workspace");
        tmp.write("layers/demo/flake.nix", "{ }\n");
        tmp.write("vendor/demo/flake.nix", "{ }\n");
        write_lock_node(
            tmp.path(),
            "demo",
            serde_json::json!({
                "type": "path",
                "path": tmp.path().join("vendor/demo").to_str().unwrap(),
            }),
        );

        let resolved = resolve_layer_source(tmp.path(), &catalog_layer("demo", "")).unwrap();
        assert_eq!(resolved.dir, tmp.path().join("layers/demo"));
        assert!(!resolved.ephemeral);
    }

    #[test]
    fn resolve_layer_source_falls_back_to_the_locked_input() {
        let tmp = TempTree::new("resolve-locked");
        tmp.write("vendor/demo/flake.nix", "{ }\n");
        write_lock_node(
            tmp.path(),
            "demo",
            serde_json::json!({
                "type": "path",
                "path": tmp.path().join("vendor/demo").to_str().unwrap(),
            }),
        );

        let resolved = resolve_layer_source(tmp.path(), &catalog_layer("demo", "")).unwrap();
        assert_eq!(resolved.dir, tmp.path().join("vendor/demo"));
        assert!(!resolved.ephemeral);
    }

    #[test]
    fn resolve_layer_source_synthesizes_a_flake_for_a_skill_only_layer() {
        let tmp = TempTree::new("resolve-synth");

        let resolved = resolve_layer_source(tmp.path(), &catalog_layer("skills-only", "")).unwrap();

        assert!(resolved.ephemeral);
        assert!(resolved.dir.join("flake.nix").is_file());
        assert!(resolved.dir.join("default.nix").is_file());
        let spec: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(resolved.dir.join("spec.json")).unwrap())
                .unwrap();
        assert_eq!(spec["skills"], serde_json::json!([]));
        assert_eq!(spec["files"], serde_json::json!({}));

        // The synthesized tree is publish staging: it does not outlive the run.
        let dir = resolved.dir.clone();
        drop(resolved);
        assert!(!dir.exists());
    }

    #[test]
    fn a_layer_with_packages_and_no_source_is_not_synthesized() {
        let tmp = TempTree::new("resolve-blocked");
        let layer = LayerMeta {
            name: "git".into(),
            packages: vec!["git".into()],
            ..LayerMeta::default()
        };

        let err = resolve_layer_source(tmp.path(), &layer).unwrap_err();

        assert_eq!(
            err.message,
            "layer 'git' source directory is missing; cannot publish a flake archive"
        );
    }

    #[test]
    fn archive_layer_flake_is_stable_for_the_same_tree() {
        if resolve_nix().is_err() {
            eprintln!("skipping archive_layer_flake_is_stable_for_the_same_tree: no nix on PATH");
            return;
        }
        let tmp = TempTree::new("archive");
        tmp.write(
            "flake.nix",
            "{ outputs = { self, ... }: { layer = import ./default.nix; }; }\n",
        );
        tmp.write(
            "default.nix",
            "{ lib, layers, ... }: { description = \"demo\"; }\n",
        );
        tmp.write("files/b.txt", "b\n");
        tmp.write("files/a.txt", "a\n");

        let first = archive_layer_flake(tmp.path(), "demo").unwrap();

        // Tar records whole seconds and `copy_dir_all` stamps the staged copy
        // with the wall clock, so two archives taken inside one second are
        // byte-identical even with `--mtime=@0` gone — the assertion below would
        // pass for the wrong reason. Cross the next second boundary so the
        // second archive is stamped later than the first, and matching bytes can
        // only come from the flag.
        let since_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        std::thread::sleep(
            std::time::Duration::from_secs(1)
                - std::time::Duration::from_nanos(since_epoch.subsec_nanos().into())
                + std::time::Duration::from_millis(50),
        );

        let second = archive_layer_flake(tmp.path(), "demo").unwrap();

        // A republish of an unchanged tree must not move the cache bytes.
        assert_eq!(first.bytes, second.bytes);
        assert_eq!(first.file_name, "flake.tar.gz");
    }

    /// Two publishers of one layer must read the same hash, or each would take
    /// the other's card for a changed layer. The expected value is written down,
    /// so every machine that runs this test is compared with every other one.
    #[test]
    fn a_layer_source_hashes_the_same_wherever_it_is() {
        use std::os::unix::fs::PermissionsExt;

        if resolve_nix().is_err() {
            eprintln!("skipping a_layer_source_hashes_the_same_wherever_it_is: no nix on PATH");
            return;
        }
        const EXPECTED: &str = "sha256-yDYMIH/dKvNuYsKNm/S12kcFz2mK0GjO7iWiRHzmXfA=";
        for (tag, file, script, dir) in [
            ("checkout", 0o644, 0o755, 0o755),
            ("umask-077", 0o600, 0o700, 0o700),
            ("store", 0o444, 0o555, 0o555),
        ] {
            let tmp = TempTree::new(&format!("hash-{tag}"));
            tmp.write("flake.nix", "{ }\n");
            tmp.write("files/run.sh", "#!/bin/sh\n");
            let set = |rel: &str, mode: u32| {
                let permissions = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(tmp.path().join(rel), permissions).unwrap();
            };
            set("flake.nix", file);
            set("files/run.sh", script);
            set("files", dir);

            let hash = hash_layer_source(tmp.path(), "demo");
            chmod_tree_writable(tmp.path());
            assert_eq!(hash.unwrap(), EXPECTED, "{tag}");
        }
    }
}
