//! `rig agent build <agent>`.
//!
//! Port of the `build` case in `rig/src/index.ts`: evaluate the agent from the
//! workspace catalog, materialize `.#agents-<name>` into `.agent/`, print the
//! summary lines, then optionally check a harness's generated files.

use std::path::Path;
use std::time::Instant;

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::root::require_kit_root;
use rig_core::analytics::event::{AnalyticsErrorCategory, AnalyticsResult};
use rig_core::analytics::lifecycle::{self, BuildCompleted};
use rig_core::analytics::sanitize::sanitize_agent_ref;
use rig_nix::build::{build_out_path, flake_installable, materialize};
use rig_nix::eval::eval_agent;
use rig_nix::system::{host_nix_system, parse_nix_system};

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

    let started = Instant::now();
    let evaluated = match eval_agent(root, agent) {
        Ok(evaluated) => evaluated,
        Err(err) => {
            let err = RigError::from(err);
            emit_build(agent, AnalyticsResult::Failure, Some(&err), started);
            return Err(err);
        }
    };
    out.human(&format!(
        "build {}: {} (flake .#agents-{})",
        evaluated.name,
        evaluated.compose.join(" → "),
        evaluated.name
    ));

    let mat = match materialize(root, &evaluated.name, system) {
        Ok(mat) => mat,
        Err(err) => {
            let err = RigError::from(err);
            emit_build(
                &evaluated.name,
                AnalyticsResult::Failure,
                Some(&err),
                started,
            );
            return Err(err);
        }
    };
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

    // The session root is what the runtime binds at `/`; build it too so a
    // plain `rig agent build` validates the whole image (the CI dry-run).
    let root_installable = flake_installable(
        root.to_string_lossy().as_ref(),
        &format!("agents-{}-root", evaluated.name),
        system,
    );
    match build_out_path(root, &root_installable) {
        Ok(store_path) => out.human(&format!("  session root → {store_path} via nix build")),
        Err(err) => {
            let err = RigError::from(err);
            emit_build(
                &evaluated.name,
                AnalyticsResult::Failure,
                Some(&err),
                started,
            );
            return Err(err);
        }
    }

    if let Some(harness) = harness {
        check_harness(harness, &mat.out_dir, out)?;
    }
    emit_build(&evaluated.name, AnalyticsResult::Success, None, started);
    Ok(())
}

fn emit_build(name: &str, result: AnalyticsResult, error: Option<&RigError>, started: Instant) {
    let Some((name, tag)) = sanitize_agent_ref(&format!("{name}@latest")) else {
        return;
    };
    lifecycle::record_build(BuildCompleted {
        name,
        tag,
        result,
        error_category: match error {
            Some(error) => lifecycle::error_category_for(error),
            None => AnalyticsErrorCategory::None,
        },
        duration_ms: lifecycle::elapsed_ms(started),
    });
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
