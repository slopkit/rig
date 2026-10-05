//! `rig workspace update` — refresh the workspace and its agent flake inputs.
//!
//! Owns the `nix flake update`/`nix flake lock` incantation so a consumer repo
//! (Agency) does not hand-roll Nix lock mechanics in CI. The workspace root
//! flake and every `agents/*/flake.nix` are updated; an input can be pinned to a
//! new ref with `--input <name> --ref <ref>`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::root::resolve_root;
use crate::nix::bin::resolve_nix;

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
        let argv = flake_update_argv(&nix, &flake, opts.input, opts.reference);
        let output = Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .map_err(|e| RigError::new(format!("cannot run nix: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(RigError::new(format!(
                "nix flake update failed for '{}': {}",
                flake.display(),
                [stderr.trim(), stdout.trim()]
                    .iter()
                    .find(|part| !part.is_empty())
                    .copied()
                    .unwrap_or("(no output)")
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

/// The `nix flake update|lock` argv for one flake.
fn flake_update_argv(
    nix: &Path,
    flake: &Path,
    input: Option<&str>,
    reference: Option<&str>,
) -> Vec<String> {
    let mut argv = vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command".to_string(),
        "--extra-experimental-features".to_string(),
        "flakes".to_string(),
        "flake".to_string(),
    ];
    match input {
        None => {
            argv.push("update".to_string());
            argv.push(flake.to_string_lossy().into_owned());
        }
        Some(name) => {
            argv.push("lock".to_string());
            argv.push(flake.to_string_lossy().into_owned());
            if let Some(reference) = reference {
                argv.push("--override-input".to_string());
                argv.push(name.to_string());
                argv.push(reference.to_string());
            }
            argv.push("--update-input".to_string());
            argv.push(name.to_string());
        }
    }
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_all_inputs_argv() {
        assert_eq!(
            flake_update_argv(Path::new("/nix/bin/nix"), Path::new("/w"), None, None),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "update",
                "/w",
            ]
        );
    }

    #[test]
    fn update_one_input_argv() {
        assert_eq!(
            flake_update_argv(
                Path::new("/nix/bin/nix"),
                Path::new("/w/agents/x"),
                Some("kit"),
                Some("git+https://example/rig?ref=main"),
            ),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "lock",
                "/w/agents/x",
                "--override-input",
                "kit",
                "git+https://example/rig?ref=main",
                "--update-input",
                "kit",
            ]
        );
    }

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
