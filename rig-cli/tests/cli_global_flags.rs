use assert_cmd::Command;

#[test]
fn json_global_flag_emits_json_for_version() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["version", "--json", "--color", "never"])
        .assert()
        .success();
    let value: serde_json::Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert!(value["version"].is_string());
    assert!(value["built"].is_string());
    assert!(value["commit"].is_string());
}
