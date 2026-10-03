use assert_cmd::Command;

mod common;

fn rig() -> Command {
    let mut cmd = common::rig("session-create");
    cmd.env_remove("RIG_RUNTIME_TOKEN");
    cmd
}

#[test]
fn workdir_flags_are_mutually_exclusive() {
    let assert = rig()
        .args([
            "session",
            "create",
            "--agent",
            "deepwriter@latest",
            "--workdir-host",
            "/a",
            "--workdir-clone",
            "https://example.test/repo",
        ])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains(
            "accepts exactly one of --workdir-host, --workdir-clone, or --workdir-persistent"
        ),
        "got: {stderr:?}"
    );
}

#[test]
fn workdir_ref_requires_clone() {
    let assert = rig()
        .args([
            "session",
            "create",
            "--agent",
            "deepwriter@latest",
            "--workdir-ref",
            "main",
        ])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("--workdir-ref requires --workdir-clone"),
        "got: {stderr:?}"
    );
}
