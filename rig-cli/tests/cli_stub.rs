use assert_cmd::Command;

#[test]
fn unknown_subcommand_is_a_usage_error() {
    // Every command is implemented; clap rejects an unknown subcommand with a
    // usage error (exit 2) rather than the old "not implemented" path.
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["definitely-not-a-command"])
        .assert()
        .failure()
        .code(2);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("unrecognized subcommand"),
        "got: {stderr:?}"
    );
}

#[test]
fn attach_and_shell_accept_a_runtime_url() {
    // Exit 1 (connection failure) proves clap accepted the flags; a usage
    // error would be exit 2. Both commands are implemented now.
    for args in [
        ["attach", "s", "--runtime", "https://127.0.0.1:1"],
        ["shell", "s", "--runtime", "https://127.0.0.1:1"],
    ] {
        Command::cargo_bin("rig")
            .unwrap()
            .args(args)
            .assert()
            .code(1);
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
