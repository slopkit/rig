use std::path::{Path, PathBuf};

use assert_cmd::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env("RIG_USER_CONFIG", dir.join("config.toml"))
        .env_remove("KIT_USER_CONFIG")
        .current_dir(dir);
    cmd
}

fn stdout_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).to_string()
}

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

#[test]
fn missing_config_reports_on() {
    let dir = temp_dir("missing");
    let assert = rig(&dir).args(["config", "analytics"]).assert().success();
    assert_eq!(stdout_of(&assert).trim(), "analytics: on");
    assert!(!dir.join("config.toml").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn off_then_on_round_trips_and_preserves_other_sections() {
    let dir = temp_dir("roundtrip");
    std::fs::write(
        dir.join("config.toml"),
        "repositories = [\"https://repo.example\"]\n\n[registries.private.layers]\nbaseUrl = \"https://layers.example\"\n",
    )
    .unwrap();

    let off = rig(&dir)
        .args(["config", "analytics", "off"])
        .assert()
        .success();
    assert_eq!(stdout_of(&off).trim(), "analytics: off");

    let text = std::fs::read_to_string(dir.join("config.toml")).unwrap();
    assert!(
        text.contains("repositories = [\"https://repo.example\"]"),
        "{text}"
    );
    assert!(text.contains("[registries.private.layers]"), "{text}");
    assert!(
        text.contains("baseUrl = \"https://layers.example\""),
        "{text}"
    );
    assert!(text.contains("[analytics]\nenabled = false\n"), "{text}");

    let read = rig(&dir).args(["config", "analytics"]).assert().success();
    assert_eq!(stdout_of(&read).trim(), "analytics: off");

    let on = rig(&dir)
        .args(["config", "analytics", "on"])
        .assert()
        .success();
    assert_eq!(stdout_of(&on).trim(), "analytics: on");

    let read = rig(&dir).args(["config", "analytics"]).assert().success();
    assert_eq!(stdout_of(&read).trim(), "analytics: on");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bad_action_prints_the_usage_line() {
    let dir = temp_dir("badarg");
    let assert = rig(&dir)
        .args(["config", "analytics", "maybe"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("usage: rig config analytics [on|off]"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_config_value_is_a_validation_error() {
    let dir = temp_dir("invalid");
    std::fs::write(dir.join("config.toml"), "[analytics]\nenabled = \"yes\"\n").unwrap();
    let assert = rig(&dir)
        .args(["config", "analytics"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("analytics.enabled must be true or false"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_enabled_fails_cleanly_on_invalid_existing_config() {
    let dir = temp_dir("invalidset");
    std::fs::write(dir.join("config.toml"), "[analytics]\nenabled = 3\n").unwrap();
    let assert = rig(&dir)
        .args(["config", "analytics", "off"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("analytics.enabled must be true or false"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
