//! `rig acp --ticket` against an in-process stub of a runtime that redeems
//! tickets and does not answer `/.well-known/rig`.

use axum::routing::post;
use axum::{Json, Router};
use serde_json::json;

mod common;

fn start_stub() -> (String, tokio::runtime::Runtime) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let app = Router::new().route(
        "/v1/connect-tickets/redeem",
        post(|| async { Json(json!({ "token": "scoped" })) }),
    );
    let addr = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve stub") });
        addr
    });
    (format!("http://{addr}"), runtime)
}

#[test]
fn zed_settings_that_cannot_be_read_are_left_alone() {
    let (url, _runtime) = start_stub();
    let dir = common::temp_dir("acp-zed");
    let settings = dir.join("home/.config/zed/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    // Not UTF-8: a theme name saved as Latin-1.
    let before = b"{\"theme\": \"caf\xe9\"}";
    std::fs::write(&settings, before).unwrap();

    let connect = || {
        let mut cmd = common::rig_in(&dir);
        cmd.args(["acp", "--ticket", "t", "--runtime", &url, "--editor", "zed"]);
        cmd.assert()
    };
    let stderr = common::stderr_of(&connect().failure());
    assert!(stderr.contains("settings.json"), "{stderr}");
    assert_eq!(std::fs::read(&settings).unwrap(), before);

    std::fs::remove_file(&settings).unwrap();
    connect().success();
    assert!(settings.exists());
}
