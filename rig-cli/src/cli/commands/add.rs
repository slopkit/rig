//! `rig layer add <ref>`.
//!
//! Port of `addLayer` in `rig/src/lib/add-layer.ts`: require a workspace
//! `flake.nix`, pull the published layer, require its flake archive, realize
//! and record it, declare the flake input with `nix::source::declare_flake_input`,
//! then lock it with `nix flake update`. Restores `flake.nix`/`flake.lock` when
//! the update fails.

use std::path::Path;
use std::process::{Command, Output as ProcessOutput};

use crate::core::error::RigError;
use crate::core::nix_system::host_nix_system;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::nix::bin::resolve_nix;
use crate::nix::source::declare_flake_input;
use crate::registry::local_images::{open_rig_db, record_pulled_image, PulledImage};
use crate::registry::pull::{
    find_kit_config, load_kit_config, pull_layer_image, realize_pulled_image,
};

/// Run `rig layer add`. Returns the process exit code.
pub fn run(cwd: &Path, reference: &str, out: &Output) -> i32 {
    match add(cwd, reference, out) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn add(cwd: &Path, reference: &str, out: &Output) -> Result<(), RigError> {
    let workspace = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let workspace_flake = workspace.join("flake.nix");
    if !workspace_flake.exists() {
        return Err(RigError::new(format!(
            "rig add requires a workspace flake.nix in '{}'",
            workspace.display()
        )));
    }

    let config_path = find_kit_config(&workspace).unwrap_or_else(|| workspace.join("rig.toml"));
    let cfg = load_kit_config(&config_path)?;

    let system = host_nix_system()?;
    let result = pull_layer_image(reference, &cfg, system)?;
    let Some(flake) = result.card.flake.clone() else {
        return Err(RigError::new(format!(
            "layer '{}' has no flake archive; rig pull still works for run",
            result.card.name
        )));
    };

    let paths = Paths::from_env();
    realize_pulled_image(&result, &paths.data_dir().join("store"))?;
    let mut db = open_rig_db(paths.data_dir())?;
    record_pulled_image(
        &mut db,
        &PulledImage {
            image: result.image.clone(),
            card: result.card.clone(),
            store_path: result.store_path.clone(),
            materialize_store_path: result.materialize_store_path.clone(),
        },
    )?;
    drop(db);

    let workspace_lock = workspace.join("flake.lock");
    let original_flake = std::fs::read_to_string(&workspace_flake)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", workspace_flake.display())))?;
    let original_lock = std::fs::read(&workspace_lock).ok();

    let updated = declare_flake_input(&original_flake, &result.card.name, &flake.url)?;
    std::fs::write(&workspace_flake, &updated)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", workspace_flake.display())))?;

    let outcome = run_flake_update(&workspace, &result.card.name);
    if let Err(err) = outcome {
        restore_workspace(
            &workspace_flake,
            &workspace_lock,
            &original_flake,
            original_lock,
        );
        return Err(err);
    }

    out.human(&format!("added layer {} → {}", result.card.name, flake.url));
    Ok(())
}

/// Lock one input. Any failure leaves the caller to restore the workspace.
fn run_flake_update(workspace: &Path, name: &str) -> Result<(), RigError> {
    let nix = resolve_nix()?;
    let argv = flake_update_argv(&nix, name);
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(workspace)
        .output()
        .map_err(|e| RigError::new(format!("failed to run nix: {e}")))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "could not add layer '{name}': {}",
            nix_failure_detail(&output)
        )));
    }
    Ok(())
}

/// Restore the saved `flake.nix` and `flake.lock` after a failed update.
fn restore_workspace(
    flake: &Path,
    lock: &Path,
    original_flake: &str,
    original_lock: Option<Vec<u8>>,
) {
    let _ = std::fs::write(flake, original_flake);
    match original_lock {
        Some(bytes) => {
            let _ = std::fs::write(lock, bytes);
        }
        None => {
            let _ = std::fs::remove_file(lock);
        }
    }
}

/// The exact `nix flake update <name>` argv.
pub fn flake_update_argv(nix: &Path, name: &str) -> Vec<String> {
    vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command".to_string(),
        "--extra-experimental-features".to_string(),
        "flakes".to_string(),
        "flake".to_string(),
        "update".to_string(),
        name.to_string(),
    ]
}

fn nix_failure_detail(output: &ProcessOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = [stderr.trim(), stdout.trim()]
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if detail.is_empty() {
        format!("exit {}", output.status.code().unwrap_or(-1))
    } else {
        detail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flake_update_argv_matches_ts() {
        assert_eq!(
            flake_update_argv(Path::new("/nix/bin/nix"), "gitlab"),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "update",
                "gitlab",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
    }
}
