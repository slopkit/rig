use std::path::PathBuf;

mod common;

const WORKSPACE_TEMPLATE: &str = "{\n  description = \"rig workspace\";\n  inputs.rig.url = \"git+https://gitlab.techtailors.net/slopkit/rig?ref=main\";\n  inputs.nixpkgs.follows = \"rig/nixpkgs\";\n  outputs = args: args.rig.lib.workspace args;\n}\n";

const LAYER_TEMPLATE: &str = "{ pkgs, ... }:\n{\n  description = \"\";\n  packages = [ ];\n}\n";

/// The fixture tree and an empty working directory inside it.
///
/// The tree root holds the fixture's user config, and `rig new` refuses a
/// working directory that is not empty, so these tests run from `tree/work`.
fn empty_workspace(tag: &str) -> (PathBuf, PathBuf) {
    let tree = common::temp_dir(tag);
    let dir = tree.join("work");
    std::fs::create_dir_all(&dir).unwrap();
    (tree, dir)
}

fn stdout_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).to_string()
}

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

#[test]
fn workspace_new_writes_exact_template() {
    let (tree, dir) = empty_workspace("new-ws");
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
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
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn workspace_new_defaults_to_rig_workspace() {
    let (tree, dir) = empty_workspace("new-wsdefault");
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["workspace", "new"])
        .assert()
        .success();
    assert!(dir.join("rig-workspace/flake.nix").exists());
    assert!(
        stdout_of(&assert).contains("created workspace → rig-workspace"),
        "got: {:?}",
        stdout_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn layer_new_initializes_workspace_then_writes_template() {
    let (tree, dir) = empty_workspace("new-layer");
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["layer", "new", "x"])
        .assert()
        .success();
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
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn agent_new_composes_sorted_existing_layers() {
    let (tree, dir) = empty_workspace("new-agent");
    common::rig_in(&tree)
        .current_dir(&dir)
        .args(["layer", "new", "zebra"])
        .assert()
        .success();
    common::rig_in(&tree)
        .current_dir(&dir)
        .args(["layer", "new", "alpha"])
        .assert()
        .success();
    // A directory without default.nix is not a layer and must be skipped.
    std::fs::create_dir_all(dir.join("layers/not-a-layer")).unwrap();

    common::rig_in(&tree)
        .current_dir(&dir)
        .args(["agent", "new", "demo"])
        .assert()
        .success();
    let expected = "{ layers, ... }:\n{\n  name = \"demo\";\n  description = \"\";\n  compose = [ layers.alpha layers.zebra ];\n}\n";
    assert_eq!(
        std::fs::read_to_string(dir.join("agents/demo/default.nix")).unwrap(),
        expected
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn agent_new_without_layers_writes_empty_compose() {
    let (tree, dir) = empty_workspace("new-agentempty");
    common::rig_in(&tree)
        .current_dir(&dir)
        .args(["agent", "new", "solo"])
        .assert()
        .success();
    let expected =
        "{ layers, ... }:\n{\n  name = \"solo\";\n  description = \"\";\n  compose = [  ];\n}\n";
    assert_eq!(
        std::fs::read_to_string(dir.join("agents/solo/default.nix")).unwrap(),
        expected
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn unsafe_names_are_rejected() {
    let (tree, dir) = empty_workspace("new-unsafe");
    for bad in ["..", "bad/name"] {
        let assert = common::rig_in(&tree)
            .current_dir(&dir)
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
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn existing_layer_is_rejected() {
    let (tree, dir) = empty_workspace("new-exists");
    common::rig_in(&tree)
        .current_dir(&dir)
        .args(["layer", "new", "x"])
        .assert()
        .success();
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["layer", "new", "x"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("layer 'x' already exists"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn existing_other_kind_is_rejected() {
    let (tree, dir) = empty_workspace("new-crosskind");
    common::rig_in(&tree)
        .current_dir(&dir)
        .args(["agent", "new", "x"])
        .assert()
        .success();
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["layer", "new", "x"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("layer 'x' already exists"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn workspace_new_rejects_non_empty_dir() {
    let (tree, dir) = empty_workspace("new-nonempty");
    std::fs::create_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("d/keep.txt"), "hi").unwrap();
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["workspace", "new", "d"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("exists and is not empty"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn workspace_new_rejects_escape() {
    let (tree, dir) = empty_workspace("new-escape");
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["workspace", "new", "../evil"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("destination must stay within"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&tree);
}

#[test]
fn workspace_new_rejects_leading_dash() {
    let (tree, dir) = empty_workspace("new-dash");
    let assert = common::rig_in(&tree)
        .current_dir(&dir)
        .args(["workspace", "new", "--", "-foo"])
        .assert()
        .failure()
        .code(1);
    assert!(
        stderr_of(&assert).contains("destination must not start with '-'"),
        "got: {:?}",
        stderr_of(&assert)
    );
    let _ = std::fs::remove_dir_all(&tree);
}
