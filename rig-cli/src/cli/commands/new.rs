//! `rig workspace new`, `rig layer new`, `rig agent new`.
//!
//! Port of `writeWorkspace` / `createArtifact` in `rig/src/lib/new.ts` and
//! `EMPTY_WORKSPACE_TEMPLATE` / `createEmptyWorkspace` in
//! `rig/src/lib/workspace.ts`. Templates are byte-for-byte identical to the
//! TypeScript source. Workspace discovery reuses the rnix-based
//! `core::root::is_workspace_root`.

use std::path::{Component, Path, PathBuf};

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::root::is_workspace_root;

/// Exact `EMPTY_WORKSPACE_TEMPLATE` from `rig/src/lib/workspace.ts`.
pub const EMPTY_WORKSPACE_TEMPLATE: &str = "{\n  description = \"rig workspace\";\n  inputs.rig.url = \"git+https://gitlab.techtailors.net/slopkit/rig?ref=main\";\n  inputs.nixpkgs.follows = \"rig/nixpkgs\";\n  outputs = args: args.rig.lib.workspace args;\n}\n";

/// Exact layer template from `moduleTemplate` in `rig/src/lib/new.ts`.
pub const LAYER_TEMPLATE: &str = "{ pkgs, ... }:\n{\n  description = \"\";\n  packages = [ ];\n}\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Layer,
    Agent,
}

impl ArtifactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactKind::Layer => "layer",
            ArtifactKind::Agent => "agent",
        }
    }

    fn dir_name(self) -> &'static str {
        match self {
            ArtifactKind::Layer => "layers",
            ArtifactKind::Agent => "agents",
        }
    }

    fn other_dir_name(self) -> &'static str {
        match self {
            ArtifactKind::Layer => "agents",
            ArtifactKind::Agent => "layers",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactResult {
    pub workspace: PathBuf,
    pub path: PathBuf,
    pub initialized: bool,
}

/// Exact `assertSafeName` from `rig/src/lib/new.ts`.
pub fn assert_safe_name(name: &str) -> Result<(), RigError> {
    let valid = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with('-')
        && name.bytes().enumerate().all(|(i, b)| {
            matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_') || (i > 0 && b == b'-')
        });
    if valid {
        Ok(())
    } else {
        Err(RigError::new(format!("unsafe name '{name}'")))
    }
}

/// Walk up from `start` until a workspace root is found. Mirrors
/// `findWorkspaceRoot` in `rig/src/lib/new.ts`, using the shared rnix check.
pub fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let mut dir = normalize_lexical(start);
    loop {
        if is_workspace_root(&dir) {
            return Some(dir);
        }
        let parent = dir.parent()?;
        if parent == dir {
            return None;
        }
        dir = parent.to_path_buf();
    }
}

/// Exact `writeWorkspace`/`createEmptyWorkspace`: refuse a non-empty or
/// non-directory path, then write `flake.nix`.
pub fn write_workspace(dir: &Path) -> Result<(), RigError> {
    if dir.exists() && (!dir.is_dir() || read_dir_len(dir)? > 0) {
        return Err(RigError::new(format!(
            "workspace '{}' exists and is not empty",
            dir.display()
        )));
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
    std::fs::write(dir.join("flake.nix"), EMPTY_WORKSPACE_TEMPLATE).map_err(|e| {
        RigError::new(format!(
            "cannot write {}: {e}",
            dir.join("flake.nix").display()
        ))
    })
}

/// Exact `createArtifact`: initialize a workspace when `cwd` is not inside
/// one, then write `<kind>s/<name>/default.nix`.
pub fn create_artifact(
    cwd: &Path,
    kind: ArtifactKind,
    name: &str,
) -> Result<ArtifactResult, RigError> {
    assert_safe_name(name)?;

    let discovered = find_workspace_root(cwd);
    let workspace = discovered.clone().unwrap_or_else(|| normalize_lexical(cwd));
    let mut initialized = false;
    if discovered.is_none() {
        write_workspace(&workspace)?;
        initialized = true;
    }

    let parent = workspace.join(kind.dir_name());
    let artifact = parent.join(name);
    let other_kind = workspace.join(kind.other_dir_name()).join(name);
    if artifact.exists() || other_kind.exists() {
        return Err(RigError::new(format!(
            "{} '{name}' already exists",
            kind.as_str()
        )));
    }

    std::fs::create_dir_all(&artifact)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", artifact.display())))?;

    let layer_names = if kind == ArtifactKind::Agent {
        collect_layer_names(&workspace)?
    } else {
        Vec::new()
    };
    let template = module_template(kind, name, &layer_names);
    std::fs::write(artifact.join("default.nix"), template).map_err(|e| {
        RigError::new(format!(
            "cannot write {}: {e}",
            artifact.join("default.nix").display()
        ))
    })?;

    Ok(ArtifactResult {
        workspace,
        path: artifact,
        initialized,
    })
}

/// Exact `moduleTemplate` from `rig/src/lib/new.ts`.
pub fn module_template(kind: ArtifactKind, name: &str, layer_names: &[String]) -> String {
    match kind {
        ArtifactKind::Layer => LAYER_TEMPLATE.to_string(),
        ArtifactKind::Agent => {
            let compose = layer_names
                .iter()
                .map(|layer| format!("layers.{layer}"))
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "{{ layers, ... }}:\n{{\n  name = \"{name}\";\n  description = \"\";\n  compose = [ {compose} ];\n}}\n"
            )
        }
    }
}

