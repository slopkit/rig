//! `rig-client`, which other programs compile, against this runtime on a real
//! socket: a route or message that moves away from it fails here.

use std::time::Duration;

use rig_client::{Client, CreateSession, Error, Workdir};
use rig_core::session_wire::CreateSessionRequest;
use rig_runtime_core::store::SessionStore;
use serde_json::{json, Value};

use crate::test_support::{
    mem_frames, seed_frames, seed_session_as, seed_session_with_fs, test_state,
};
use crate::AppState;

const LIMIT: Duration = Duration::from_secs(10);

async fn serve(state: &AppState) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let app = crate::router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

fn admin(url: &str) -> Client {
    Client::new(url, "global-token").expect("a client")
}

fn status_of<T>(result: rig_client::Result<T>) -> u16 {
    match result {
        Err(Error::Status { status, .. }) => status,
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("it went well"),
    }
}

/// An idle session: loading it starts nothing.
fn idle_session(state: &AppState, dir: &std::path::Path) -> String {
    let (home, workdir) = (dir.join("home"), dir.join("workdir"));
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(&workdir).expect("workdir");
    seed_session_with_fs(state, dir, &home, &workdir)
}

#[tokio::test]
async fn sessions_are_created_found_and_listed() {
    let dir = crate::test_support::tempdir().expect("tempdir");
    let state = test_state(dir.path());
    let client = admin(&serve(&state).await);
    let wanted = CreateSession {
        agent: "echo".into(),
        name: Some("review/42 ü".into()),
        backend: Some("nix".into()),
        workdir: Some(Workdir::Clone {
            url: "https://git.invalid/a.git".into(),
            git_ref: Some("main".into()),
        }),
        guest_workdir: Some("/home/agent/workdir".into()),
        env: [("A".to_string(), "b".to_string())].into(),
    };
    let sent = serde_json::to_value(&wanted).expect("json");
    let read: CreateSessionRequest = serde_json::from_value(sent.clone()).expect("a request");
    assert!(read.workdir_spec().is_some());
    assert_eq!(serde_json::to_value(&read).expect("json"), sent);
    let made = client.create_session(&wanted).await.expect("created");
    assert_eq!((&*made.agent, &*made.status), ("echo", "creating"));
    let store = SessionStore::open(dir.path()).expect("store");
    let kept = store.get(&made.id).expect("get").expect("record");
    let workdir = serde_json::to_value(&kept.workdir).expect("json");
    assert_eq!(workdir["ref"], "main", "{workdir}");

    let by_name = client.session_by_name("review/42 ü").await.expect("asked");
    assert_eq!(by_name.expect("found").id, made.id);
    let by_id = client.session(&made.id).await.expect("asked");
    assert_eq!(by_id.expect("found").name.as_deref(), Some("review/42 ü"));
    assert!(client.session("nobody").await.expect("asked").is_none());
    let listed = client.sessions().await.expect("listed");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].rest.contains_key("createdAt"), "{listed:?}");

    let stranger = Client::new(&serve(&state).await, "wrong").expect("a client");
    let refused = stranger.sessions().await.expect_err("refused");
    assert_eq!(refused.to_string(), "the runtime refused the token");
}

#[tokio::test]
async fn a_session_takes_a_file_and_mints_a_token_of_its_own() {
    let dir = crate::test_support::tempdir().expect("tempdir");
    let state = test_state(dir.path());
    let url = serve(&state).await;
    let client = admin(&url);
    let creating = seed_session_as(&state, "echo", None);
    let early = client.upload(&creating, "pile/token", b"x".to_vec()).await;
    assert_eq!(status_of(early), 404, "no files yet");
    let id = idle_session(&state, dir.path());
    client
        .upload(&id, "pile/token", b"secret".to_vec())
        .await
        .expect("uploaded");
    let kept = std::fs::read(dir.path().join("home/uploads/pile/token")).expect("the file");
    assert_eq!(kept, b"secret");

    let minted = client.mint_session_token(&id).await.expect("minted");
    assert_eq!(minted.session_id, id);
    assert!(minted.scopes.contains(&"acp".to_string()) && minted.expires_at > 0);
    let scoped = Client::new(&url, &minted.token).expect("a client");
    let mut acp = scoped.acp("test", "0").await.expect("connected");
    let load = json!({"sessionId": creating, "cwd": "/w", "mcpServers": []});
    let refused = acp.call("session/load", load, LIMIT, |_| {}).await;
    assert!(matches!(refused, Err(Error::Rpc { .. })), "{refused:?}");
}

