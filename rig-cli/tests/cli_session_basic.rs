use assert_cmd::Command;

/// A `rig` invocation that will not auto-start anything: it targets an
/// unreachable remote URL, so it must fail on connection, not on a stub.
fn rig() -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("RIG_RUNTIME_TOKEN");
    cmd
}

#[test]
fn session_get_unreachable_is_a_connection_error_not_a_stub() {
    let assert = rig()
        .args(["session", "get", "x", "--runtime", "https://127.0.0.1:1"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(!stderr.contains("not implemented yet"), "got: {stderr:?}");
    assert!(!stderr.contains("unknown command"), "got: {stderr:?}");
}

#[test]
fn session_list_json_unreachable_exits_one() {
    rig()
        .args([
            "session",
            "list",
            "--json",
            "--runtime",
            "https://127.0.0.1:1",
        ])
        .assert()
        .failure()
        .code(1);
}