/// Sorted layer directory names that contain a `default.nix`.
fn collect_layer_names(workspace: &Path) -> Result<Vec<String>, RigError> {
    let layers = workspace.join("layers");
    if !layers.exists() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    let entries = std::fs::read_dir(&layers)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", layers.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| RigError::new(format!("cannot read {}: {e}", layers.display())))?;
        let path = entry.path();
        if path.is_dir() && path.join("default.nix").exists() {
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

fn read_dir_len(dir: &Path) -> Result<usize, RigError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", dir.display())))?;
    Ok(entries.count())
}

/// Resolve `..` and `.` lexically (like Node's `path.resolve`) without touching
/// the filesystem. Absolute components reset the result.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                // Clamp at the filesystem root (`/a/..` → `/`), but keep a
                // leading `..` for a relative path, matching `path.resolve`.
                if !out.pop() && !out.has_root() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// `rig workspace new [dir]`. Returns the process exit code.
pub fn run_workspace(cwd: &Path, dir: Option<&str>, out: &Output) -> i32 {
    match workspace_target(cwd, dir) {
        Ok((target, label)) => match write_workspace(&target) {
            Ok(()) => {
                out.human(&format!("created workspace → {label}"));
                0
            }
            Err(err) => {
                out.error(&err);
                1
            }
        },
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// `rig layer|agent new <name>`. Returns the process exit code.
pub fn run_artifact(cwd: &Path, kind: ArtifactKind, name: &str, out: &Output) -> i32 {
    match create_artifact(cwd, kind, name) {
        Ok(result) => {
            out.human(&format!(
                "created {} {name} → {}",
                kind.as_str(),
                result.path.display()
            ));
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// Validate the requested workspace destination and return the absolute target
/// plus the label to print (the raw argument, matching `rig/src/index.ts`).
fn workspace_target(cwd: &Path, dir: Option<&str>) -> Result<(PathBuf, String), RigError> {
    match dir {
        Some(value) => {
            if value.starts_with('-') {
                return Err(RigError::new("destination must not start with '-'"));
            }
            let cwd_abs = normalize_lexical(cwd);
            let target = normalize_lexical(&cwd_abs.join(value));
            if !target.starts_with(&cwd_abs) {
                return Err(RigError::new(format!(
                    "destination must stay within '{}'",
                    cwd.display()
                )));
            }
            Ok((target, value.to_string()))
        }
        None => Ok((
            normalize_lexical(&cwd.join("rig-workspace")),
            "rig-workspace".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names_match_ts() {
        for ok in ["x", "1abc", "a_B-c", "base", "_hidden"] {
            assert!(assert_safe_name(ok).is_ok(), "{ok:?} should be safe");
        }
        for bad in ["", ".", "..", "-x", "a b", "a/b", "a.b", "café"] {
            let err = assert_safe_name(bad).unwrap_err();
            assert_eq!(err.message, format!("unsafe name '{bad}'"));
        }
    }

    #[test]
    fn layer_template_is_exact() {
        assert_eq!(
            module_template(ArtifactKind::Layer, "x", &[]),
            LAYER_TEMPLATE
        );
    }

    #[test]
    fn agent_template_empty_compose_has_two_spaces() {
        assert_eq!(
            module_template(ArtifactKind::Agent, "solo", &[]),
            "{ layers, ... }:\n{\n  name = \"solo\";\n  description = \"\";\n  compose = [  ];\n}\n"
        );
    }

    #[test]
    fn agent_template_composes_sorted_names() {
        let layers = vec!["alpha".to_string(), "zebra".to_string()];
        assert_eq!(
            module_template(ArtifactKind::Agent, "demo", &layers),
            "{ layers, ... }:\n{\n  name = \"demo\";\n  description = \"\";\n  compose = [ layers.alpha layers.zebra ];\n}\n"
        );
    }

    #[test]
    fn lexical_normalization_resolves_parent() {
        assert_eq!(
            normalize_lexical(Path::new("/a/b/../c")),
            PathBuf::from("/a/c")
        );
        assert_eq!(
            normalize_lexical(Path::new("/a/./b")),
            PathBuf::from("/a/b")
        );
        assert_eq!(normalize_lexical(Path::new("../x")), PathBuf::from("../x"));
        // `..` never escapes the filesystem root.
        assert_eq!(normalize_lexical(Path::new("/..")), PathBuf::from("/"));
        assert_eq!(
            normalize_lexical(Path::new("/a/b/../../..")),
            PathBuf::from("/")
        );
    }

    #[test]
    fn workspace_target_defaults_and_validates() {
        let cwd = Path::new("/work");
        assert_eq!(
            workspace_target(cwd, None).unwrap(),
            (
                PathBuf::from("/work/rig-workspace"),
                "rig-workspace".to_string()
            )
        );
        assert_eq!(
            workspace_target(cwd, Some("sub")).unwrap(),
            (PathBuf::from("/work/sub"), "sub".to_string())
        );
        assert!(workspace_target(cwd, Some("../evil")).is_err());
        assert!(workspace_target(cwd, Some("/etc")).is_err());
        assert!(workspace_target(cwd, Some("-x")).is_err());
    }
}
