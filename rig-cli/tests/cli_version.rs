mod common;

#[test]
fn version_subcommand_prints_three_lines() {
    let assert = common::rig("version-sub").arg("version").assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.starts_with("version: "), "got: {stdout:?}");
    assert!(stdout.contains("\nbuilt: "), "got: {stdout:?}");
    assert!(stdout.contains("\ncommit: "), "got: {stdout:?}");
}

#[test]
fn version_flags_match_the_subcommand() {
    for flag in ["--version", "-V"] {
        let assert = common::rig("version-flag").arg(flag).assert().success();
        let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
        assert!(stdout.starts_with("version: "), "{flag} got: {stdout:?}");
    }
}

#[test]
fn unknown_first_argument_is_a_usage_error() {
    common::rig("version-bogus").arg("bogus").assert().code(2);
}
