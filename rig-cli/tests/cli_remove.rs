use assert_cmd::Command;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-remove-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rig(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("rig").unwrap();
    cmd.env("RIG_CONFIG_DIR", dir.join("config"))
        .env("RIG_DATA_DIR", dir.join("data"))
        .env("RIG_CACHE_DIR", dir.join("cache"))
        .env_remove("RIG_ROOT")
        .env_remove("KIT_ROOT")
        .env_remove("AGENTFILE_ROOT")
        .env_remove("RIG_RUNTIME_URL")
        .env_remove("RIG_RUNTIME_TOKEN")
        .current_dir(dir);
    cmd
}

fn insert_pulled_agent(dir: &Path, name: &str, tag: &str) {
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let db = Connection::open(data.join("rigdb.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS images (
           id INTEGER PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, tag TEXT NOT NULL,
           repo TEXT NOT NULL, image TEXT NOT NULL UNIQUE, card_json TEXT NOT NULL,
           store_path TEXT, materialize_store_path TEXT,
           size_bytes INTEGER NOT NULL DEFAULT 0, pulled_at TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS units (
           id INTEGER PRIMARY KEY, image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
           name TEXT NOT NULL, store_path TEXT NOT NULL);",
    )
    .unwrap();
    let image = format!("https://repo.slopkit.dev/agents/{name}@{tag}");
    let card = format!(r#"{{"kind":"agent","name":"{name}","tag":"{tag}","image":"{image}"}}"#);
    db.execute(
        "INSERT INTO images (kind, name, tag, repo, image, card_json, store_path, size_bytes, pulled_at)
         VALUES ('agent', ?1, ?2, 'https://repo.slopkit.dev', ?3, ?4, '/nix/store/abc-root', 0, '2026-01-01T00:00:00Z')",
        params![name, tag, image, card],
    )
    .unwrap();
    let id: i64 = db
        .query_row("SELECT id FROM images WHERE image = ?1", [&image], |r| {
            r.get(0)
        })
        .unwrap();
    db.execute(
        "INSERT INTO units (image_id, name, store_path) VALUES (?1, 'root', '/nix/store/abc-root')",
        [id],
    )
    .unwrap();
}

fn image_count(dir: &Path) -> i64 {
    let db = Connection::open(dir.join("data/rigdb.sqlite")).unwrap();
    db.query_row("SELECT COUNT(*) FROM images", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn remove_force_deletes_and_reports() {
    let dir = temp_dir("force");
    insert_pulled_agent(&dir, "deepwriter", "latest");
    let assert = rig(&dir)
        .args([
            "agent",
            "remove",
            "deepwriter",
            "--force",
            "--runtime",
            "https://127.0.0.1:1",
        ])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
    assert!(
        stdout.contains("removed https://repo.slopkit.dev/agents/deepwriter@latest"),
        "got: {stdout:?}"
    );
    assert!(stdout.contains("  dropped root"), "got: {stdout:?}");
    assert_eq!(image_count(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remove_without_force_requires_the_runtime() {
    let dir = temp_dir("no-force");
    insert_pulled_agent(&dir, "deepwriter", "latest");
    let assert = rig(&dir)
        .args([
            "agent",
            "remove",
            "deepwriter",
            "--runtime",
            "https://127.0.0.1:1",
        ])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
    assert!(
        stderr
            .contains("cannot list sessions (runtime unreachable); pass --force to remove anyway"),
        "got: {stderr:?}"
    );
    assert_eq!(image_count(&dir), 1, "row must survive a refused removal");
    let _ = std::fs::remove_dir_all(&dir);
}
