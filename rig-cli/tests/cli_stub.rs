mod common;

#[test]
fn unknown_subcommand_is_a_usage_error() {
    // clap rejects an unknown subcommand with a usage error (exit 2).
    let assert = common::rig("stub-unknown")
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
fn missing_required_argument_is_a_usage_error() {
    common::rig("stub-pull").args(["pull"]).assert().code(2);
}

#[test]
fn no_arguments_prints_help_and_succeeds() {
    let assert = common::rig("stub-help").assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("Usage"), "got: {stdout}");
}

#[test]
fn color_always_adds_ansi_to_errors_and_never_does_not() {
    let plain = common::rig("stub-color-plain")
        .args(["--color", "never", "inspect", "x"])
        .assert()
        .code(1);
    let plain_err = String::from_utf8(plain.get_output().stderr.clone()).unwrap();
    assert!(!plain_err.contains('\u{1b}'), "got: {plain_err:?}");

    let colored = common::rig("stub-color-always")
        .args(["--color", "always", "inspect", "x"])
        .assert()
        .code(1);
    let colored_err = String::from_utf8(colored.get_output().stderr.clone()).unwrap();
    assert!(colored_err.contains('\u{1b}'), "got: {colored_err:?}");
}
