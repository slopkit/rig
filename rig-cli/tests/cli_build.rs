use assert_cmd::Command;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-build-{tag}-{}", std::process::id()));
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

#[test]
fn build_unknown_harness_errors_before_nix() {
    let dir = temp_dir("harness");
    // `is_kit_root` accepts a directory with both `agents/` and `layers/`.
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::create_dir_all(dir.join("layers")).unwrap();

    let assert = rig(&dir)
        .args(["agent", "build", "foo", "--harness", "nope"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("error: unknown harness 'nope' (supported: opencode, claude)"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