#[tokio::test]
async fn a_transcript_is_read_with_and_without_its_times() {
    let dir = crate::test_support::tempdir().expect("tempdir");
    let state = test_state(dir.path());
    let client = admin(&serve(&state).await);
    let id = idle_session(&state, dir.path());
    seed_frames(dir.path(), &id);

    let kept = client.transcript(&id).await.expect("asked").expect("found");
    assert_eq!((&*kept.status, kept.deleted_at), ("idle", None));
    let sent = mem_frames();
    assert_eq!(kept.updates.len(), sent.len());
    for (got, (at, update)) in kept.updates.iter().zip(&sent) {
        assert_eq!(
            (&*got.at, &got.update["sessionUpdate"]),
            (*at, &update["sessionUpdate"])
        );
    }
    assert!(client.transcript("nobody").await.expect("asked").is_none());

    let loaded = client
        .acp_request(&id, "session/load", Value::Null)
        .await
        .expect("loaded");
    assert_eq!(loaded["updates"].as_array().map(Vec::len), Some(sent.len()));
    let unknown = client.acp_request(&id, "session/dance", Value::Null).await;
    assert!(
        matches!(unknown, Err(Error::Rpc { code: -32601, .. })),
        "{unknown:?}"
    );
    let small = client.with_max_body(100).transcript(&id).await;
    assert!(matches!(small, Err(Error::TooLarge(100))), "{small:?}");
}

/// What pile does: load behind a position, follow the running turn to its end.
#[tokio::test]
async fn a_running_turn_is_followed_to_its_end() {
    let dir = crate::test_support::tempdir().expect("tempdir");
    let state = test_state(dir.path());
    let client = admin(&serve(&state).await);
    let id = idle_session(&state, dir.path());
    let bridge = state.registry.bridge().clone();
    let say = |text: &str| {
        let content = json!({"type": "text", "text": text.repeat(200)});
        let update = json!({"sessionUpdate": "agent_message_chunk", "content": content});
        bridge.push_update(&id, update);
    };
    bridge.begin_turn(&id, "t1");
    say("a");
    say("b");

    let mut acp = client.acp("test", "0").await.expect("connected");
    let mut positions = Vec::new();
    let load = json!({
        "sessionId": id, "cwd": "/w", "mcpServers": [],
        "_meta": {"rig": {"resume": false, "after": 1}},
    });
    let loaded = acp
        .call("session/load", load, LIMIT, |m| {
            positions.extend(m.pointer("/params/_meta/position").and_then(Value::as_u64));
        })
        .await
        .expect("loaded");
    assert_eq!(loaded["_meta"]["rig"]["activeTurn"], "t1");
    assert_eq!(loaded["_meta"]["rig"]["position"], 2);
    assert_eq!(positions, [2]);

    say("c");
    bridge.end_turn(&id, "end_turn");
    let mut text = String::new();
    let stop = loop {
        let message = tokio::time::timeout(LIMIT, acp.next())
            .await
            .expect("in time")
            .expect("a message");
        if message["method"] == "session/update" {
            text.push_str(
                message["params"]["update"]["content"]["text"]
                    .as_str()
                    .unwrap(),
            );
        } else if message["method"] == "_rig/turn" && message["params"]["state"] == "ended" {
            break message["params"]["stopReason"].clone();
        }
    };
    assert_eq!((text, stop), ("c".repeat(200), json!("end_turn")));
    let cancel = json!({"sessionId": id, "turnId": "t1"});
    let gone = acp.call("_rig/cancel_turn", cancel, LIMIT, |_| {}).await;
    assert_eq!(gone.expect("answered")["cancelled"], false);
    let listed = acp.call("session/list", json!({}), LIMIT, |_| {}).await;
    assert_eq!(listed.expect("listed")["sessions"][0]["sessionId"], id);
    acp.close().await;

    let refused = Client::new("http://127.0.0.1:1", "x").expect("a client");
    let refused = refused.acp("test", "0").await.err().expect("nobody there");
    assert!(matches!(refused, Error::Connect(_)), "{refused}");
}
