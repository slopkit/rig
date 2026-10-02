use std::path::{Path, PathBuf};

use super::env::env_first;
use super::error::RigError;

/// True when `flake.nix` uses the rig workspace API (`rig.lib.workspace`).
///
/// Uses the `rnix` Nix parser (a real lexer/parser, not hand-rolled text
/// munging): walk the token stream, drop trivia (comments/whitespace), and look
/// for the `rig . lib . workspace` select. A mention inside a comment or a
/// string does not count, because comments are trivia and string contents are a
/// single `TOKEN_STRING_CONTENT` token.
fn flake_uses_workspace_api(text: &str) -> bool {
    let significant: Vec<&str> = rnix::tokenize(text)
        .filter(|(kind, _)| !kind.is_trivia())
        .map(|(_, text)| text)
        .collect();
    significant
        .windows(5)
        .any(|window| window == ["rig", ".", "lib", ".", "workspace"])
}

pub fn is_workspace_root(dir: &Path) -> bool {
    match std::fs::read_to_string(dir.join("flake.nix")) {
        Ok(text) => flake_uses_workspace_api(&text),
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
    fn marker_inside_strings_does_not_count_but_code_does() {
        assert!(!flake_uses_workspace_api("x = \"rig.lib.workspace\";"));
        assert!(flake_uses_workspace_api(
            "outputs = a: a.rig.lib.workspace a;"
        ));
        assert!(flake_uses_workspace_api(
            "outputs = a: a.rig . lib . workspace a;"
        ));
    }

    #[test]
    fn walks_up_at_most_eight_levels() {
        // The devenv shell exports RIG_ROOT; clear it so the walk is exercised.
        for key in ["RIG_ROOT", "KIT_ROOT", "AGENTFILE_ROOT"] {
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
