//! `rig agent build <agent>`.
//!
//! Port of the `build` case in `rig/src/index.ts`: evaluate the agent from the
//! workspace catalog, materialize `.#agents-<name>` into `.agent/`, print the
//! summary lines, then optionally check a harness's generated files.

use std::path::Path;

use crate::core::error::RigError;
use crate::core::nix_system::{host_nix_system, parse_nix_system};
use crate::core::output::Output;
use crate::core::root::require_kit_root;
use crate::nix::build::materialize;
use crate::nix::eval::eval_agent;

/// Run `rig agent build`. Returns the process exit code.
pub fn run(
    root: &Path,
    agent: &str,
    harness: Option<&str>,
    system: Option<&str>,
    out: &Output,
) -> i32 {
    match build(root, agent, harness, system, out) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn build(
    root: &Path,
    agent: &str,
    harness: Option<&str>,
    system: Option<&str>,
    out: &Output,
) -> Result<(), RigError> {
    require_kit_root(root, "rig build")?;

    if let Some(harness) = harness {
        if harness != "opencode" && harness != "claude" {
            return Err(RigError::new(format!(
                "unknown harness '{harness}' (supported: opencode, claude)"
            )));
        }
    }

    let system = match system {
        Some(raw) => parse_nix_system(raw)?,
        None => host_nix_system()?,
    };

    let evaluated = eval_agent(root, agent)?;
    out.human(&format!(
        "build {}: {} (flake .#agents-{})",
        evaluated.name,
        evaluated.compose.join(" → "),
        evaluated.name
    ));

    let mat = materialize(root, &evaluated.name, system)?;
    if !mat.errors.is_empty() {
        eprintln!("materialize errors:");
        for error in &mat.errors {
            eprintln!("  {error}");
        }
        return Err(RigError::new("materialize failed"));
    }
    out.human(&format!(
        "  materialized → {} → {} (files={} skills={} mcp={}) via nix build",
        mat.out_dir.display(),
        mat.store_path,
        mat.files.len(),
        mat.skills.len(),
        mat.mcp_servers.len()
    ));

    if let Some(harness) = harness {
        check_harness(harness, &mat.out_dir, out)?;
    }
    Ok(())
}

/// Check that `harness` produced its expected file under the materialized dir.
fn check_harness(harness: &str, out_dir: &Path, out: &Output) -> Result<(), RigError> {
    match harness {
        "opencode" => {
            let path = out_dir
                .join("harness")
                .join("opencode")
                .join("opencode-kit-hooks.js");
            if !path.exists() {
                return Err(RigError::new(format!(
                    "expected OpenCode hooks at {}",
                    path.display()
                )));
            }
            out.human(&format!("  OpenCode hooks → {}", path.display()));
        }
        "claude" => {
            let path = out_dir.join(".claude").join("settings.json");
            if !path.exists() {
                return Err(RigError::new(format!(
                    "expected Claude settings at {}",
                    path.display()
                )));
            }
            out.human(&format!("  Claude settings → {}", path.display()));
        }
        other => {
            return Err(RigError::new(format!(
                "unknown harness '{other}' (supported: opencode, claude)"
            )));
        }
    }
    Ok(())
}
