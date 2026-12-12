mod common;

#[test]
fn status_down_reports_failure() {
    let assert = common::rig("runtime-status")
        .args(["runtime", "status", "--color", "never"])
        .env("RIG_RUNTIME_URL", "https://127.0.0.1:1")
        .assert()
        .failure()
        .code(1);
    let combined = format!(
        "{}{}",
        common::stdout_of(&assert),
        common::stderr_of(&assert)
    );
    assert!(combined.contains("runtime: down"), "got: {combined}");
}
