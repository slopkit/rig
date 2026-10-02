use assert_cmd::Command;

#[test]
fn version_subcommand_prints_three_lines() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .arg("version")
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.starts_with("version: "), "got: {stdout:?}");
    assert!(stdout.contains("\nbuilt: "), "got: {stdout:?}");
    assert!(stdout.contains("\ncommit: "), "got: {stdout:?}");
}

#[test]
fn version_flags_match_the_subcommand() {
    for flag in ["--version", "-V"] {
        let assert = Command::cargo_bin("rig")
            .unwrap()
            .arg(flag)
            .assert()
            .success();
        let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
        assert!(stdout.starts_with("version: "), "{flag} got: {stdout:?}");
    }
}

#[test]
fn unknown_first_argument_is_a_usage_error() {
    Command::cargo_bin("rig")
        .unwrap()
        .arg("bogus")
        .assert()
        .code(2);
}
