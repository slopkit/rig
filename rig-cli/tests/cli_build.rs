mod common;

#[test]
fn build_unknown_harness_errors_before_nix() {
    let dir = common::temp_dir("build-harness");
    // `is_kit_root` accepts a directory with both `agents/` and `layers/`.
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::create_dir_all(dir.join("layers")).unwrap();

    let assert = common::rig_in(&dir)
        .args(["agent", "build", "foo", "--harness", "nope"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr.contains("error: unknown harness 'nope' (supported: opencode, claude)"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
