use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-catalog-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A `rig` invocation hermetic to the temp dir: its own config/data, no
/// inherited `RIG_ROOT`, and a cwd outside any workspace so the catalog is not
/// evaluated (that needs nix; only the pulled path is integration-tested).
fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .current_dir(dir);
    cmd
}

#[test]
fn layer_list_pulled_succeeds_outside_a_workspace() {
    let dir = temp_dir("pulled");
    let assert = rig(&dir)
        .args(["layer", "list", "--pulled"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("No pulled layers."), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_list_json_has_catalog_and_pulled_arrays() {
    let dir = temp_dir("json");
    let assert = rig(&dir)
        .args(["layer", "list", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert!(value.get("catalog").unwrap().is_array(), "value: {value}");
    assert!(value.get("pulled").unwrap().is_array(), "value: {value}");
    assert_eq!(value["catalog"].as_array().unwrap().len(), 0);
    assert_eq!(value["pulled"].as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_list_json_pulled_narrows_out_catalog() {
    let dir = temp_dir("json-pulled");
    let assert = rig(&dir)
        .args(["layer", "list", "--pulled", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert!(value.get("catalog").is_none(), "value: {value}");
    assert!(value.get("pulled").unwrap().is_array(), "value: {value}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_list_pulled_succeeds_outside_a_workspace() {
    let dir = temp_dir("agent-pulled");
    let assert = rig(&dir)
        .args(["agent", "list", "--pulled"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("No pulled agents."), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
