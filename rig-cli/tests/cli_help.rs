mod common;

const NOUNS: &[&str] = &[
    "workspace",
    "layer",
    "agent",
    "session",
    "runtime",
    "repo",
    "card",
    "secrets",
    "token",
    "config",
];

#[test]
fn top_level_help_lists_every_noun() {
    let assert = common::rig("help-top").arg("--help").assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    for noun in NOUNS {
        assert!(stdout.contains(noun), "help missing {noun}: {stdout}");
    }
    for verb in [
        "pull", "inspect", "publish", "attach", "shell", "nuke", "update",
    ] {
        assert!(stdout.contains(verb), "help missing {verb}: {stdout}");
    }
}

#[test]
fn every_noun_has_help() {
    for noun in NOUNS {
        common::rig("help-noun")
            .args([*noun, "--help"])
            .assert()
            .success();
    }
}

#[test]
fn help_subcommand_shows_a_topic() {
    let assert = common::rig("help-topic")
        .args(["help", "layer"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("layer"), "got: {stdout}");
}
