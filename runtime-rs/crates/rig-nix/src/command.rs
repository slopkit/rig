//! The one place rig spells a nix command line.
//!
//! Thirteen call sites used to spell the experimental-feature sentence in three
//! shapes and eleven of them created the child themselves, so four inherited the
//! CA bundle rig hands nix and seven did not. Both lived next to the spawn, where
//! a new call is written by copying the nearest one.
//!
//! Three exports replace that:
//!
//! - [`prefix`] — the binary, then the feature flags, spelled once.
//! - [`local_prefix`] — the same for a local-only command, and the only way to
//!   ask for less (see below).
//! - [`run`] — the one spawn, which applies the TLS env before it starts.
//!
//! A call site appends its subcommand and its arguments to a prefix and hands the
//! result to [`run`]. Nothing else in the tree names a flag.
//!
//! # Why two tokens
//!
//! `--extra-experimental-features nix-command --extra-experimental-features
//! flakes`, not `--extra-experimental-features "nix-command flakes"`. Nix treats
//! them the same; two tokens keep the prefix a flat list that splices into any
//! argv and greps as one string.
//!
//! # The two commands that need less
//!
//! `path-info` against a local store root and `hash path` on a local path are
//! local-only: they read a store or hash a directory and have never needed the
//! flake machinery. They keep `--extra-experimental-features nix-command` alone,
//! through [`local_prefix`], so the narrower form is a decision a reader can find
//! rather than a flag list assembled at the call.
//!
//! # The TLS env has no opt-out
//!
//! Every child gets `NIX_SSL_CERT_FILE` and `SSL_CERT_FILE` pointing at the
//! bundle [`crate::tls`] writes under the caller's cache directory. That matters
//! for the three commands that fetch over the network (publish's prefetch, `rig
//! add`, `rig workspace update`); handing it to a local call changes nothing, and
//! a command that must run without it would state the reason here. None does.
//!
//! An operator's non-empty `NIX_SSL_CERT_FILE` wins and the child is left alone;
//! an empty one counts as unset. A bundle that cannot be written leaves the
//! variables unset and the child still starts, because a rig that cannot write
//! its cache must still run nix.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::tls;
use crate::Error;

/// The feature sentence, split so it splices into any argv.
const FEATURES: [&str; 4] = [
    "--extra-experimental-features",
    "nix-command",
    "--extra-experimental-features",
    "flakes",
];

/// The narrower sentence for the two local-only commands.
const LOCAL_FEATURES: [&str; 2] = ["--extra-experimental-features", "nix-command"];

/// The argv prefix every rig nix command starts with: the binary, then
/// [`FEATURES`].
pub fn prefix(nix: &Path) -> Vec<String> {
    prefixed(nix, &FEATURES)
}

/// The argv prefix for a local-only command: the binary, then [`LOCAL_FEATURES`].
pub fn local_prefix(nix: &Path) -> Vec<String> {
    prefixed(nix, &LOCAL_FEATURES)
}

fn prefixed(nix: &Path, features: &[&str]) -> Vec<String> {
    let mut argv = Vec::with_capacity(1 + features.len());
    argv.push(nix.to_string_lossy().into_owned());
    argv.extend(features.iter().map(|flag| flag.to_string()));
    argv
}

/// The cache directory the CA bundle is written under: `$RIG_CACHE_DIR` →
/// `$KIT_CACHE_DIR` → `$XDG_CACHE_HOME/rig` → `~/.cache/rig`.
///
/// Rig's own `Paths::from_env().cache_dir()` resolves to the same directory. A
/// caller that carries its own cache directory passes that instead: the bundle
/// write is keyed by the directory, so two directories in one process get one
/// bundle each.
pub fn cache_dir() -> PathBuf {
    tls::default_cache_dir()
}

/// A `nix` child for `argv`, with the TLS env applied. Nothing is started.
///
/// Separate from [`run`] so a caller that needs the child (to pipe to it, or to
/// read its environment in a test) can build it without spawning.
pub fn configure(argv: &[String], cache_dir: &Path) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    tls::apply_nix_tls(&mut command, cache_dir);
    command
}

/// Run `argv` with the TLS env applied, optionally in `cwd`, and return the
/// child's output. A failure to start nix is this crate's error; a non-zero exit
/// is the caller's to word, from [`crate::process::failure_detail`].
pub fn run(argv: &[String], cache_dir: &Path, cwd: Option<&Path>) -> Result<Output, Error> {
    let mut command = configure(argv, cache_dir);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    command
        .output()
        .map_err(|e| Error::new(format!("failed to run nix: {e}")))
}

