mod common;

#[test]
fn pull_unknown_layer_registry_exits_1_without_stub_text() {
    let dir = common::temp_dir("pull-unknown");
    let assert = common::rig_in(&dir)
        .args(["pull", "local/nope"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(
        stderr.contains("unknown registry 'local'"),
        "got: {stderr:?}"
    );
    assert!(
        !stderr.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stderr:?}"
    );
    assert!(
        !stdout.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
