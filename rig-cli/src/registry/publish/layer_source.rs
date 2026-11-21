//! Layer flake sources: find a layer's tree, validate it, and archive it.
//!
//! A layer is published as a self-contained flake, and its tree comes from one
//! of three places: the directory the catalog export names, a sibling
//! `layers/<name>` checkout in the workspace, or a locked flake input. A
//! skill-only layer with none of those is synthesized from its eval export.
//! Whatever comes out is validated, then archived deterministically for the
//! binary cache.
//!
//! Nothing here knows about cards, closure sizes, tags or the publish flow.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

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
pub struct LayerFlakeArchive {
    pub bytes: Vec<u8>,
    pub nar_hash: String,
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
pub fn check_layer_imports(root: &Path, name: &str) -> Result<(), RigError> {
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
pub fn layer_eval_argv(nix: &Path, source_dir: &Path) -> Vec<String> {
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
/// flake, so it asks for `nix-command` alone.
pub fn hash_path_argv(nix: &Path, source: &Path) -> Vec<String> {
    let mut argv = command::local_prefix(nix);
    argv.push("hash".to_string());
    argv.push("path".to_string());
    argv.push(source.to_string_lossy().into_owned());
    argv
}

/// Make sure the source tree is a self-contained, evaluable layer flake.
pub fn validate_layer_flake(source_dir: &Path, name: &str) -> Result<(), RigError> {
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
pub fn remove_publish_staging(path: &Path) {
    if !path.exists() {
        return;
    }
    chmod_tree_writable(path);
    let _ = std::fs::remove_dir_all(path);
}

pub(super) fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), RigError> {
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

fn run_nix_json(argv: &[String], label: &str) -> Result<Vec<u8>, RigError> {
    let output = command::run(argv, &command::cache_dir(), None)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RigError::new(format!("{label}: {}", stderr.trim())));
    }
    Ok(output.stdout)
}

/// Deterministic gzip archive of a layer flake plus its content lock.
pub fn archive_layer_flake(source_dir: &Path, name: &str) -> Result<LayerFlakeArchive, RigError> {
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
        let nix = resolve_nix()?;
        let source = std::path::absolute(source_dir).unwrap_or_else(|_| source_dir.to_path_buf());
        let argv = prefetch::argv(&nix, &format!("path:{}", source.display()));
        let prefetched = run_nix_json(&argv, &format!("could not lock layer '{name}'"))
            .ok()
            .and_then(|stdout| prefetch::parse(&stdout).ok())
            .and_then(|value| value.hash());
        let nar_hash = match prefetched {
            Some(hash) => hash,
            None => {
                let argv = hash_path_argv(&nix, &source);
                let hashed = command::run(&argv, &command::cache_dir(), None)
                    .map_err(|e| RigError::new(format!("could not hash layer '{name}': {e}")))?;
                let printed = String::from_utf8_lossy(&hashed.stdout).trim().to_string();
                if hashed.status.success() && printed.starts_with("sha256-") {
                    printed
                } else {
                    return Err(RigError::new(format!(
                        "could not lock layer '{name}': Nix returned no narHash"
                    )));
                }
            }
        };
        Ok(LayerFlakeArchive {
            bytes,
            nar_hash,
            file_name: "flake.tar.gz".to_string(),
        })
    })();
    remove_publish_staging(&staging);
    result
}

#[derive(Debug)]
pub(super) struct ResolvedLayerSource {
    pub(super) dir: PathBuf,
    pub(super) ephemeral: bool,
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

pub(super) fn assert_reconstructable(layer: &LayerMeta) -> Result<(), RigError> {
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

/// Source tree for the published flake. Never skip the archive.
pub(super) fn resolve_layer_source(
    root: &Path,
    layer: &LayerMeta,
) -> Result<ResolvedLayerSource, RigError> {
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

pub(super) fn archive_resolved_layer(
    root: &Path,
    layer: &LayerMeta,
) -> Result<LayerFlakeArchive, RigError> {
    let source = resolve_layer_source(root, layer)?;
    let result = archive_layer_flake(&source.dir, &layer.name);
    if source.ephemeral {
        remove_publish_staging(&source.dir);
    }
    result
}
