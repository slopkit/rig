use serde_json::Value;

mod common;

#[test]
fn layer_list_pulled_succeeds_outside_a_workspace() {
    let dir = common::temp_dir("catalog-pulled");
    let assert = common::rig_in(&dir)
        .args(["layer", "list", "--pulled"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("No pulled layers."), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_list_json_has_catalog_and_pulled_arrays() {
    let dir = common::temp_dir("catalog-json");
    let assert = common::rig_in(&dir)
        .args(["layer", "list", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert!(value.get("catalog").unwrap().is_array(), "value: {value}");
    assert!(value.get("pulled").unwrap().is_array(), "value: {value}");
    assert_eq!(value["catalog"].as_array().unwrap().len(), 0);
    assert_eq!(value["pulled"].as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_list_json_pulled_narrows_out_catalog() {
    let dir = common::temp_dir("catalog-json-pulled");
    let assert = common::rig_in(&dir)
        .args(["layer", "list", "--pulled", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert!(value.get("catalog").is_none(), "value: {value}");
    assert!(value.get("pulled").unwrap().is_array(), "value: {value}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_list_pulled_succeeds_outside_a_workspace() {
    let dir = common::temp_dir("catalog-agent-pulled");
    let assert = common::rig_in(&dir)
        .args(["agent", "list", "--pulled"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("No pulled agents."), "got: {stdout:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A workspace whose `nix` answers with `answer`, and the file that logs each
/// call's last three arguments.
fn workspace(tag: &str, answer: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::temp_dir(tag);
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::create_dir_all(dir.join("layers")).unwrap();
    std::fs::write(
        dir.join("flake.nix"),
        "{ outputs = args: args.rig.lib.workspace args; }",
    )
    .unwrap();
    let nix = dir.join("fake-nix");
    let log = dir.join("nix.log");
    std::fs::write(
        &nix,
        format!(
            "#!/usr/bin/env bash\necho \"${{@: -3}}\" >> '{}'\n{answer}\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&nix, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, log)
}

/// The rest of the catalog is most of the work of evaluating it.
#[test]
fn a_catalog_listing_asks_nix_only_for_what_it_prints() {
    let (dir, log) = workspace(
        "catalog-fields",
        r#"echo '{"b": {"compose": ["base"], "publish": false}, "a": {"compose": [], "publish": true}}'"#,
    );
    let assert = common::rig_in(&dir)
        .env("NIX", dir.join("fake-nix"))
        .args(["agent", "list", "--catalog", "--json"])
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(value["catalog"][0]["name"], "a");
    assert_eq!(value["catalog"][0]["publish"], true);
    assert_eq!(value["catalog"][1]["name"], "b");
    assert_eq!(value["catalog"][1]["compose"][0], "base");
    assert_eq!(value["catalog"][1]["publish"], false);
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.starts_with("--apply builtins.mapAttrs"), "{calls}");
    assert!(calls.ends_with(" .#rig.catalog.agents\n"), "{calls}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_create_evaluates_only_the_named_agent() {
    let (dir, log) = workspace("create-one-agent", r#"echo '{"name": "demo"}'"#);
    // No runtime there, and none to download: the command ends once it has read
    // the agent.
    common::rig_in(&dir)
        .env("NIX", dir.join("fake-nix"))
        .env("RIG_RUNTIME_URL", "http://127.0.0.1:1")
        .env("RIG_RUNTIME_DOWNLOAD_URL", "http://127.0.0.1:1")
        .args(["session", "create", "--agent", "demo"])
        .assert()
        .failure()
        .code(1);
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(
        calls.ends_with(" .#rig.catalog.agents.\"demo\"\n"),
        "{calls}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// What only the whole evaluation can say, it still says.
#[test]
fn a_catalog_listing_that_fails_shows_the_whole_catalogs_error() {
    let (dir, log) = workspace(
        "catalog-error",
        r#"case "$*" in *--apply*) echo 'error: of the short way' >&2;; *) echo 'error: of the whole catalog' >&2;; esac; exit 1"#,
    );
    for kind in ["agent", "layer"] {
        let assert = common::rig_in(&dir)
            .env("NIX", dir.join("fake-nix"))
            .args([kind, "list", "--catalog"])
            .assert()
            .failure()
            .code(1);
        let stderr = common::stderr_of(&assert);
        assert!(stderr.contains("of the whole catalog"), "got: {stderr:?}");
        assert!(!stderr.contains("of the short way"), "got: {stderr:?}");
    }
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(calls.lines().count(), 4, "{calls}");
    let _ = std::fs::remove_dir_all(&dir);
}
