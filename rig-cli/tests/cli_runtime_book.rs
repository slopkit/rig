use assert_cmd::Command;
use serde_json::Value;
use std::path::PathBuf;

fn config_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-book-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn login_then_list_marks_current() {
    let dir = config_dir("login");
    Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "login", "https://one.example", "--token", "t1"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .success();
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "list", "--json"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(value["current"], "one.example");
    assert_eq!(value["runtimes"][0]["url"], "https://one.example");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switch_unknown_name_fails() {
    let dir = config_dir("switch");
    Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "switch", "nope"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .failure()
        .code(1);
    let _ = std::fs::remove_dir_all(&dir);
}
