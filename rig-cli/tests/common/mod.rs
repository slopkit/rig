//! Shared integration-test fixture.
//!
//! Every spawned `rig` gets a private HOME, data, config, and cache tree so
//! `cargo test` never writes `~/.local/share/rig/analytics-install-id` (or any
//! other real user state), and it inherits none of the host variables that
//! would point it at a different endpoint, credential, config file, cache or
//! binary. That list is written once, here: a suite asks for a command and sets
//! the one variable it tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_cmd::Command;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A unique, existing temp directory for one test invocation.
///
/// The counter, not the pid alone, keeps two tests in one binary that pass the
/// same tag in different directories.
pub fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("rig-test-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Point a command at a private filesystem tree rooted at `base`.
///
/// Overwrites the directories `rig` honours, puts `HOME` and the working
/// directory inside the tree, and removes every host variable that would
/// redirect state, a config file, an endpoint, a credential, the nix cache, or
/// the runtime/nix executable. Nothing else is cleared: a variable the CLI does
/// not read is not this fixture's business, and the spawned `rig` still needs
/// the host `PATH` for `nix`, `git` and `bwrap`.
///
/// A suite that builds its own `Command` calls this and then sets only the
/// variables it asserts on; every other suite uses [`rig`], [`rig_in`] or
/// [`rig_with_user_config`].
pub fn isolate(cmd: &mut Command, base: &Path) {
    cmd.env("HOME", base.join("home"))
        .env("RIG_DATA_DIR", base.join("data"))
        .env("RIG_CONFIG_DIR", base.join("config"))
        .env("RIG_CACHE_DIR", base.join("cache"))
        // Older spellings of the same three directories.
        .env_remove("KIT_DATA_DIR")
        .env_remove("KIT_CONFIG_DIR")
        .env_remove("KIT_CACHE_DIR")
        // The XDG fallbacks the paths module and the nix cache resolve to.
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        // Workspace roots.
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        // Config-file overrides: the user-global file and the workspace file.
        .env_remove("RIG_USER_CONFIG")
        .env_remove("KIT_USER_CONFIG")
        .env_remove("RIG_CONFIG")
        .env_remove("KIT_CONFIG")
        // Runtime endpoint and credentials.
        .env_remove("RIG_RUNTIME_URL")
        .env_remove("KIT_RUNTIME_URL")
        .env_remove("RIG_RUNTIME_TOKEN")
        .env_remove("KIT_RUNTIME_TOKEN")
        .env_remove("RIG_RUNTIME_INSECURE_TLS")
        .env_remove("KIT_RUNTIME_INSECURE_TLS")
        .env_remove("RIG_RUNTIME_CONNECT")
        .env_remove("KIT_RUNTIME_CONNECT")
        // What the local-runtime supervisor binds and serves.
        .env_remove("RIG_RUNTIME_PORT")
        .env_remove("KIT_RUNTIME_PORT")
        .env_remove("RIG_RUNTIME_PLAIN")
        .env_remove("KIT_RUNTIME_PLAIN")
        .env_remove("RIG_TLS_CERT")
        .env_remove("KIT_TLS_CERT")
        .env_remove("RIG_TLS_KEY")
        .env_remove("KIT_TLS_KEY")
        // Which runtime executable a launched session uses, and where it comes
        // from.
        .env_remove("RIG_RUNTIME_BIN")
        .env_remove("RIG_RUNTIME_DOWNLOAD_URL")
        // The nix cache does not consult `RIG_CACHE_DIR`, and binary selection
        // precedes `PATH`.
        .env_remove("RIG_NIX_CACHE_DIR")
        .env_remove("RIG_NIX_BIN")
        .env_remove("NIX")
        // Telemetry: the collector pair overrides the config file.
        .env_remove("COLLECTOR_ANALYTICS_INGEST_URL")
        .env_remove("COLLECTOR_ANALYTICS_WRITE_KEY")
        // The CLI version reported by `version`.
        .env_remove("RIG_VERSION")
        .current_dir(base);
}

/// The user-global config file inside `base`.
pub fn user_config_path(base: &Path) -> PathBuf {
    base.join("user-config.toml")
}

/// Write the telemetry-off user config inside `base` and return its path.
fn analytics_off_config(base: &Path) -> PathBuf {
    let path = user_config_path(base);
    std::fs::write(&path, "[analytics]\nenabled = false\n").unwrap();
    path
}

fn base_command(base: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    isolate(&mut cmd, base);
    cmd
}

/// A `rig` command with a private filesystem tree, ready for extra env/flags.
pub fn rig(tag: &str) -> Command {
    rig_in(&temp_dir(tag))
}

/// A `rig` command for a tree the test created and may plant files in.
pub fn rig_in(base: &Path) -> Command {
    let mut cmd = base_command(base);
    cmd.env("RIG_USER_CONFIG", analytics_off_config(base));
    cmd
}

/// A `rig` command whose user config is the test's body.
///
/// `Some(body)` writes it and points `RIG_USER_CONFIG` at it. `None` points at
/// the same path and writes nothing, so "no user config file" stays assertable.
pub fn rig_with_user_config(base: &Path, body: Option<&str>) -> Command {
    let path = user_config_path(base);
    if let Some(body) = body {
        std::fs::write(&path, body).unwrap();
    }
    let mut cmd = base_command(base);
    cmd.env("RIG_USER_CONFIG", path);
    cmd
}

/// What a command wrote to stderr, lossily decoded.
pub fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

/// What a command wrote to stdout, lossily decoded.
pub fn stdout_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).to_string()
}
