mod common;

#[test]
fn pull_unknown_layer_registry_exits_1_without_stub_text() {
    let dir = common::temp_dir("pull-unknown");
    let assert = common::rig_in(&dir)
        .args(["pull", "local/nope"])
        .assert()
        .failure()
        .code(1);
    let stderr = common::stderr_of(&assert);
    let stdout = common::stdout_of(&assert);
    assert!(
        stderr.contains("unknown registry 'local'"),
        "got: {stderr:?}"
    );
    assert!(
        !stderr.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stderr:?}"
    );
    assert!(
        !stdout.contains("not implemented yet in the Rust CLI"),
        "still stubbed: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A card's paths and cache address become arguments of `nix`, and whoever
/// published the card chose them.
#[test]
fn a_card_that_names_no_plain_store_path_is_refused_before_nix_runs() {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    let dir = common::temp_dir("pull-hostile-card");
    let nix = dir.join("fake-nix");
    let log = dir.join("nix.log");
    std::fs::write(
        &nix,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&nix, std::fs::Permissions::from_mode(0o755)).unwrap();

    let good = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-root";
    let card = |root: &str, home: &str, layer: &str, cache: &str| {
        let system = |root: &str, home: &str| serde_json::json!({ "storePath": root, "materializeStorePath": home });
        serde_json::json!({
            "kind": "agent", "name": "demo", "tag": "latest", "cacheUrl": cache,
            "layers": [{ "name": "base", "storePath": layer }],
            "systems": {
                "x86_64-linux": system(root, home), "aarch64-linux": system(root, home),
                "x86_64-darwin": system(root, home), "aarch64-darwin": system(root, home),
            },
        })
        .to_string()
    };
    let cache = "http://127.0.0.1:1/cache";
    for (body, refused) in [
        (card("--expr", "throw 1", good, cache), true),
        (card(good, "nixpkgs#hello", good, cache), true),
        (card("/", good, good, cache), true),
        (card(good, good, "/nix/store/..", cache), true),
        (card(good, good, good, "local?root=/tmp/x"), true),
        (
            card(
                good,
                good,
                good,
                "https://x.test/cache?local-nar-cache=/tmp/x",
            ),
            true,
        ),
        (card(good, good, good, cache), false),
        // A layer without packages.
        (card(good, good, "", cache), false),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let repo = format!("http://{}", listener.local_addr().unwrap());
        let served = body.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{served}",
                    served.len()
                );
            }
        });
        let assert = common::rig_in(&dir)
            .env("NIX", &nix)
            .args(["pull", &format!("{repo}/agents/demo/tags/latest")])
            .assert()
            .failure();
        let stderr = common::stderr_of(&assert);
        assert_eq!(
            stderr.contains("invalid card.json"),
            refused,
            "{body}: {stderr}"
        );
        let ran = std::fs::remove_file(&log).is_ok();
        assert_eq!(ran, !refused, "{body}: did nix run? {stderr}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
