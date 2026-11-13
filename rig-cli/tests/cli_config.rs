mod common;

fn stdout_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).to_string()
}

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

#[test]
fn missing_config_reports_on() {
    let dir = common::temp_dir("config-missing");
    let assert = common::rig_with_user_config(&dir, None)
        .args(["config", "analytics"])
        .assert()
        .success();
    assert_eq!(stdout_of(&assert).trim(), "analytics: on");
    assert!(!common::user_config_path(&dir).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn off_then_on_round_trips_and_preserves_other_sections() {
    let dir = common::temp_dir("config-roundtrip");
    let body = "repositories = [\"https://repo.example\"]\n\n[registries.private.layers]\nbaseUrl = \"https://layers.example\"\n";
    let config = common::user_config_path(&dir);

    let off = common::rig_with_user_config(&dir, Some(body))
        .args(["config", "analytics", "off"])
        .assert()
        .success();
    assert_eq!(stdout_of(&off).trim(), "analytics: off");

    let text = std::fs::read_to_string(&config).unwrap();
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

    // Later runs reuse the file the command just rewrote: no body, no write.
    let read = common::rig_with_user_config(&dir, None)
        .args(["config", "analytics"])
        .assert()
        .success();
    assert_eq!(stdout_of(&read).trim(), "analytics: off");

    let on = common::rig_with_user_config(&dir, None)
        .args(["config", "analytics", "on"])
        .assert()
        .success();
    assert_eq!(stdout_of(&on).trim(), "analytics: on");

    let read = common::rig_with_user_config(&dir, None)
        .args(["config", "analytics"])
        .assert()
        .success();
    assert_eq!(stdout_of(&read).trim(), "analytics: on");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bad_action_prints_the_usage_line() {
    let dir = common::temp_dir("config-badarg");
    let assert = common::rig_with_user_config(&dir, None)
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
    let dir = common::temp_dir("config-invalid");
    let assert = common::rig_with_user_config(&dir, Some("[analytics]\nenabled = \"yes\"\n"))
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
    let dir = common::temp_dir("config-invalidset");
    let assert = common::rig_with_user_config(&dir, Some("[analytics]\nenabled = 3\n"))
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
