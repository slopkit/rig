mod common;

#[test]
fn bash_completion_mentions_rig() {
    let assert = common::rig("completion")
        .args(["completion", "bash"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("_rig"), "got: {stdout}");
}
