mod common;

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

#[test]
fn card_serve_needs_a_workspace() {
    let dir = common::temp_dir("card-needs-workspace");
    let assert = common::rig_in(&dir)
        .args(["card", "serve"])
        .assert()
        .failure()
        .code(1);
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
    let dir = common::temp_dir("card-help");
    let assert = common::rig_in(&dir)
        .args(["card", "--help"])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(stdout.contains("serve"), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
