//! `nix build` wrappers: materialize an agent into `<root>/.agent`, and print
//! an out path for publish. All argv is built by pure functions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde::Deserialize;

use crate::bin::resolve_nix;
use crate::command;
use crate::eval::nix_string;
use crate::process::failure_detail;
use crate::system::{host_nix_system, NixSystem};
use crate::Error;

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
    let mut argv = command::prefix(nix);
    argv.push("build".to_string());
    argv.push("--no-update-lock-file".to_string());
    argv.push("--no-write-lock-file".to_string());
    argv.push(installable.to_string());
    argv.push("-o".to_string());
    argv.push(out_dir.to_string_lossy().into_owned());
    argv
}

/// The exact `nix build --print-out-paths` argv.
pub fn build_out_path_argv(nix: &Path, installable: &str) -> Vec<String> {
    let mut argv = command::prefix(nix);
    argv.push("build".to_string());
    argv.push(installable.to_string());
    argv.push("--print-out-paths".to_string());
    argv.push("--no-link".to_string());
    argv
}

/// Build `installable` in `root` and return the first printed out path.
pub fn build_out_path(root: &Path, installable: &str) -> Result<String, Error> {
    let nix = resolve_nix()?;
    let argv = build_out_path_argv(&nix, installable);
    let output = run_command(&argv, Some(root))?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix build {installable} failed: {}",
            failure_detail(&output)
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let out = stdout.split_whitespace().next().unwrap_or("");
    if out.is_empty() {
        return Err(Error::new(format!(
            "nix build {installable} produced no output"
        )));
    }
    Ok(out.to_string())
}

/// A package's derivation and default output, as Nix evaluated them.
#[derive(Debug, Clone, Deserialize)]
struct EvaluatedPackage {
    drv: String,
    out: String,
}

/// The attribute set [`flake_installable`] picks package attrs from.
fn package_set_installable(root: &str, target: NixSystem, build_host: NixSystem) -> String {
    if target == build_host {
        format!("{root}#packages.{}", target.as_str())
    } else {
        format!("{root}#cross.{}", target.as_str())
    }
}

/// The exact argv that evaluates `attrs` of one package set in one go.
fn eval_packages_argv(nix: &Path, installable: &str, attrs: &[String]) -> Vec<String> {
    let picked: String = attrs
        .iter()
        .map(|attr| {
            let name = nix_string(attr);
            format!("{name} = pick packages.{name}; ")
        })
        .collect();
    let mut argv = command::prefix(nix);
    argv.push("eval".to_string());
    argv.push("--json".to_string());
    argv.push("--no-update-lock-file".to_string());
    argv.push("--no-write-lock-file".to_string());
    argv.push("--apply".to_string());
    argv.push(format!(
        "packages: let pick = package: {{ drv = package.drvPath; out = package.outPath; }}; in {{ {picked}}}"
    ));
    argv.push(installable.to_string());
    argv
}

/// The exact argv that builds already evaluated derivations.
fn build_derivations_argv<'a>(nix: &Path, drvs: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut argv = command::prefix(nix);
    argv.push("build".to_string());
    argv.push("--no-link".to_string());
    argv.push("--keep-going".to_string());
    argv.extend(drvs.into_iter().map(|drv| format!("{drv}^*")));
    argv
}

/// Build many package attrs of the workspace at `root` and return each one's
/// out path.
///
/// Evaluating the workspace is the slow part of a build that is already in the
/// store, and a workspace whose lock file changed has no evaluation cache, so
/// one `nix build` per attr pays for it every time. This evaluates once and
/// builds the derivations together. An attr that does not evaluate fails the
/// call; a derivation that does not build fails only its own entry.
pub fn build_out_paths(
    root: &Path,
    attrs: &[String],
    system: NixSystem,
) -> Result<BTreeMap<String, Result<String, Error>>, Error> {
    if attrs.is_empty() {
        return Ok(BTreeMap::new());
    }
    let nix = resolve_nix()?;
    let host = host_nix_system().unwrap_or(system);
    let installable = package_set_installable(&root.to_string_lossy(), system, host);
    let output = run_command(&eval_packages_argv(&nix, &installable, attrs), Some(root))?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix eval {installable} failed: {}",
            failure_detail(&output)
        )));
    }
    let packages: BTreeMap<String, EvaluatedPackage> = serde_json::from_slice(&output.stdout)
        .map_err(|e| {
            Error::new(format!(
                "nix eval {installable} returned unexpected JSON: {e}"
            ))
        })?;
    let drvs = packages.values().map(|package| package.drv.as_str());
    let output = run_command(&build_derivations_argv(&nix, drvs), Some(root))?;
    let failure = (!output.status.success()).then(|| failure_detail(&output));
    Ok(packages
        .into_iter()
        .map(|(attr, package)| {
            let built = if Path::new(&package.out).exists() {
                Ok(package.out)
            } else {
                Err(Error::new(format!(
                    "nix build {attr} failed: {}",
                    failure.as_deref().unwrap_or("it produced no output")
                )))
            };
            (attr, built)
        })
        .collect())
}

