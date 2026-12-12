//! Locate the `nix` binary that `nix eval` / `nix build` shell out to.
//!
//! Order mirrors `rig/src/lib/nix-bin.ts` (minus installing nix-portable, which
//! is the installer's job): `NIX` env → `which nix` → `RIG_NIX_BIN` or
//! `$HOME/.local/bin/nix` → error pointing at the installer / `rig update`.

use std::path::{Path, PathBuf};

use crate::Error;

/// Resolve the Nix binary from the process environment and `PATH`.
pub fn resolve_nix() -> Result<PathBuf, Error> {
    resolve_nix_with(
        |key| std::env::var(key).ok().filter(|value| !value.is_empty()),
        which_on_path,
        |path| path.is_file(),
    )
}

/// Pure, injectable resolver so ordering is unit-testable without touching
/// `PATH` or the real filesystem.
fn resolve_nix_with(
    env: impl Fn(&str) -> Option<String>,
    which: impl Fn(&str) -> Option<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Result<PathBuf, Error> {
    if let Some(nix) = env("NIX") {
        return Ok(PathBuf::from(nix));
    }
    if let Some(found) = which("nix") {
        return Ok(found);
    }
    let local = env("RIG_NIX_BIN")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|home| Path::new(&home).join(".local/bin/nix")));
    if let Some(local) = local {
        if exists(&local) {
            return Ok(local);
        }
    }
    Err(Error::with_hint(
        "nix not found — install Nix and make sure it is on PATH",
        "run the SlopKit install script, or `rig update`",
    ))
}

/// Search `PATH` for an executable named `name`.
///
/// The CLI asks this to decide whether an editor or `bun` exists, and the
/// runtime asks it to find `bwrap` and a session command's host binary, so the
/// walk itself lives here and nowhere else.
pub fn which_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_env_before_path() {
        let env = |key: &str| match key {
            "NIX" => Some("/custom/nix".to_string()),
            "PATH" => None,
            _ => None,
        };
        let which = |_: &str| Some(PathBuf::from("/path/nix"));
        let exists = |_: &Path| true;
        assert_eq!(
            resolve_nix_with(env, which, exists).unwrap(),
            PathBuf::from("/custom/nix")
        );
    }

    #[test]
    fn falls_back_to_path_before_local_bin() {
        let env = |key: &str| match key {
            "HOME" => Some("/home/agent".to_string()),
            _ => None,
        };
        let which = |_: &str| Some(PathBuf::from("/path/nix"));
        let exists = |_: &Path| true;
        assert_eq!(
            resolve_nix_with(env, which, exists).unwrap(),
            PathBuf::from("/path/nix")
        );
    }

    #[test]
    fn uses_rig_nix_bin_when_it_exists() {
        let env = |key: &str| match key {
            "RIG_NIX_BIN" => Some("/opt/rig/nix".to_string()),
            _ => None,
        };
        let which = |_: &str| None;
        let exists = |path: &Path| path == Path::new("/opt/rig/nix");
        assert_eq!(
            resolve_nix_with(env, which, exists).unwrap(),
            PathBuf::from("/opt/rig/nix")
        );
    }

    #[test]
    fn uses_local_bin_when_present() {
        let env = |key: &str| match key {
            "HOME" => Some("/home/agent".to_string()),
            _ => None,
        };
        let which = |_: &str| None;
        let exists = |path: &Path| path == Path::new("/home/agent/.local/bin/nix");
        assert_eq!(
            resolve_nix_with(env, which, exists).unwrap(),
            PathBuf::from("/home/agent/.local/bin/nix")
        );
    }

    #[test]
    fn errors_with_install_hint_when_missing() {
        let env = |_: &str| None;
        let which = |_: &str| None;
        let exists = |_: &Path| false;
        let err = resolve_nix_with(env, which, exists).unwrap_err();
        assert_eq!(
            err.message,
            "nix not found — install Nix and make sure it is on PATH"
        );
        assert_eq!(
            err.hint.as_deref(),
            Some("run the SlopKit install script, or `rig update`")
        );
    }
}
