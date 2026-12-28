//! Locate agent/layer config for `rig publish <ref|path> [--path DIR]`.
//!
//! Port of `rig/src/lib/push-source.ts`. When a path is omitted the current
//! directory (then the workspace) is searched. Flake kind detection goes
//! through `rig_nix::source::flake_output_kind` (rnix) — never a text regex.

use std::path::{Path, PathBuf};

use crate::core::error::RigError;
use crate::core::image_ref::{parse_image_ref, ImageKind, ImageRef};
use crate::core::root::is_workspace_root;
use rig_nix::source::flake_output_kind;

/// A discovered agent/layer source tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSource {
    pub dir: PathBuf,
    pub kind: ImageKind,
    pub name: String,
}

/// A workspace is either a rig workspace flake or a directory with both
/// `agents/` and `layers/` (mirrors `isKitWorkspace` in the TS source).
fn is_kit_workspace(dir: &Path) -> bool {
    is_workspace_root(dir) || (dir.join("agents").is_dir() && dir.join("layers").is_dir())
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn read_text(path: &Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// `agents/<name>` / `layers/<name>` directly under a workspace root.
fn kind_from_workspace_path(kit_root: &Path, dir: &Path) -> Option<ImageKind> {
    let dir = absolute(dir);
    let rel = dir.strip_prefix(absolute(kit_root)).ok()?;
    let mut parts = rel.components();
    let first = parts.next()?.as_os_str().to_str()?;
    let second = parts.next()?;
    if second.as_os_str().is_empty() {
        return None;
    }
    match first {
        "agents" => Some(ImageKind::Agent),
        "layers" => Some(ImageKind::Layer),
        _ => None,
    }
}

/// Inspect one directory for flake/`default.nix` agent or layer config.
pub fn inspect_push_dir(dir: &Path, kit_root: &Path) -> Option<PushSource> {
    if !dir.is_dir() {
        return None;
    }
    if is_kit_workspace(dir) {
        return None;
    }

    let flake = read_text(&dir.join("flake.nix"));
    let default_nix = read_text(&dir.join("default.nix"));

    let mut kind = kind_from_workspace_path(kit_root, dir);
    if kind.is_none() {
        if let Some(text) = &flake {
            kind = flake_output_kind(text).and_then(ImageKind::from_name);
        }
    }
    if kind.is_none() && default_nix.is_some() {
        kind = Some(ImageKind::Layer);
    }
    let kind = kind?;
    let name = dir.file_name()?.to_string_lossy().into_owned();
    Some(PushSource {
        dir: absolute(dir),
        kind,
        name,
    })
}

fn lookup_in_workspace(
    kit_root: &Path,
    image_name: &str,
    kind_hint: Option<ImageKind>,
) -> Option<PushSource> {
    let agent_dir = kit_root.join("agents").join(image_name);
    let layer_dir = kit_root.join("layers").join(image_name);
    match kind_hint {
        Some(ImageKind::Layer) => inspect_push_dir(&layer_dir, kit_root),
        Some(ImageKind::Agent) => inspect_push_dir(&agent_dir, kit_root),
        None => inspect_push_dir(&agent_dir, kit_root)
            .or_else(|| inspect_push_dir(&layer_dir, kit_root)),
    }
}

fn find_config_up(from: &Path, kit_root: &Path) -> Option<PushSource> {
    let stop = absolute(kit_root);
    let mut dir = absolute(from);
    for _ in 0..10 {
        if let Some(found) = inspect_push_dir(&dir, kit_root) {
            return Some(found);
        }
        if dir == stop {
            break;
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent.to_path_buf(),
            _ => break,
        }
    }
    None
}

/// Resolve the source tree for `rig publish`, mirroring `findPushSource`.
pub fn find_push_source(
    cwd: &Path,
    path: Option<&str>,
    image_name: &str,
    kit_root: &Path,
    kind_hint: Option<ImageKind>,
) -> Result<PushSource, RigError> {
    let search = match path {
        Some(path) => absolute(&cwd.join(path)),
        None => absolute(cwd),
    };

    if path.is_some() {
        return inspect_push_dir(&search, kit_root).ok_or_else(|| {
            RigError::new(format!(
                "no agent or layer config in '{}' — expected a flake with an agent or layer output",
                search.display()
            ))
        });
    }

    if is_kit_workspace(&search) {
        if let Some(found) = lookup_in_workspace(&search, image_name, kind_hint) {
            return Ok(found);
        }
        return Err(RigError::new(format!(
            "no agent config for '{image_name}' — looked in {} and {}",
            search.join("agents").join(image_name).display(),
            search.join("layers").join(image_name).display()
        )));
    }

    if let Some(found) = find_config_up(&search, kit_root) {
        return Ok(found);
    }

    if is_kit_workspace(kit_root) {
        if let Some(found) = lookup_in_workspace(kit_root, image_name, kind_hint) {
            return Ok(found);
        }
    }

    Err(RigError::new(format!(
        "no agent config for '{image_name}' in '{}' — pass a path to the agent or layer directory",
        search.display()
    )))
}

fn kind_hint_from_dest(dest: &str) -> Option<ImageKind> {
    if dest.contains("/agents/") {
        Some(ImageKind::Agent)
    } else if dest.contains("/layers/") {
        Some(ImageKind::Layer)
    } else {
        None
    }
}

/// Resolve `rig publish <image> [--path DIR]` to a canonical image ref.
pub fn resolve_push_image(
    dest: &str,
    path: Option<&str>,
    cwd: &Path,
    kit_root: &Path,
) -> Result<ImageRef, RigError> {
    let hint = kind_hint_from_dest(dest);
    let parsed = parse_image_ref(dest, None, hint.unwrap_or(ImageKind::Agent))?;
    let source = find_push_source(cwd, path, &parsed.name, kit_root, hint)?;
    let reference = parse_image_ref(dest, None, source.kind)?;
    if reference.name != source.name {
        return Err(RigError::new(format!(
            "push source '{}' does not match image name '{}' ({dest})",
            source.name, reference.name
        )));
    }
    Ok(reference)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rig-push-source-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, body: &str) {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, body).unwrap();
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detects_flake_output_kind_with_rnix() {
        let tmp = Temp::new("kind");
        tmp.write(
            "flake.nix",
            "outputs = { self, ... }: { agent = { name = \"a\"; }; };\n",
        );
        let found = inspect_push_dir(tmp.path(), tmp.path()).unwrap();
        assert_eq!(found.kind, ImageKind::Agent);
        assert_eq!(
            found.name,
            tmp.path().file_name().unwrap().to_string_lossy()
        );
    }

    #[test]
    fn default_nix_without_flake_is_a_layer() {
        let tmp = Temp::new("default");
        tmp.write("default.nix", "{ ... }: { description = \"x\"; }\n");
        let found = inspect_push_dir(tmp.path(), tmp.path()).unwrap();
        assert_eq!(found.kind, ImageKind::Layer);
    }

    #[test]
    fn explicit_path_wins() {
        let tmp = Temp::new("explicit");
        tmp.write("pkg/default.nix", "{ ... }: { }\n");
        let source =
            find_push_source(tmp.path(), Some("pkg"), "ignored", tmp.path(), None).unwrap();
        assert_eq!(source.name, "pkg");
        let err = find_push_source(tmp.path(), Some("ghost"), "x", tmp.path(), None).unwrap_err();
        assert!(err.message.starts_with("no agent or layer config in '"));
    }

    #[test]
    fn workspace_lookup_uses_kind_hint_and_dirs() {
        let tmp = Temp::new("workspace");
        tmp.write("flake.nix", "outputs = args: args;\n");
        tmp.write("layers/git/default.nix", "{ ... }: { }\n");
        tmp.write("agents/dev/agent.nix", "{ ... }: { }\n");
        let found =
            find_push_source(tmp.path(), None, "git", tmp.path(), Some(ImageKind::Layer)).unwrap();
        assert_eq!(found.kind, ImageKind::Layer);
        assert_eq!(found.name, "git");

        let err = find_push_source(tmp.path(), None, "ghost", tmp.path(), None).unwrap_err();
        assert!(err.message.contains("no agent config for 'ghost'"));
    }

    #[test]
    fn resolve_push_image_checks_name_match() {
        let tmp = Temp::new("resolve");
        tmp.write("layers/git/default.nix", "{ ... }: { }\n");
        let reference = resolve_push_image(
            "repo.slopkit.dev/layers/git/tags/latest",
            Some("layers/git"),
            tmp.path(),
            tmp.path(),
        )
        .unwrap();
        assert_eq!(reference.kind, ImageKind::Layer);
        assert_eq!(reference.name, "git");

        let err = resolve_push_image(
            "repo.slopkit.dev/layers/other/tags/latest",
            Some("layers/git"),
            tmp.path(),
            tmp.path(),
        )
        .unwrap_err();
        assert!(err.message.contains("does not match image name"));
    }
}
