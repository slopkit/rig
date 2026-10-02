use assert_cmd::Command;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-inspect-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A `rig` invocation hermetic to the temp dir: its own config/data, no
/// inherited `RIG_ROOT`, and a cwd outside any workspace.
fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .current_dir(dir);
    cmd
}

/// Insert one pulled image row into the temp `rigdb.sqlite`. Mirrors the
/// `images` schema in `registry::local_images::open_rig_db`.
fn insert_pulled_agent(dir: &Path, name: &str, tag: &str) {
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let db = Connection::open(data.join("rigdb.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS images (
           id INTEGER PRIMARY KEY,
           kind TEXT NOT NULL,
           name TEXT NOT NULL,
           tag TEXT NOT NULL,
           repo TEXT NOT NULL,
           image TEXT NOT NULL UNIQUE,
           card_json TEXT NOT NULL,
           store_path TEXT,
           materialize_store_path TEXT,
           size_bytes INTEGER NOT NULL DEFAULT 0,
           pulled_at TEXT NOT NULL
         );",
    )
    .unwrap();
    let image = format!("https://repo.slopkit.dev/agents/{name}@{tag}");
    let card = format!(
        r#"{{"kind":"agent","name":"{name}","tag":"{tag}","image":"{image}","description":"writes deeply","compose":["base","opencode"],"depends":["base"]}}"#
    );
    db.execute(
        "INSERT INTO images (kind, name, tag, repo, image, card_json, size_bytes, pulled_at)
         VALUES ('agent', ?1, ?2, 'https://repo.slopkit.dev', ?3, ?4, 0, '2026-01-01T00:00:00Z')",
        params![name, tag, image, card],
    )
    .unwrap();
}

#[test]
fn inspect_absent_exits_one_with_unknown_error() {
    let dir = temp_dir("absent");
    let assert = rig(&dir)
        .args(["inspect", "nope"])
        .assert()
        .failure()
        .code(1);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&assert.get_output().stdout),
        String::from_utf8_lossy(&assert.get_output().stderr)
    );
    assert!(
        combined.contains("unknown layer or agent 'nope'"),
        "got: {combined:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_pulled_agent_prints_card() {
    let dir = temp_dir("pulled");
    insert_pulled_agent(&dir, "deepwriter", "latest");
    let assert = rig(&dir).args(["inspect", "deepwriter"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(
        stdout.contains("=== agent: deepwriter ==="),
        "got: {stdout:?}"
    );
    assert!(stdout.contains("source: pulled image"), "got: {stdout:?}");
    assert!(
        stdout.contains("compose: base → opencode"),
        "got: {stdout:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
