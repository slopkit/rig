//! `rig workspace update` — refresh the workspace and its agent flake inputs.
//!
//! Owns the `nix flake update`/`nix flake lock` incantation so a consumer repo
//! (Agency) does not hand-roll Nix lock mechanics in CI. The workspace root
//! flake and every `agents/*/flake.nix` are updated; an input can be pinned to a
//! new ref with `--input <name> --ref <ref>`.

use std::path::{Path, PathBuf};

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::root::resolve_root;
use rig_nix::bin::resolve_nix;
use rig_nix::command;
use rig_nix::process::failure_detail;

/// Options for `rig workspace update`.
pub struct UpdateOpts<'a> {
    pub input: Option<&'a str>,
    pub reference: Option<&'a str>,
    pub no_agents: bool,
}

/// Run `rig workspace update`. Returns the process exit code.
pub fn run(cwd: &Path, opts: &UpdateOpts, out: &Output) -> i32 {
    match update(cwd, opts, out) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn update(cwd: &Path, opts: &UpdateOpts, out: &Output) -> Result<(), RigError> {
    if opts.reference.is_some() && opts.input.is_none() {
        return Err(RigError::new("--ref requires --input"));
    }
    let root = resolve_root(cwd);
    if !root.join("flake.nix").exists() {
        return Err(RigError::new(format!(
            "rig workspace update needs a flake.nix in '{}'",
            root.display()
        )));
    }

    let nix = resolve_nix()?;
    let mut flakes = vec![root.clone()];
    if !opts.no_agents {
        flakes.extend(nested_agent_flakes(&root));
    }

    for flake in flakes {
        if let Some(name) = opts.input {
            if !flake_declares_input(&flake, name) {
                out.human(&format!("skip {} (no '{name}' input)", flake.display()));
                continue;
            }
        }
        out.human(&format!("update {}", flake.display()));
        let argv = command::flake_update_argv(
            &nix,
            &command::FlakeUpdate {
                target: Some(flake.as_path()),
                input: opts.input,
                reference: opts.reference,
            },
        );
        let output = command::run(&argv, &command::cache_dir(), None)?;
        if !output.status.success() {
            return Err(RigError::new(format!(
                "nix flake update failed for '{}': {}",
                flake.display(),
                failure_detail(&output)
            )));
        }
    }
    Ok(())
}

/// `agents/<name>/flake.nix` directories, sorted by name.
fn nested_agent_flakes(root: &Path) -> Vec<PathBuf> {
    let agents = root.join("agents");
    let Ok(entries) = std::fs::read_dir(&agents) else {
        return Vec::new();
    };
    let mut flakes: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|dir| dir.join("flake.nix").is_file())
        .collect();
    flakes.sort();
    flakes
}

/// Whether the flake's lock declares `name` as an input. A flake with no lock
/// yet is treated as not declaring it (its first `flake update` creates one).
fn flake_declares_input(flake: &Path, name: &str) -> bool {
    let lock = flake.join("flake.lock");
    let Ok(text) = std::fs::read_to_string(lock) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    value
        .get("nodes")
        .and_then(|nodes| nodes.get(name))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nested_agent_flakes() {
        let dir = std::env::temp_dir().join(format!("rig-ws-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/a")).unwrap();
        std::fs::create_dir_all(dir.join("agents/b")).unwrap();
        std::fs::create_dir_all(dir.join("agents/skip")).unwrap();
        std::fs::write(dir.join("agents/a/flake.nix"), "{}").unwrap();
        std::fs::write(dir.join("agents/b/flake.nix"), "{}").unwrap();
        let flakes = nested_agent_flakes(&dir);
        assert_eq!(flakes, vec![dir.join("agents/a"), dir.join("agents/b")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_declared_input() {
        let dir = std::env::temp_dir().join(format!("rig-ws-input-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("flake.lock"),
            r#"{"nodes":{"kit":{"locked":{"rev":"abc"}},"root":{}}}"#,
        )
        .unwrap();
        assert!(flake_declares_input(&dir, "kit"));
        assert!(!flake_declares_input(&dir, "other"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
