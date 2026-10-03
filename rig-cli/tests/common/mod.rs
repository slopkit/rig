//! Shared integration-test helper.
//!
//! Every spawned `rig` gets a private HOME, data, config, and cache tree so
//! `cargo test` never writes `~/.local/share/rig/analytics-install-id` (or any
//! other real user state).
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_cmd::Command;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A unique, existing temp directory for one test invocation.
pub fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("rig-test-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Point a command at a private filesystem tree rooted at `base`.
///
/// The user config disables analytics so tests stay offline; tests that want to
/// exercise telemetry point `RIG_USER_CONFIG` at their own file.
pub fn isolate(cmd: &mut Command, base: &std::path::Path) {
    let user_config = base.join("user-config.toml");
    let _ = std::fs::write(&user_config, "[analytics]\nenabled = false\n");
    cmd.env("HOME", base.join("home"))
        .env("RIG_DATA_DIR", base.join("data"))
        .env("RIG_CONFIG_DIR", base.join("config"))
        .env("RIG_CACHE_DIR", base.join("cache"))
        .env("RIG_USER_CONFIG", &user_config)
        .env_remove("KIT_DATA_DIR")
        .env_remove("KIT_CONFIG_DIR")
        .env_remove("KIT_CACHE_DIR")
        .env_remove("KIT_USER_CONFIG")
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .current_dir(base);
}

/// A `rig` command with a private filesystem tree, ready for extra env/flags.
pub fn rig(tag: &str) -> Command {
    let base = temp_dir(tag);
    let mut cmd = Command::cargo_bin("rig").unwrap();
    isolate(&mut cmd, &base);
    cmd
}
