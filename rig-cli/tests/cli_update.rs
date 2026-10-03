use assert_cmd::Command;

/// `rig update` is wired into clap and takes no arguments. Rejecting an extra
/// positional is a usage error (exit 2), which proves dispatch handles the
/// subcommand without touching the network in tests.
#[test]
fn update_rejects_extra_argument_with_usage_error() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["update", "extra"])
        .assert()
        .failure()
        .code(2);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("unexpected argument"), "got: {stderr:?}");
}

#[test]
fn update_help_documents_the_command() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["update", "--help"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("Download and run the latest installer"),
        "got: {stdout:?}"
    );
}
