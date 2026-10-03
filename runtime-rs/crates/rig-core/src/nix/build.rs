//! `nix build` wrappers: materialize an agent into `<root>/.agent`, and print
//! an out path for publish. All argv is built by pure functions.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde::Deserialize;

use crate::core::error::RigError;
use crate::core::nix_system::{host_nix_system, NixSystem};
use crate::nix::bin::resolve_nix;

/// Result of materializing an agent.
#[derive(Debug, Clone, Default)]
pub struct MaterializeResult {
    pub out_dir: PathBuf,
    pub store_path: String,
    pub files: Vec<String>,
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub errors: Vec<String>,
}

/// Flake installable for a package attr. Native: `<root>#<attr>`; cross:
/// `<root>#cross.<system>.<attr>`. Compares `system` against the host.
pub fn flake_installable(root: &str, attr: &str, system: NixSystem) -> String {
    let host = host_nix_system().unwrap_or(system);
    flake_installable_for(root, attr, system, host)
}

/// Pure form of [`flake_installable`] with an explicit build host.
pub fn flake_installable_for(
    root: &str,
    attr: &str,
    target: NixSystem,
    build_host: NixSystem,
) -> String {
    if target == build_host {
        format!("{root}#{attr}")
    } else {
        format!("{root}#cross.{}.{attr}", target.as_str())
    }
}

/// The exact materialize argv.
pub fn materialize_argv(nix: &Path, installable: &str, out_dir: &Path) -> Vec<String> {
    vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command".to_string(),
        "--extra-experimental-features".to_string(),
        "flakes".to_string(),
        "build".to_string(),
        "--no-update-lock-file".to_string(),
        "--no-write-lock-file".to_string(),
        installable.to_string(),
        "-o".to_string(),
        out_dir.to_string_lossy().into_owned(),
    ]
}

/// The exact `nix build --print-out-paths` argv.
pub fn build_out_path_argv(nix: &Path, installable: &str) -> Vec<String> {
    vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command flakes".to_string(),
        "build".to_string(),
        installable.to_string(),
        "--print-out-paths".to_string(),
        "--no-link".to_string(),
    ]
}

/// Build `installable` in `root` and return the first printed out path.
pub fn build_out_path(root: &Path, installable: &str) -> Result<String, RigError> {
    let nix = resolve_nix()?;
    let argv = build_out_path_argv(&nix, installable);
    let output = run_command(&argv, Some(root))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "nix build {installable} failed: {}",
            nix_failure_detail(&output)
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let out = stdout.split_whitespace().next().unwrap_or("");
    if out.is_empty() {
        return Err(RigError::new(format!(
            "nix build {installable} produced no output"
        )));
    }
    Ok(out.to_string())
}

/// Materialize agent `agent` into `<root>/.agent` and read its compose metadata.
pub fn materialize(
    root: &Path,
    agent: &str,
    system: NixSystem,
) -> Result<MaterializeResult, RigError> {
    let installable = flake_installable(".", &format!("agents-{agent}"), system);
    let out_dir = root.join(".agent");
    if out_dir.exists() {
        std::fs::remove_dir_all(&out_dir)
            .map_err(|e| RigError::new(format!("failed to remove {}: {e}", out_dir.display())))?;
    }
    let nix = resolve_nix()?;
    let argv = materialize_argv(&nix, &installable, &out_dir);
    let output = run_command(&argv, Some(root))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "nix build {installable} failed: {}",
            nix_failure_detail(&output)
        )));
    }
    let compose_path = out_dir.join("compose.json");
    if !compose_path.exists() {
        return Err(RigError::new(format!(
            "nix build {installable} -o {} produced no output",
            out_dir.display()
        )));
    }
    let store_path = std::fs::canonicalize(&out_dir)
        .map_err(|e| RigError::new(format!("failed to resolve {}: {e}", out_dir.display())))?
        .to_string_lossy()
        .into_owned();
    let compose = read_compose(&compose_path)?;
    let files = collect_files(&out_dir)?;
    Ok(MaterializeResult {
        out_dir,
        store_path,
        files,
        skills: compose.skills,
        mcp_servers: compose.mcp_servers,
        errors: Vec::new(),
    })
}

/// The `compose.json` fields materialize exports to the CLI.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Compose {
    skills: Vec<String>,
    mcp_servers: Vec<String>,
}

fn read_compose(path: &Path) -> Result<Compose, RigError> {
    let bytes = std::fs::read(path)
        .map_err(|e| RigError::new(format!("failed to read {}: {e}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| RigError::new(format!("invalid compose.json at {}: {e}", path.display())))
}

/// Every regular file under `dir`, as sorted `/`-joined relative paths.
fn collect_files(dir: &Path) -> Result<Vec<String>, RigError> {
    let mut files = Vec::new();
    walk_files(dir, dir, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_files(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), RigError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| RigError::new(format!("failed to read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| RigError::new(format!("failed to read {}: {e}", dir.display())))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| RigError::new(format!("failed to stat {}: {e}", path.display())))?;
        if file_type.is_dir() {
            walk_files(root, &path, files)?;
        } else {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            files.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn run_command(argv: &[String], cwd: Option<&Path>) -> Result<Output, RigError> {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    crate::core::tls::apply_nix_tls(&mut command);
    command
        .output()
        .map_err(|e| RigError::new(format!("failed to run nix: {e}")))
}

fn nix_failure_detail(output: &Output) -> String {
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
    use crate::core::nix_system::{host_nix_system, parse_nix_system, NIX_SYSTEMS};

    fn other_system(host: NixSystem) -> NixSystem {
        NIX_SYSTEMS
            .iter()
            .map(|name| parse_nix_system(name).unwrap())
            .find(|system| *system != host)
            .unwrap()
    }

    #[test]
    fn flake_installable_native_when_target_is_host() {
        let host = host_nix_system().unwrap();
        assert_eq!(flake_installable(".", "agents-a", host), ".#agents-a");
    }

    #[test]
    fn flake_installable_cross_uses_cross_attrset() {
        let host = host_nix_system().unwrap();
        let target = other_system(host);
        assert_eq!(
            flake_installable(".", "agents-a", target),
            format!(".#cross.{}.agents-a", target)
        );
    }

    #[test]
    fn flake_installable_for_keeps_root() {
        assert_eq!(
            flake_installable_for(
                "/ws",
                "agents-a-root",
                NixSystem::X86_64Linux,
                NixSystem::X86_64Linux
            ),
            "/ws#agents-a-root"
        );
        assert_eq!(
            flake_installable_for(
                "/ws",
                "agents-a-root",
                NixSystem::Aarch64Darwin,
                NixSystem::X86_64Linux
            ),
            "/ws#cross.aarch64-darwin.agents-a-root"
        );
    }

    #[test]
    fn materialize_argv_matches_ts() {
        assert_eq!(
            materialize_argv(
                Path::new("/nix/bin/nix"),
                ".#agents-a",
                Path::new("/ws/.agent")
            ),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "build",
                "--no-update-lock-file",
                "--no-write-lock-file",
                ".#agents-a",
                "-o",
                "/ws/.agent",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn build_out_path_argv_matches_ts() {
        assert_eq!(
            build_out_path_argv(Path::new("/nix/bin/nix"), "/ws#agents-a-root"),
            vec![
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command flakes",
                "build",
                "/ws#agents-a-root",
                "--print-out-paths",
                "--no-link",
            ]
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>()
        );
    }
}
