use assert_cmd::Command;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-card-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("RIG_USER_CONFIG")
        .env_remove("KIT_USER_CONFIG")
        .env_remove("RIG_CONFIG")
        .env_remove("KIT_CONFIG")
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .env_remove("RIG_RUNTIME_URL")
        .env_remove("RIG_RUNTIME_TOKEN")
        .current_dir(dir);
    cmd
}

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

#[test]
fn card_serve_needs_a_workspace() {
    let dir = temp_dir("needs-workspace");
    let assert = rig(&dir).args(["card", "serve"]).assert().failure().code(1);
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains("rig card serve needs a rig workspace"),
        "got: {stderr:?}"
    );
    assert!(
        !stderr.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn card_help_lists_serve() {
    let dir = temp_dir("help");
    let assert = rig(&dir).args(["card", "--help"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(stdout.contains("serve"), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
