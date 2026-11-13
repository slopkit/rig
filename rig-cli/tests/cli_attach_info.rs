mod common;

#[test]
fn attach_unreachable_exits_one_not_a_stub() {
    let assert = common::rig("attach-info")
        .args(["attach", "x", "--runtime", "https://127.0.0.1:1"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(!stderr.contains("not implemented yet"), "got: {stderr:?}");
}

#[test]
fn shell_unreachable_exits_one_not_a_stub() {
    let assert = common::rig("attach-info-shell")
        .args(["shell", "x", "--runtime", "https://127.0.0.1:1"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(!stderr.contains("not implemented yet"), "got: {stderr:?}");
}
