mod common;

#[test]
fn stop_without_pid_file_is_a_noop_success() {
    common::rig("runtime-stop")
        .args(["runtime", "stop", "--json"])
        .assert()
        .success();
}
