use serde_json::Value;

mod common;

#[test]
fn login_then_list_marks_current() {
    let base = common::temp_dir("book-login");
    common::rig_in(&base)
        .args(["runtime", "login", "https://one.example", "--token", "t1"])
        .assert()
        .success();

    let assert = common::rig_in(&base)
        .args(["runtime", "list", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(value["current"], "one.example");
    assert_eq!(value["runtimes"][0]["url"], "https://one.example");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn switch_unknown_name_fails() {
    common::rig("book-switch")
        .args(["runtime", "switch", "nope"])
        .assert()
        .failure()
        .code(1);
}
