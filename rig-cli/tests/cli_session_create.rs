mod common;

#[test]
fn workdir_takes_kind_and_argument() {
    let assert = common::rig("session-create-workdir")
        .args([
            "session",
            "create",
            "--agent",
            "deepwriter:latest",
            "--workdir",
            "/a",
        ])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("--workdir expects kind:arg"),
        "got: {stderr:?}"
    );
}

#[test]
fn clone_depth_requires_a_clone() {
    let assert = common::rig("session-create-depth")
        .args([
            "session",
            "create",
            "--agent",
            "deepwriter:latest",
            "--workdir",
            "persistent:notes",
            "--clone-depth",
            "0",
        ])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("--clone-depth requires --workdir clone:URL"),
        "got: {stderr:?}"
    );
}