/// Which `nix flake update`/`lock` line to build.
///
/// The CLI needs three shapes, all against the same binary:
///
/// - `flake update <input>` in a working directory (`target` is `None`, `input`
///   names it)
/// - `flake update --flake <flake-path>` (`target` is the flake, no input; a bare
///   argument is the name of an input)
/// - `flake lock <flake-path> [--override-input <input> <ref>] --update-input
///   <input>` (`target` and `input` are both set)
///
/// With neither set it is `flake update`, which refreshes every input of the flake
/// in the working directory.
#[derive(Debug, Clone, Copy, Default)]
pub struct FlakeUpdate<'a> {
    /// The flake directory to refresh; `None` uses the working directory.
    pub target: Option<&'a Path>,
    /// The one input to refresh; `None` refreshes every input.
    pub input: Option<&'a str>,
    /// Pin `input` to this ref. The third shape spells this `flake lock`.
    pub reference: Option<&'a str>,
}

/// The `nix flake update|lock` argv for [`FlakeUpdate`].
pub fn flake_update_argv(nix: &Path, update: &FlakeUpdate<'_>) -> Vec<String> {
    let mut argv = prefix(nix);
    argv.push("flake".to_string());
    match (update.target, update.input) {
        (None, None) => argv.push("update".to_string()),
        (None, Some(input)) => {
            argv.push("update".to_string());
            argv.push(input.to_string());
        }
        (Some(target), None) => {
            argv.push("update".to_string());
            argv.push("--flake".to_string());
            argv.push(target.to_string_lossy().into_owned());
        }
        (Some(target), Some(input)) => {
            argv.push("lock".to_string());
            argv.push(target.to_string_lossy().into_owned());
            if let Some(reference) = update.reference {
                argv.push("--override-input".to_string());
                argv.push(input.to_string());
                argv.push(reference.to_string());
            }
            argv.push("--update-input".to_string());
            argv.push(input.to_string());
        }
    }
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rig-nix-command-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prefix_is_the_binary_and_the_two_token_feature_sentence() {
        assert_eq!(
            prefix(Path::new("/nix/bin/nix")),
            s(&[
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
            ])
        );
    }

    #[test]
    fn local_prefix_asks_for_nix_command_only() {
        assert_eq!(
            local_prefix(Path::new("/nix/bin/nix")),
            s(&[
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
            ])
        );
    }

    #[test]
    fn flake_update_in_a_working_directory_names_the_input() {
        assert_eq!(
            flake_update_argv(
                Path::new("/nix/bin/nix"),
                &FlakeUpdate {
                    input: Some("gitlab"),
                    ..FlakeUpdate::default()
                }
            ),
            s(&[
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "update",
                "gitlab",
            ])
        );
    }

    #[test]
    fn flake_update_on_a_path_updates_every_input() {
        assert_eq!(
            flake_update_argv(
                Path::new("/nix/bin/nix"),
                &FlakeUpdate {
                    target: Some(Path::new("/w")),
                    ..FlakeUpdate::default()
                }
            ),
            s(&[
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "update",
                "--flake",
                "/w",
            ])
        );
    }

    #[test]
    fn flake_lock_on_a_path_overrides_one_input() {
        assert_eq!(
            flake_update_argv(
                Path::new("/nix/bin/nix"),
                &FlakeUpdate {
                    target: Some(Path::new("/w/agents/x")),
                    input: Some("kit"),
                    reference: Some("git+https://example/rig?ref=main"),
                }
            ),
            s(&[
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
            ])
        );
    }

    #[test]
    fn flake_lock_without_a_reference_still_updates_the_input() {
        assert_eq!(
            flake_update_argv(
                Path::new("/nix/bin/nix"),
                &FlakeUpdate {
                    target: Some(Path::new("/w")),
                    input: Some("kit"),
                    reference: None,
                }
            ),
            s(&[
                "/nix/bin/nix",
                "--extra-experimental-features",
                "nix-command",
                "--extra-experimental-features",
                "flakes",
                "flake",
                "lock",
                "/w",
                "--update-input",
                "kit",
            ])
        );
    }

    #[test]
    fn configure_carries_the_bundle_from_the_real_collection() {
        let dir = temp_dir("wiring");
        let argv = prefix(Path::new("/nix/bin/nix"));
        let command = configure(&argv, &dir);
        let env = |key: &str| {
            command
                .get_envs()
                .find(|(name, _)| *name == std::ffi::OsStr::new(key))
                .and_then(|(_, value)| value)
                .map(PathBuf::from)
        };
        let operator = std::env::var("NIX_SSL_CERT_FILE")
            .ok()
            .filter(|value| !value.is_empty());
        if operator.is_some() || crate::tls::pem_fragments().is_empty() {
            assert_eq!(env("NIX_SSL_CERT_FILE"), None);
            assert_eq!(env("SSL_CERT_FILE"), None);
        } else {
            let expected = dir.join("certs").join("ca-bundle.pem");
            assert_eq!(env("NIX_SSL_CERT_FILE"), Some(expected.clone()));
            assert_eq!(env("SSL_CERT_FILE"), Some(expected));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
