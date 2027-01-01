mod common;

/// What Autobahn passes to `ssh`, after the options the shim forwards.
fn argv(host: &str) -> Vec<&str> {
    vec![
        "acp-rsh",
        "--session",
        "abc",
        "--runtime",
        // Nothing listens here: a command that gets as far as the runtime fails.
        "http://127.0.0.1:9",
        "--",
        "-T",
        "--",
        host,
        "true",
    ]
}

#[test]
fn the_shim_refuses_a_host_the_session_did_not_make_up() {
    let output = common::rig("acp-rsh-host")
        .args(argv("build.example"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("serves only rig-abc, not build.example"),
        "stderr: {stderr}"
    );
}

#[test]
fn the_shim_runs_the_command_for_the_made_up_host() {
    let output = common::rig("acp-rsh-own-host")
        .args(argv("rig-abc"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(!stderr.contains("serves only"), "stderr: {stderr}");
}
