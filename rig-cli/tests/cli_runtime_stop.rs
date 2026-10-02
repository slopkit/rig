use assert_cmd::Command;

#[test]
fn stop_without_pid_file_is_a_noop_success() {
    let dir = std::env::temp_dir().join(format!("rig-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "stop", "--json"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .success();
    let _ = std::fs::remove_dir_all(&dir);
}
