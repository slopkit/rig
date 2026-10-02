use assert_cmd::Command;

#[test]
fn unimplemented_command_fails_loudly() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["inspect", "some-agent"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("not implemented yet in the Rust CLI"),
        "got: {stderr:?}"
    );
}

#[test]
fn attach_and_shell_accept_a_runtime_url() {
    for args in [
        ["attach", "s", "--runtime", "https://example.com"],
        ["shell", "s", "--runtime", "https://example.com"],
    ] {
        let assert = Command::cargo_bin("rig")
            .unwrap()
            .args(args)
            .assert()
            .code(1);
        let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(
            stderr.contains("not implemented yet in the Rust CLI"),
            "args {args:?} got: {stderr:?}"
        );
    }
}

#[test]
fn missing_required_argument_is_a_usage_error() {
    Command::cargo_bin("rig")
        .unwrap()
        .args(["pull"])
        .assert()
        .code(2);
}

#[test]
fn no_arguments_prints_help_and_succeeds() {
    let assert = Command::cargo_bin("rig").unwrap().assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("Usage"), "got: {stdout}");
}

#[test]
fn color_always_adds_ansi_to_errors_and_never_does_not() {
    let plain = Command::cargo_bin("rig")
        .unwrap()
        .args(["--color", "never", "inspect", "x"])
        .assert()
        .code(1);
    let plain_err = String::from_utf8(plain.get_output().stderr.clone()).unwrap();
    assert!(!plain_err.contains('\u{1b}'), "got: {plain_err:?}");

    let colored = Command::cargo_bin("rig")
        .unwrap()
        .args(["--color", "always", "inspect", "x"])
        .assert()
        .code(1);
    let colored_err = String::from_utf8(colored.get_output().stderr.clone()).unwrap();
    assert!(colored_err.contains('\u{1b}'), "got: {colored_err:?}");
}
