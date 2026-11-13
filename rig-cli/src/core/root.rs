use std::path::{Path, PathBuf};

use super::env::env_first;
use super::error::RigError;

/// The directory the process was started in, or `.` when the kernel will not say.
///
/// Every command that resolves a workspace or reads a relative path starts here.
/// A CLI that cannot read its cwd should behave as if it were started in `.`, not
/// panic, so the fallback belongs in one place instead of at each call site.
pub fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// The workspace root for a command that runs against the checkout it was started
/// in.
pub fn workspace_root() -> PathBuf {
    resolve_root(&cwd())
}

pub fn is_workspace_root(dir: &Path) -> bool {
    match std::fs::read_to_string(dir.join("flake.nix")) {
        Ok(text) => crate::nix::source::flake_uses_workspace_api(&text),
        Err(_) => false,
    }
}

pub fn is_kit_root(dir: &Path) -> bool {
    is_workspace_root(dir)
        || (dir.join("layers").is_dir() && dir.join("agents").is_dir())
        || (dir.join(".git").exists() && dir.join("AGENTS.md").exists())
}

pub fn require_kit_root(root: &Path, command: &str) -> Result<(), RigError> {
    if is_kit_root(root) {
        return Ok(());
    }
    Err(RigError::new(format!(
        "{command} needs a rig workspace (flake.nix calls rig.lib.workspace, or agents/ + layers/, or RIG_ROOT). \
Create one with `rig new workspace`. Pulled images: rig agent list / rig layer list"
    )))
}

pub fn resolve_root_from(start: &Path, cwd: &Path) -> PathBuf {
    if let Some(root) = env_first(&["RIG_ROOT", "KIT_ROOT", "AGENTFILE_ROOT"]) {
        return PathBuf::from(root);
    }
    let mut dir = start.to_path_buf();
    for _ in 0..8 {
        if is_kit_root(&dir) {
            return dir;
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent.to_path_buf(),
            _ => break,
        }
    }
    cwd.to_path_buf()
}

pub fn resolve_root(cwd: &Path) -> PathBuf {
    if is_kit_root(cwd) {
        return cwd.to_path_buf();
    }
    resolve_root_from(cwd, cwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rig-root-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_workspace_by_flake_outputs() {
        let dir = tmp("ws");
        fs::write(
            dir.join("flake.nix"),
            "outputs = args: args.rig.lib.workspace args;\n",
        )
        .unwrap();
        assert!(is_workspace_root(&dir));
        // A comment mentioning the API must not count.
        fs::write(dir.join("flake.nix"), "# rig.lib.workspace\n{}").unwrap();
        assert!(!is_workspace_root(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_empty_workspace_template() {
        // Exact template written by `rig new workspace`
        // (rig/src/lib/workspace.ts EMPTY_WORKSPACE_TEMPLATE); its strings
        // appear before the `args.rig.lib.workspace` marker.
        let dir = tmp("template");
        fs::write(
            dir.join("flake.nix"),
            "{\n  description = \"rig workspace\";\n  inputs.rig.url = \"git+https://gitlab.techtailors.net/slopkit/rig?ref=main\";\n  inputs.nixpkgs.follows = \"rig/nixpkgs\";\n  outputs = args: args.rig.lib.workspace args;\n}\n",
        )
        .unwrap();
        assert!(is_workspace_root(&dir));
        assert!(is_kit_root(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn walks_up_at_most_eight_levels() {
        // The devenv shell exports RIG_ROOT; clear it so the walk is exercised,
        // then restore each variable so this test does not leak into others.
        let keys = ["RIG_ROOT", "KIT_ROOT", "AGENTFILE_ROOT"];
        let saved: Vec<Option<String>> = keys.iter().map(|key| std::env::var(key).ok()).collect();
        for key in keys {
            std::env::remove_var(key);
        }
        let dir = tmp("walk");
        fs::create_dir_all(dir.join("agents")).unwrap();
        fs::create_dir_all(dir.join("layers")).unwrap();
        let deep = dir.join("a/b/c/d/e/f/g/h/i");
        fs::create_dir_all(&deep).unwrap();
        // depth i->h->...->a is 9 levels up, beyond the limit of 8.
        assert_eq!(resolve_root_from(&deep, &deep), deep);
        assert_eq!(resolve_root_from(&dir.join("a"), &dir.join("a")), dir);
        let _ = fs::remove_dir_all(&dir);
        for (key, value) in keys.iter().zip(saved) {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }

    #[test]
    fn require_kit_root_message_matches() {
        let dir = tmp("req");
        let err = require_kit_root(&dir, "rig list-layers").unwrap_err();
        assert!(err.message.contains("needs a rig workspace"));
        assert!(err.message.contains("rig new workspace"));
        let _ = fs::remove_dir_all(&dir);
    }
}
