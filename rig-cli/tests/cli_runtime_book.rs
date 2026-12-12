use serde_json::Value;

mod common;

#[test]
fn a_runner_added_with_a_token_needs_a_reachable_runner() {
    // Nothing listens on port 1: the token cannot be checked, so nothing is saved.
    let base = common::temp_dir("book-add");
    common::rig_in(&base)
        .args([
            "runner",
            "add",
            "one",
            "http://127.0.0.1:1",
            "--token",
            "t1",
        ])
        .assert()
        .failure()
        .code(1);
    let assert = common::rig_in(&base)
        .args(["runner", "ls", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(value["runners"].as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn an_unknown_default_fails() {
    common::rig("book-default")
        .args(["runner", "default", "nope"])
        .assert()
        .failure()
        .code(1);
}

#[test]
fn local_is_reserved() {
    common::rig("book-local")
        .args([
            "runner",
            "add",
            "local",
            "https://x.example",
            "--token",
            "t",
        ])
        .assert()
        .failure()
        .code(2);
}

#[test]
fn an_unknown_runner_without_a_terminal_names_the_command_that_adds_it() {
    let output = common::rig("book-unknown")
        .args(["run", "deepwriter@nobody", "hi"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("rig runner add nobody"), "{stderr}");
    assert!(stderr.contains("RIG_RUNNER_NOBODY"), "{stderr}");
}
