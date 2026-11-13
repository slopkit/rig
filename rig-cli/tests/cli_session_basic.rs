mod common;

#[test]
fn session_get_unreachable_is_a_connection_error_not_a_stub() {
    let assert = common::rig("session-basic-get")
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
    common::rig("session-basic-list")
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
