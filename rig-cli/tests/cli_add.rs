mod common;

#[test]
fn add_without_a_workspace_flake_exits_1() {
    let dir = common::temp_dir("add-noflake");
    let assert = common::rig_in(&dir)
        .args(["layer", "add", "s3://bucket/layers/base/tags/latest"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("rig layer add requires a workspace flake.nix in"),
        "got: {stderr:?}"
    );
    assert!(
        !stderr.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
