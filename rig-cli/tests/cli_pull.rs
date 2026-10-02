use assert_cmd::Command;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-pull-{tag}-{}", std::process::id()));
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
fn pull_unknown_layer_registry_exits_1_without_stub_text() {
    let dir = temp_dir("unknown");
    let assert = rig(&dir)
        .args(["pull", "local/nope"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(
        stderr.contains("unknown registry 'local'"),
        "got: {stderr:?}"
    );
    assert!(
        !stderr.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stderr:?}"
    );
    assert!(
        !stdout.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
