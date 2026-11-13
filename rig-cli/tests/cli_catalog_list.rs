use serde_json::Value;

mod common;

#[test]
fn layer_list_pulled_succeeds_outside_a_workspace() {
    let dir = common::temp_dir("catalog-pulled");
    let assert = common::rig_in(&dir)
        .args(["layer", "list", "--pulled"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("No pulled layers."), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_list_json_has_catalog_and_pulled_arrays() {
    let dir = common::temp_dir("catalog-json");
    let assert = common::rig_in(&dir)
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
    let dir = common::temp_dir("catalog-json-pulled");
    let assert = common::rig_in(&dir)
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
    let dir = common::temp_dir("catalog-agent-pulled");
    let assert = common::rig_in(&dir)
        .args(["agent", "list", "--pulled"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("No pulled agents."), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
