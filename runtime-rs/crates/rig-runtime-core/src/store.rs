//! SQLite-backed session store (`$RIG_DATA_DIR/rigdb.sqlite`).
//!
//! The schema matches the TypeScript runtime's `sessions` table so an existing
//! data dir keeps working. A single connection behind a `Mutex` is enough for
//! the current write volume; the server serializes access through it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rig_core::core::error::RigError;
use rig_core::core::time::now_millis;
use rusqlite::{params, Connection, OptionalExtension};

use crate::session::{SessionRecord, SessionStatus};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    name TEXT UNIQUE,
    agent TEXT NOT NULL,
    backend TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    error TEXT,
    work_json TEXT,
    turn_state TEXT NOT NULL DEFAULT 'idle',
    record_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS webhook_dedup (
    agent TEXT NOT NULL,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (agent, kind, key)
);

CREATE TABLE IF NOT EXISTS session_updates (
    session_id TEXT NOT NULL,
    at TEXT NOT NULL,
    update_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_session_updates_session ON session_updates (session_id);

CREATE TABLE IF NOT EXISTS session_logs (
    session_id TEXT NOT NULL,
    at TEXT NOT NULL,
    stream TEXT NOT NULL,
    frame_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_session_logs_session ON session_logs (session_id);
";

#[derive(Clone)]
pub struct SessionStore {
    conn: Arc<Mutex<Connection>>,
}

impl SessionStore {
    pub fn open(data_dir: &Path) -> Result<Self, RigError> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", data_dir.display())))?;
        let path = data_dir.join("rigdb.sqlite");
        let conn = Connection::open(&path)
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 10000;")
            .map_err(|e| RigError::new(format!("cannot configure {}: {e}", path.display())))?;
        conn.execute_batch(SCHEMA)
            .map_err(|e| RigError::new(format!("cannot migrate {}: {e}", path.display())))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("session store mutex poisoned")
    }

    pub fn upsert(&self, record: &SessionRecord) -> Result<(), RigError> {
        // `SessionRecord::env` is `skip_serializing` so per-session credentials
        // never appear in API responses. Persist it here, out of band, so
        // resume/replay keeps the create-time env.
        let mut value = serde_json::to_value(record)
            .map_err(|e| RigError::new(format!("cannot encode session record: {e}")))?;
        if !record.env.is_empty() {
            if let serde_json::Value::Object(map) = &mut value {
                map.insert(
                    "env".to_string(),
                    serde_json::to_value(&record.env)
                        .map_err(|e| RigError::new(format!("cannot encode session env: {e}")))?,
                );
            }
        }
        let extra = serde_json::to_string(&value)
            .map_err(|e| RigError::new(format!("cannot encode session record: {e}")))?;
        self.lock()
            .execute(
                // Write `turn_state` explicitly: databases created by the
                // TypeScript runtime have `turn_state TEXT NOT NULL` without a
                // default, and `CREATE TABLE IF NOT EXISTS` cannot add one to an
                // existing table. Omit it from the DO UPDATE so a future runtime
                // turn state is preserved.
                "INSERT INTO sessions (id, name, agent, backend, status, created_at, error, record_json, turn_state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'idle')
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   agent = excluded.agent,
                   backend = excluded.backend,
                   status = excluded.status,
                   created_at = excluded.created_at,
                   error = excluded.error,
                   record_json = excluded.record_json",
                params![
                    record.id,
                    record.name,
                    record.agent,
                    record.backend,
                    record.status.as_str(),
                    record.created_at,
                    record.error,
                    extra,
                ],
            )
            .map_err(|e| RigError::new(format!("cannot write session {}: {e}", record.id)))?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Option<SessionRecord>, RigError> {
        self.query_one("SELECT id, name, agent, backend, status, created_at, error, record_json FROM sessions WHERE id = ?1", params![id])
    }

    pub fn get_by_name(&self, name: &str) -> Result<Option<SessionRecord>, RigError> {
        self.query_one("SELECT id, name, agent, backend, status, created_at, error, record_json FROM sessions WHERE name = ?1", params![name])
    }

    pub fn list(&self) -> Result<Vec<SessionRecord>, RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id, name, agent, backend, status, created_at, error, record_json FROM sessions ORDER BY created_at")
            .map_err(|e| RigError::new(format!("cannot read sessions: {e}")))?;
        let rows = stmt
            .query_map([], row_to_record)
            .map_err(|e| RigError::new(format!("cannot read sessions: {e}")))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| RigError::new(format!("cannot read sessions: {e}")))
    }

    pub fn delete(&self, id: &str) -> Result<bool, RigError> {
        let conn = self.lock();
        let changed = conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])
            .map_err(|e| RigError::new(format!("cannot delete session {id}: {e}")))?;
        if changed > 0 {
            let _ = conn.execute(
                "DELETE FROM session_updates WHERE session_id = ?1",
                params![id],
            );
            let _ = conn.execute(
                "DELETE FROM session_logs WHERE session_id = ?1",
                params![id],
            );
        }
        Ok(changed > 0)
    }

    /// Whether `(agent, kind, key)` was already accepted.
    pub fn is_webhook_duplicate(
        &self,
        agent: &str,
        kind: &str,
        key: &str,
    ) -> Result<bool, RigError> {
        let exists: Option<i64> = self
            .lock()
            .query_row(
                "SELECT 1 FROM webhook_dedup WHERE agent = ?1 AND kind = ?2 AND key = ?3",
                params![agent, kind, key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| RigError::new(format!("webhook dedup read failed: {e}")))?;
        Ok(exists.is_some())
    }

    /// Record `(agent, kind, key)` as accepted. Idempotent on conflict.
    pub fn record_webhook_dedup(&self, agent: &str, kind: &str, key: &str) -> Result<(), RigError> {
        self.lock()
            .execute(
                "INSERT OR IGNORE INTO webhook_dedup (agent, kind, key, at) VALUES (?1, ?2, ?3, ?4)",
                params![agent, kind, key, now_millis()],
            )
            .map_err(|e| RigError::new(format!("webhook dedup write failed: {e}")))?;
        Ok(())
    }

    /// Append one ACP session update to the durable transcript.
    pub fn append_session_update(
        &self,
        session_id: &str,
        at: &str,
        update: &serde_json::Value,
    ) -> Result<(), RigError> {
        let json = serde_json::to_string(update)
            .map_err(|e| RigError::new(format!("cannot encode session update: {e}")))?;
        self.lock()
            .execute(
                "INSERT INTO session_updates (session_id, at, update_json) VALUES (?1, ?2, ?3)",
                params![session_id, at, json],
            )
            .map_err(|e| RigError::new(format!("cannot write session update: {e}")))?;
        Ok(())
    }

    /// One session's stored transcript: `(at, update)` in append order.
    ///
    /// Read on demand — a session's transcript is only worth holding when
    /// something attaches to it, so nothing loads the whole table.
    pub fn session_updates(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, serde_json::Value)>, RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT at, update_json FROM session_updates WHERE session_id = ?1 ORDER BY rowid",
            )
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))?;
        let rows = stmt
            .query_map(params![session_id], |row| {
                let at: String = row.get(0)?;
                let json: String = row.get(1)?;
                let update = serde_json::from_str(&json).unwrap_or(serde_json::Value::Null);
                Ok((at, update))
            })
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))
    }

    /// One session's transcript rows as stored (`at`, raw JSON), for an
    /// overlay export: nothing is decoded.
    pub fn each_session_update_row(
        &self,
        session_id: &str,
        mut visit: impl FnMut(&str, &str) -> Result<(), RigError>,
    ) -> Result<(), RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT at, update_json FROM session_updates WHERE session_id = ?1 ORDER BY rowid",
            )
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))?;
        let mut rows = stmt
            .query(params![session_id])
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))?
        {
            let at: String = row.get(0).map_err(|e| RigError::new(e.to_string()))?;
            let json: String = row.get(1).map_err(|e| RigError::new(e.to_string()))?;
            visit(&at, &json)?;
        }
        Ok(())
    }

    /// One session's log rows as stored (`at`, `stream`, raw JSON).
    pub fn each_session_log_row(
        &self,
        session_id: &str,
        mut visit: impl FnMut(&str, &str, &str) -> Result<(), RigError>,
    ) -> Result<(), RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT at, stream, frame_json FROM session_logs WHERE session_id = ?1 ORDER BY rowid")
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
        let mut rows = stmt
            .query(params![session_id])
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?
        {
            let at: String = row.get(0).map_err(|e| RigError::new(e.to_string()))?;
            let stream: String = row.get(1).map_err(|e| RigError::new(e.to_string()))?;
            let json: String = row.get(2).map_err(|e| RigError::new(e.to_string()))?;
            visit(&at, &stream, &json)?;
        }
        Ok(())
    }

    /// Insert an imported session's transcript and log rows in one
    /// transaction.
    pub fn import_session_rows(
        &self,
        session_id: &str,
        updates: &[(String, String)],
        logs: &[(String, String, String)],
    ) -> Result<(), RigError> {
        let mut conn = self.lock();
        let tx = conn
            .transaction()
            .map_err(|e| RigError::new(format!("cannot import the transcript: {e}")))?;
        for (at, json) in updates {
            tx.execute(
                "INSERT INTO session_updates (session_id, at, update_json) VALUES (?1, ?2, ?3)",
                params![session_id, at, json],
            )
            .map_err(|e| RigError::new(format!("cannot import the transcript: {e}")))?;
        }
        for (at, stream, json) in logs {
            tx.execute(
                "INSERT INTO session_logs (session_id, at, stream, frame_json) VALUES (?1, ?2, ?3, ?4)",
                params![session_id, at, stream, json],
            )
            .map_err(|e| RigError::new(format!("cannot import the logs: {e}")))?;
        }
        tx.commit()
            .map_err(|e| RigError::new(format!("cannot import the transcript: {e}")))
    }

    /// Append one process log frame to the durable store.
    pub fn append_log_frame(
        &self,
        session_id: &str,
        frame: &crate::session_logs::LogFrame,
    ) -> Result<(), RigError> {
        let json = serde_json::to_string(frame)
            .map_err(|e| RigError::new(format!("cannot encode log frame: {e}")))?;
        let stream = match frame.stream {
            crate::session_logs::LogStream::Session => "session",
            crate::session_logs::LogStream::Process => "process",
        };
        self.lock()
            .execute(
                "INSERT INTO session_logs (session_id, at, stream, frame_json) VALUES (?1, ?2, ?3, ?4)",
                params![session_id, frame.at, stream, json],
            )
            .map_err(|e| RigError::new(format!("cannot write log frame: {e}")))?;
        Ok(())
    }

    /// Stream one session's stored log frames in append order.
    ///
    /// The caller trims them to its ring as they arrive, so attaching to a
    /// session with a large history costs the ring, not the whole table row set.
    pub fn each_session_log_frame(
        &self,
        session_id: &str,
        mut visit: impl FnMut(crate::session_logs::LogFrame),
    ) -> Result<(), RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT frame_json FROM session_logs WHERE session_id = ?1 ORDER BY rowid")
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
        let mut rows = stmt
            .query(params![session_id])
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?
        {
            let json: String = row
                .get(0)
                .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
            visit(
                serde_json::from_str(&json).unwrap_or_else(|_| crate::session_logs::LogFrame {
                    stream: crate::session_logs::LogStream::Process,
                    channel: None,
                    category: None,
                    text: String::new(),
                    at: String::new(),
                    kind: None,
                    tool: None,
                }),
            );
        }
        Ok(())
    }

    fn query_one(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Option<SessionRecord>, RigError> {
        self.lock()
            .query_row(sql, params, row_to_record)
            .optional()
            .map_err(|e| RigError::new(format!("cannot read session: {e}")))
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    let status: String = row.get(4)?;
    let record_json: String = row.get(7)?;
    let mut record: SessionRecord = serde_json::from_str(&record_json).unwrap_or_default();
    // Columns are authoritative over the serialized copy.
    record.id = row.get(0)?;
    record.name = row.get(1)?;
    record.agent = row.get(2)?;
    record.backend = row.get(3)?;
    record.status = SessionStatus::parse(&status).unwrap_or(SessionStatus::Failed);
    record.created_at = row.get(5)?;
    record.error = row.get(6)?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn upsert_get_list_delete_round_trip() {
        let (_dir, store) = store();
        let mut record = SessionRecord::new(
            "id-1".into(),
            Some("review-mr-42".into()),
            "deepwriter".into(),
            "nix".into(),
            "2026-10-03T00:00:00Z".into(),
        );
        record.status = SessionStatus::Running;
        record.extra.insert("customField".into(), "kept".into());
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-secret".into());
        store.upsert(&record).unwrap();

        let got = store.get("id-1").unwrap().unwrap();
        assert_eq!(got.name.as_deref(), Some("review-mr-42"));
        assert_eq!(got.status, SessionStatus::Running);
        assert_eq!(got.extra["customField"], serde_json::json!("kept"));
        // Env round-trips through the store even though it is not serialized.
        assert_eq!(got.env["GITLAB_TOKEN"], "glpat-secret");
        assert!(store.get_by_name("review-mr-42").unwrap().is_some());
        assert_eq!(store.list().unwrap().len(), 1);

        record.status = SessionStatus::Stopped;
        store.upsert(&record).unwrap();
        assert_eq!(
            store.get("id-1").unwrap().unwrap().status,
            SessionStatus::Stopped
        );

        assert!(store.delete("id-1").unwrap());
        assert!(store.get("id-1").unwrap().is_none());
    }

    #[test]
    fn reuses_an_existing_database_file() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = SessionStore::open(dir.path()).unwrap();
            store
                .upsert(&SessionRecord::new(
                    "id-1".into(),
                    None,
                    "a".into(),
                    "nix".into(),
                    "t".into(),
                ))
                .unwrap();
        }
        let store = SessionStore::open(dir.path()).unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
    }

    #[test]
    fn upserts_into_a_legacy_table_without_turn_state_default() {
        let dir = tempfile::tempdir().unwrap();
        {
            let conn = rusqlite::Connection::open(dir.path().join("rigdb.sqlite")).unwrap();
            conn.execute_batch(
                "CREATE TABLE sessions (
                    id TEXT PRIMARY KEY,
                    name TEXT UNIQUE,
                    agent TEXT NOT NULL,
                    backend TEXT NOT NULL,
                    status TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    error TEXT,
                    work_json TEXT,
                    turn_state TEXT NOT NULL,
                    record_json TEXT NOT NULL DEFAULT '{}'
                );",
            )
            .unwrap();
        }
        let store = SessionStore::open(dir.path()).unwrap();
        store
            .upsert(&SessionRecord::new(
                "id-1".into(),
                None,
                "a".into(),
                "nix".into(),
                "t".into(),
            ))
            .unwrap();
        assert_eq!(store.list().unwrap().len(), 1);
    }
}
