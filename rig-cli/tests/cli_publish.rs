mod common;

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).to_string()
}

#[test]
fn publish_tag_without_all_exits_1() {
    let dir = common::temp_dir("publish-tag");
    let assert = common::rig_in(&dir)
        .args(["publish", "repo.slopkit.dev/x:1", "--tag", "dev"])
        .assert()
        .failure()
        .code(1);
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains("publish --tag requires --all"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn publish_without_image_exits_1() {
    let dir = common::temp_dir("publish-no-image");
    let assert = common::rig_in(&dir)
        .args(["publish"])
        .assert()
        .failure()
        .code(1);
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains("publish requires an image or --all <repo>"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn publish_all_without_repo_exits_1() {
    let dir = common::temp_dir("publish-all-no-repo");
    let assert = common::rig_in(&dir)
        .args(["publish", "--all"])
        .assert()
        .failure()
        .code(1);
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains("publish --all requires a repository (https://repo.slopkit.dev)"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn publish_named_registry_http_push_is_refused() {
    let dir = common::temp_dir("publish-named-http");
    std::fs::write(
        dir.join("flake.nix"),
        "outputs = args: args.rig.lib.workspace args;\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("rig.toml"),
        "[registries.web.layers]\nbaseUrl = \"https://example.test/layers\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("layers/git")).unwrap();
    std::fs::write(
        dir.join("layers/git/default.nix"),
        "{ ... }: { description = \"git\"; }\n",
    )
    .unwrap();

    let assert = common::rig_in(&dir)
        .args(["publish", "web/git@v1"])
        .assert()
        .failure()
        .code(1);
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains("push to http(s) registry 'web' is not implemented"),
        "got: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn publish_without_workspace_reports_the_workspace_error() {
    let dir = common::temp_dir("publish-no-workspace");
    let assert = common::rig_in(&dir)
        .args(["publish", "repo.slopkit.dev/agents/x:1"])
        .assert()
        .failure()
        .code(1);
    let stderr = stderr_of(&assert);
    assert!(stderr.contains("needs a rig workspace"), "got: {stderr:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repo_remove_is_wired_and_needs_credentials() {
    let dir = common::temp_dir("publish-repo-remove");
    let assert = common::rig_in(&dir)
        .args(["repo", "remove", "layers/base"])
        .assert()
        .failure()
        .code(1);
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains("no secretspec.toml here"),
        "got: {stderr:?}"
    );
    assert!(
        !stderr.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stderr:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
