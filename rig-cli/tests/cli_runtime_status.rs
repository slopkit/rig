use assert_cmd::Command;

#[test]
fn status_down_reports_failure() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "status", "--color", "never"])
        .env("RIG_RUNTIME_URL", "https://127.0.0.1:1")
        .assert()
        .failure()
        .code(1);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&assert.get_output().stdout),
        String::from_utf8_lossy(&assert.get_output().stderr)
    );
    assert!(combined.contains("runtime: down"), "got: {combined}");
}
