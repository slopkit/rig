use assert_cmd::Command;
use std::path::{Path, PathBuf};

const WORKSPACE_TEMPLATE: &str = "{\n  description = \"rig workspace\";\n  inputs.rig.url = \"git+https://gitlab.techtailors.net/slopkit/rig?ref=main\";\n  inputs.nixpkgs.follows = \"rig/nixpkgs\";\n  outputs = args: args.rig.lib.workspace args;\n}\n";

const LAYER_TEMPLATE: &str = "{ pkgs, ... }:\n{\n  description = \"\";\n  packages = [ ];\n}\n";

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-new-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("RIG_USER_CONFIG")
        .env_remove("KIT_USER_CONFIG")
        .env_remove("RIG_CONFIG")
        .env_remove("KIT_CONFIG")
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .env_remove("RIG_RUNTIME_URL")
        .env_remove("RIG_RUNTIME_TOKEN")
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
fn workspace_new_writes_exact_template() {
    let dir = temp_dir("ws");
    let assert = rig(&dir)
        .args(["workspace", "new", "ws"])
        .assert()
        .success();
    let flake = std::fs::read_to_string(dir.join("ws/flake.nix")).unwrap();
    assert_eq!(flake, WORKSPACE_TEMPLATE);
    assert!(
        stdout_of(&assert).contains("created workspace → ws"),
        "got: {:?}",
        stdout_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_new_defaults_to_rig_workspace() {
    let dir = temp_dir("wsdefault");
    let assert = rig(&dir).args(["workspace", "new"]).assert().success();
    assert!(dir.join("rig-workspace/flake.nix").exists());
    assert!(
        stdout_of(&assert).contains("created workspace → rig-workspace"),
        "got: {:?}",
        stdout_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn layer_new_initializes_workspace_then_writes_template() {
    let dir = temp_dir("layer");
    let assert = rig(&dir).args(["layer", "new", "x"]).assert().success();
    assert_eq!(
        std::fs::read_to_string(dir.join("flake.nix")).unwrap(),
        WORKSPACE_TEMPLATE
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("layers/x/default.nix")).unwrap(),
        LAYER_TEMPLATE
    );
    let stdout = stdout_of(&assert);
    assert!(
        stdout.contains("created layer x → ") && stdout.contains("layers/x"),
        "got: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_new_composes_sorted_existing_layers() {
    let dir = temp_dir("agent");
    rig(&dir).args(["layer", "new", "zebra"]).assert().success();
    rig(&dir).args(["layer", "new", "alpha"]).assert().success();
    // A directory without default.nix is not a layer and must be skipped.
    std::fs::create_dir_all(dir.join("layers/not-a-layer")).unwrap();

    rig(&dir).args(["agent", "new", "demo"]).assert().success();
    let expected = "{ layers, ... }:\n{\n  name = \"demo\";\n  description = \"\";\n  compose = [ layers.alpha layers.zebra ];\n}\n";
    assert_eq!(
        std::fs::read_to_string(dir.join("agents/demo/default.nix")).unwrap(),
        expected
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn agent_new_without_layers_writes_empty_compose() {
    let dir = temp_dir("agentempty");
    rig(&dir).args(["agent", "new", "solo"]).assert().success();
    let expected =
        "{ layers, ... }:\n{\n  name = \"solo\";\n  description = \"\";\n  compose = [  ];\n}\n";
    assert_eq!(
        std::fs::read_to_string(dir.join("agents/solo/default.nix")).unwrap(),
        expected
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsafe_names_are_rejected() {
    let dir = temp_dir("unsafe");
    for bad in ["..", "bad/name"] {
        let assert = rig(&dir)
            .args(["layer", "new", bad])
            .assert()
            .failure()
            .code(1);
        assert!(
            stderr_of(&assert).contains(&format!("unsafe name '{bad}'")),
            "name {bad:?} got: {:?}",
            stderr_of(&assert)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn existing_layer_is_rejected() {
    let dir = temp_dir("exists");
    rig(&dir).args(["layer", "new", "x"]).assert().success();
    let assert = rig(&dir)
        .args(["layer", "new", "x"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("layer 'x' already exists"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn existing_other_kind_is_rejected() {
    let dir = temp_dir("crosskind");
    rig(&dir).args(["agent", "new", "x"]).assert().success();
    let assert = rig(&dir)
        .args(["layer", "new", "x"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("layer 'x' already exists"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_new_rejects_non_empty_dir() {
    let dir = temp_dir("nonempty");
    std::fs::create_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("d/keep.txt"), "hi").unwrap();
    let assert = rig(&dir)
        .args(["workspace", "new", "d"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("exists and is not empty"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_new_rejects_escape() {
    let dir = temp_dir("escape");
    let assert = rig(&dir)
        .args(["workspace", "new", "../evil"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("destination must stay within"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn workspace_new_rejects_leading_dash() {
    let dir = temp_dir("dash");
    let assert = rig(&dir)
        .args(["workspace", "new", "--", "-foo"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("destination must not start with '-'"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
