use assert_cmd::Command;

fn rig() -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("RIG_RUNTIME_URL")
        .env_remove("RIG_RUNTIME_TOKEN");
    cmd
}

#[test]
fn attach_unreachable_exits_one_not_a_stub() {
    let assert = rig()
        .args(["attach", "x", "--runtime", "https://127.0.0.1:1"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(!stderr.contains("not implemented yet"), "got: {stderr:?}");
}

#[test]
fn shell_unreachable_exits_one_not_a_stub() {
    let assert = rig()
        .args(["shell", "x", "--runtime", "https://127.0.0.1:1"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(!stderr.contains("not implemented yet"), "got: {stderr:?}");
}