/// Materialize agent `agent` into `<root>/.agent` and read its compose metadata.
pub fn materialize(
    root: &Path,
    agent: &str,
    system: NixSystem,
) -> Result<MaterializeResult, Error> {
    let installable = flake_installable(".", &format!("agents-{agent}"), system);
    let out_dir = root.join(".agent");
    if out_dir.exists() {
        std::fs::remove_dir_all(&out_dir)
            .map_err(|e| Error::new(format!("failed to remove {}: {e}", out_dir.display())))?;
    }
    let nix = resolve_nix()?;
    let argv = materialize_argv(&nix, &installable, &out_dir);
    let output = run_command(&argv, Some(root))?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "nix build {installable} failed: {}",
            failure_detail(&output)
        )));
    }
    let compose_path = out_dir.join("compose.json");
    if !compose_path.exists() {
        return Err(Error::new(format!(
            "nix build {installable} -o {} produced no output",
            out_dir.display()
        )));
    }
    let store_path = std::fs::canonicalize(&out_dir)
        .map_err(|e| Error::new(format!("failed to resolve {}: {e}", out_dir.display())))?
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

fn read_compose(path: &Path) -> Result<Compose, Error> {
    let bytes = std::fs::read(path)
        .map_err(|e| Error::new(format!("failed to read {}: {e}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| Error::new(format!("invalid compose.json at {}: {e}", path.display())))
}

/// Every regular file under `dir`, as sorted `/`-joined relative paths.
fn collect_files(dir: &Path) -> Result<Vec<String>, Error> {
    let mut files = Vec::new();
    walk_files(dir, dir, &mut files)?;
    files.sort();
    Ok(files)
}

fn walk_files(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), Error> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| Error::new(format!("failed to read {}: {e}", dir.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| Error::new(format!("failed to read {}: {e}", dir.display())))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| Error::new(format!("failed to stat {}: {e}", path.display())))?;
        if file_type.is_dir() {
            walk_files(root, &path, files)?;
        } else {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            files.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn run_command(argv: &[String], cwd: Option<&Path>) -> Result<Output, Error> {
    command::run(argv, &command::cache_dir(), cwd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::{host_nix_system, parse_nix_system, NIX_SYSTEMS};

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
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    [
                        "build",
                        "--no-update-lock-file",
                        "--no-write-lock-file",
                        ".#agents-a",
                        "-o",
                        "/ws/.agent",
                    ]
                    .into_iter()
                    .map(String::from),
                );
                expected
            },
        );
    }

    #[test]
    fn package_set_follows_the_target() {
        let host = NixSystem::X86_64Linux;
        assert_eq!(
            package_set_installable("/ws", host, host),
            "/ws#packages.x86_64-linux"
        );
        assert_eq!(
            package_set_installable("/ws", NixSystem::Aarch64Darwin, host),
            "/ws#cross.aarch64-darwin"
        );
    }

    #[test]
    fn many_attrs_are_one_evaluation_and_one_build() {
        let nix = Path::new("/nix/bin/nix");
        let argv = eval_packages_argv(
            nix,
            "/ws#packages.x86_64-linux",
            &["agents-a".to_string(), "agents-a-root".to_string()],
        );
        assert_eq!(
            argv.iter().rev().take(3).rev().collect::<Vec<_>>(),
            [
                "--apply",
                "packages: let pick = package: { drv = package.drvPath; out = package.outPath; }; in { \"agents-a\" = pick packages.\"agents-a\"; \"agents-a-root\" = pick packages.\"agents-a-root\"; }",
                "/ws#packages.x86_64-linux",
            ]
        );
        let argv = build_derivations_argv(nix, ["/nix/store/a.drv", "/nix/store/b.drv"]);
        assert_eq!(
            argv.iter().rev().take(4).rev().collect::<Vec<_>>(),
            [
                "--no-link",
                "--keep-going",
                "/nix/store/a.drv^*",
                "/nix/store/b.drv^*",
            ]
        );
    }

    #[test]
    fn build_out_path_argv_matches_ts() {
        assert_eq!(
            build_out_path_argv(Path::new("/nix/bin/nix"), "/ws#agents-a-root"),
            {
                let mut expected = command::prefix(Path::new("/nix/bin/nix"));
                expected.extend(
                    [
                        "build",
                        "/ws#agents-a-root",
                        "--print-out-paths",
                        "--no-link",
                    ]
                    .into_iter()
                    .map(String::from),
                );
                expected
            },
        );
    }
}
