//! SQLite-backed session store (`$RIG_DATA_DIR/rigdb.sqlite`).
//!
//! The schema matches the TypeScript runtime's `sessions` table so an existing
//! data dir keeps working. A single connection behind a `Mutex` is enough for
//! the current write volume; the server serializes access through it.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use rig_core::core::error::RigError;
use rig_core::core::time::now_millis;
use rusqlite::{params, Connection, OptionalExtension};

use crate::session::{ListedSession, SessionRecord, SessionStatus};
use crate::transcripts::{SessionTranscript, TranscriptUpdate};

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
    record_json TEXT NOT NULL DEFAULT '{}',
    deleted_at TEXT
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

CREATE TABLE IF NOT EXISTS session_usage (
    session_id TEXT PRIMARY KEY,
    last_request_at TEXT NOT NULL,
    usage_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_logs (
    session_id TEXT NOT NULL,
    at TEXT NOT NULL,
    stream TEXT NOT NULL,
    frame_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_session_logs_session ON session_logs (session_id);
";

/// Columns added after their table first shipped. `CREATE TABLE IF NOT EXISTS`
/// never alters an existing table, so an older data dir gets them here.
///
/// This is the one sanctioned on-disk migration: the deployed runtime's data
/// dir predates `deleted_at`, so it must be upgraded in place.
const ADDED_COLUMNS: [(&str, &str, &str); 1] = [
    // Set when `DELETE /v1/sessions/{id}` keeps the transcript
    // (`RIG_TRANSCRIPT_RETENTION_MS` > 0); NULL for a live session.
    ("sessions", "deleted_at", "TEXT"),
];

fn add_missing_columns(conn: &Connection) -> rusqlite::Result<()> {
    for (table, column, decl) in ADDED_COLUMNS {
        let present: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
            params![column],
            |row| row.get(0),
        )?;
        if present == 0 {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    Ok(())
}

/// How many updates are read at a time while others wait for the connection.
const UPDATES_PAGE: usize = 500;

/// One stored update: its row, when it came and its JSON.
type StoredUpdate = (i64, String, String);

/// Up to `most` of one session's stored updates in append order, on a
/// connection the caller already holds: those behind row `row`, less the first
/// `skip`. Decode them with [`decoded`] once the connection is free: that takes
/// far longer than the read.
fn stored_updates(
    conn: &Connection,
    session_id: &str,
    row: i64,
    skip: u64,
    most: u64,
) -> rusqlite::Result<Vec<StoredUpdate>> {
    let mut stmt = conn.prepare(
        "SELECT rowid, at, update_json FROM session_updates WHERE session_id = ?1 AND rowid > ?2
         ORDER BY rowid LIMIT ?4 OFFSET ?3",
    )?;
    let bound = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    let range = params![session_id, row, bound(skip), bound(most)];
    let rows = stmt.query_map(range, |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    rows.collect()
}

/// [`stored_updates`] as JSON values. An undecodable row reads as `null`.
fn decoded(rows: Vec<StoredUpdate>) -> impl Iterator<Item = (String, serde_json::Value)> {
    rows.into_iter().map(|(_, at, json)| {
        let update = serde_json::from_str(&json).unwrap_or(serde_json::Value::Null);
        (at, update)
    })
}

/// How many updates a session has. Reads the index only.
fn count_updates(conn: &Connection, session_id: &str) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT COUNT(*) FROM session_updates WHERE session_id = ?1",
        params![session_id],
        |row| row.get::<_, i64>(0),
    )
    .map(i64::unsigned_abs)
}

/// What a session last reported about its tokens, from its `usage_update`s.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUsage {
    /// `{ used, size, breakdown? }`: the context meter, and the last turn's
    /// tokens in the harness's own field names.
    pub usage: serde_json::Value,
    /// When the model request behind that report went out. A provider's prompt
    /// cache counts its lifetime from there.
    pub last_request_at: String,
}

/// How many of a session's rows are deleted, imported or exported at a time.
/// Every session's updates wait for the connection, and a long session has
/// 100,000 rows. Sessions write in turn, so each of them can be on a page of
/// its own: 100 are a few milliseconds.
const ROWS_AT_A_TIME: usize = 100;

/// After how many parts of a long write its log goes into the database. A part
/// is about 400 KB of pages at most, and at 64 MB a writer has to do it.
const PARTS_PER_CHECKPOINT: usize = 40;

/// The breaks between the parts of a long write.
#[derive(Default)]
struct Breaks {
    parts: usize,
    beside: Option<Connection>,
}

impl Breaks {
    /// Let the callers that wait for the store's connection have it. The lock
    /// is not fair: taken again at once, it starves them. The disk writes of
    /// the checkpoints belong here too, where nobody waits for them.
    fn take(&mut self, store: &SessionStore) {
        #[cfg(test)]
        tests::at_a_break(store);
        std::thread::sleep(std::time::Duration::from_micros(500));
        self.parts += 1;
        if !self.parts.is_multiple_of(PARTS_PER_CHECKPOINT) {
            return;
        }
        if self.beside.is_none() {
            let path = store.lock().path().map(std::path::PathBuf::from);
            self.beside = path.and_then(|path| Connection::open(path).ok());
        }
        if let Some(beside) = &self.beside {
            checkpoint(beside);
        }
    }
}

#[derive(Clone)]
pub struct SessionStore {
    conn: Arc<Mutex<Connection>>,
    /// The runner's key. Create-time env is sealed to it at rest.
    identity: Arc<rig_core::runner::RunnerIdentity>,
    /// Counts the writes to session records.
    changes: Arc<tokio::sync::watch::Sender<u64>>,
    /// The sealed values that did not open and were logged, by session id and
    /// what they are.
    unopened: Arc<Mutex<HashMap<(String, &'static str), String>>>,
    /// How many updates each session has that wrote one since the start.
    /// Locked after `conn`, never before it.
    positions: Arc<Mutex<HashMap<String, u64>>>,
}

impl SessionStore {
    pub fn open(data_dir: &Path) -> Result<Self, RigError> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", data_dir.display())))?;
        let path = data_dir.join("rigdb.sqlite");
        let conn = connect(&path)?;
        conn.execute_batch(SCHEMA)
            .map_err(|e| RigError::new(format!("cannot migrate {}: {e}", path.display())))?;
        add_missing_columns(&conn)
            .map_err(|e| RigError::new(format!("cannot migrate {}: {e}", path.display())))?;
        let identity = rig_core::runner::RunnerIdentity::load_or_create(&data_dir.join("runner"))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            identity: Arc::new(identity),
            changes: Arc::default(),
            unopened: Arc::default(),
            positions: Arc::default(),
        })
    }

    /// From now on, move the write-ahead log into the database on a connection
    /// and a thread of its own, once a second when it is long. Writers go on
    /// meanwhile: they wait for the disk neither for it nor behind it.
    pub fn checkpoint_beside(data_dir: &Path) -> Result<(), RigError> {
        let path = data_dir.join("rigdb.sqlite");
        let conn = connect(&path)?;
        let log = data_dir.join("rigdb.sqlite-wal");
        std::thread::Builder::new()
            .name("rigdb-checkpoint".into())
            .spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if std::fs::metadata(&log).is_ok_and(|log| log.len() > LOG_BYTES) {
                    checkpoint(&conn);
                }
            })
            .map_err(|e| RigError::new(format!("cannot start the checkpoints: {e}")))?;
        Ok(())
    }

    /// Changes when a session record is written or removed.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// The runner's identity key, loaded (or created) with the store.
    pub fn identity(&self) -> &Arc<rig_core::runner::RunnerIdentity> {
        &self.identity
    }

    /// Open a record's sealed env. A record this key cannot open (a data
    /// directory copied without `runner/identity`) keeps an empty env and says
    /// so, instead of failing every read of the session.
    fn open_env(&self, mut record: SessionRecord) -> SessionRecord {
        if let Some(sealed) = record.env_sealed.take() {
            match self.open_map(&sealed) {
                Ok(env) => record.env = env,
                Err(err) => {
                    let text = format!("its stored env ({})", err.message);
                    self.log_unopened(&record.id, "env", sealed, &text, "it starts without it");
                    record.unopened.push(text);
                }
            }
        }
        if let Some(sealed) = record.bag_sealed.take() {
            match self.open_map(&sealed) {
                Ok(bag) => record.bag = bag,
                Err(err) => {
                    let text = format!("its stored token bag ({})", err.message);
                    self.log_unopened(&record.id, "bag", sealed, &text, "it starts without it");
                    record.unopened.push(text);
                }
            }
        }
        if let Some(sealed) = record.home_token_sealed.take() {
            match self.open_map(&sealed) {
                Ok(mut held) => record.home_token = held.remove("token"),
                Err(err) => {
                    let text = format!("its stored home token ({})", err.message);
                    self.log_unopened(&record.id, "home", sealed, &text, "a new one is minted");
                }
            }
        }
        record
    }

    /// Say once that `sealed`, the `what` of session `id`, does not open. A
    /// value sealed later that does not open either is said again.
    fn log_unopened(&self, id: &str, what: &'static str, sealed: String, text: &str, effect: &str) {
        let mut logged = self.unopened.lock().unwrap_or_else(|e| e.into_inner());
        let key = (id.to_string(), what);
        if logged.get(&key) == Some(&sealed) {
            return;
        }
        logged.insert(key, sealed);
        crate::log::runtime_log(format!("session {id}: cannot open {text}; {effect}"));
    }

    fn open_map(
        &self,
        sealed: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, RigError> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(sealed.as_bytes())
            .map_err(|e| RigError::new(e.to_string()))?;
        let plain = self.identity.open(&bytes)?;
        serde_json::from_slice(&plain).map_err(|e| RigError::new(e.to_string()))
    }

    fn seal_map(
        &self,
        map: &std::collections::BTreeMap<String, String>,
    ) -> Result<serde_json::Value, RigError> {
        let plain = serde_json::to_vec(map)
            .map_err(|e| RigError::new(format!("cannot encode session env: {e}")))?;
        let sealed = self.identity.seal(&plain)?;
        Ok(serde_json::Value::String(
            base64::engine::general_purpose::STANDARD.encode(sealed),
        ))
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("session store mutex poisoned")
    }

    /// Insert or update a session. `false` when the id is a tombstone: the
    /// write is refused, so a late create can tell the session was deleted.
    ///
    /// An update leaves the fields of a personal home as stored (its token, the
    /// token's id, when it was used): a caller may have read `record` long
    /// before, and a token it overwrites is lost but still valid. Only
    /// [`Self::set_home_token`] and [`Self::set_home_used_at`] change them.
    ///
    /// Refuses a record whose env or bag is still sealed
    /// ([`Self::list_without_secrets`]): writing it would erase them.
    pub fn upsert(&self, record: &SessionRecord) -> Result<bool, RigError> {
        if (record.env_sealed.is_some() && record.env.is_empty())
            || (record.bag_sealed.is_some() && record.bag.is_empty())
        {
            return Err(RigError::new(format!(
                "cannot write session {}: it was read without its secrets",
                record.id
            )));
        }
        // `SessionRecord::env` is `skip_serializing` so per-session credentials
        // never appear in API responses. Persist it here, out of band, so
        // resume/replay keeps the create-time env.
        let mut value = serde_json::to_value(record)
            .map_err(|e| RigError::new(format!("cannot encode session record: {e}")))?;
        if let serde_json::Value::Object(map) = &mut value {
            if !record.env.is_empty() {
                map.insert("envSealed".to_string(), self.seal_map(&record.env)?);
            }
            // A token bag is sealed apart from `env`: an export carries `env`
            // and never a bag.
            if !record.bag.is_empty() {
                map.insert("bagSealed".to_string(), self.seal_map(&record.bag)?);
            }
            if let Some(token) = &record.home_token {
                let held = std::collections::BTreeMap::from([("token".to_string(), token.clone())]);
                map.insert("homeTokenSealed".to_string(), self.seal_map(&held)?);
            }
        }
        let extra = serde_json::to_string(&value)
            .map_err(|e| RigError::new(format!("cannot encode session record: {e}")))?;
        let written = self
            .lock()
            .execute(
                // Write `turn_state` explicitly: databases created by the
                // TypeScript runtime have `turn_state TEXT NOT NULL` without a
                // default, and `CREATE TABLE IF NOT EXISTS` cannot add one to an
                // existing table. Omit it from the DO UPDATE so a future runtime
                // turn state is preserved. Never touch a tombstone: a create or
                // failure that settles after the delete must neither revive the
                // row nor take its name back.
                "INSERT INTO sessions (id, name, agent, backend, status, created_at, error, record_json, turn_state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'idle')
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   agent = excluded.agent,
                   backend = excluded.backend,
                   status = excluded.status,
                   created_at = excluded.created_at,
                   error = excluded.error,
                   record_json = json_patch(excluded.record_json, json_object(
                     'homeTokenSealed', json_extract(iif(json_valid(sessions.record_json), sessions.record_json, '{}'), '$.homeTokenSealed'),
                     'homeTokenJti', json_extract(iif(json_valid(sessions.record_json), sessions.record_json, '{}'), '$.homeTokenJti'),
                     'homeUsedAt', json_extract(iif(json_valid(sessions.record_json), sessions.record_json, '{}'), '$.homeUsedAt')))
                 WHERE sessions.deleted_at IS NULL",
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
            .map_err(|e| match &record.name {
                // Two creates can pass the name check before either writes.
                Some(name) if name_is_taken(&e) => {
                    RigError::new(format!("session name '{name}' already exists"))
                }
                _ => RigError::new(format!("cannot write session {}: {e}", record.id)),
            })?;
        self.changed();
        Ok(written > 0)
    }

    /// Keep `token`, whose id is `jti`, as the home token of session `id`.
    /// `false` when there is no such session (any more).
    pub fn set_home_token(&self, id: &str, token: &str, jti: &str) -> Result<bool, RigError> {
        let held = std::collections::BTreeMap::from([("token".to_string(), token.to_string())]);
        let sealed = self.seal_map(&held)?;
        self.set_home_fields(
            "UPDATE sessions SET record_json =
               json_set(record_json, '$.homeTokenSealed', ?2, '$.homeTokenJti', ?3)
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, sealed.as_str(), jti],
        )
    }

    /// Note that a client used the personal home `id` at `at` (RFC 3339).
    pub fn set_home_used_at(&self, id: &str, at: &str) -> Result<bool, RigError> {
        self.set_home_fields(
            "UPDATE sessions SET record_json = json_set(record_json, '$.homeUsedAt', ?2)
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, at],
        )
    }

    /// The ids of the home tokens that live sessions hold. Fails when any
    /// record cannot be read: what it holds is unknown then.
    pub fn held_home_tokens(&self) -> Result<std::collections::HashSet<String>, RigError> {
        let err = |e: rusqlite::Error| RigError::new(format!("cannot read the home tokens: {e}"));
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT json_extract(record_json, '$.homeTokenJti') FROM sessions
                 WHERE deleted_at IS NULL",
            )
            .map_err(err)?;
        let held = stmt
            .query_map([], |row| row.get::<_, Option<String>>(0))
            .map_err(err)?
            .filter_map(|jti| jti.transpose())
            .collect::<Result<_, _>>()
            .map_err(err)?;
        Ok(held)
    }

    fn set_home_fields(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Result<bool, RigError> {
        let changed = self
            .lock()
            .execute(sql, params)
            .map_err(|e| RigError::new(format!("cannot write a home's record: {e}")))?;
        self.changed();
        Ok(changed > 0)
    }

    pub fn get(&self, id: &str) -> Result<Option<SessionRecord>, RigError> {
        self.query_one("SELECT id, name, agent, backend, status, created_at, error, record_json FROM sessions WHERE id = ?1 AND deleted_at IS NULL", params![id])
    }

    pub fn get_by_name(&self, name: &str) -> Result<Option<SessionRecord>, RigError> {
        self.query_one("SELECT id, name, agent, backend, status, created_at, error, record_json FROM sessions WHERE name = ?1 AND deleted_at IS NULL", params![name])
    }

    /// The names that are taken. A tombstone gave its name up
    /// ([`Self::tombstone`]), so the index on `name` alone answers this and no
    /// record is read.
    pub fn names(&self) -> Result<HashSet<String>, RigError> {
        let err = |e: rusqlite::Error| RigError::new(format!("cannot read the session names: {e}"));
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT name FROM sessions WHERE name IS NOT NULL")
            .map_err(err)?;
        let names = stmt
            .query_map([], |row| row.get(0))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        Ok(names)
    }

    /// Every session with its secrets. Opening them takes about 0.2 ms per
    /// session: use [`Self::list_without_secrets`] unless the records are
    /// started, written back or asked for their env, bag or home token.
    pub fn list(&self) -> Result<Vec<SessionRecord>, RigError> {
        let records = self.sealed_records()?;
        Ok(records.into_iter().map(|r| self.open_env(r)).collect())
    }

    /// Every session, its env, token bag and home token left sealed.
    pub fn list_without_secrets(&self) -> Result<Vec<ListedSession>, RigError> {
        let records = self.sealed_records()?;
        Ok(records.into_iter().map(ListedSession).collect())
    }

    fn sealed_records(&self) -> Result<Vec<SessionRecord>, RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT id, name, agent, backend, status, created_at, error, record_json FROM sessions WHERE deleted_at IS NULL ORDER BY created_at")
            .map_err(|e| RigError::new(format!("cannot read sessions: {e}")))?;
        let rows = stmt
            .query_map([], row_to_record)
            .map_err(|e| RigError::new(format!("cannot read sessions: {e}")))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| RigError::new(format!("cannot read sessions: {e}")))
    }

    /// Remove the session with its transcript and logs, at once. With
    /// `RIG_TRANSCRIPT_RETENTION_MS` > 0 the registry calls
    /// [`Self::tombstone`] instead.
    ///
    /// It does not skip tombstones: given a tombstone's id it removes the row
    /// and the transcript it keeps. Callers pass live ids only.
    pub fn delete(&self, id: &str) -> Result<bool, RigError> {
        let err = |e: rusqlite::Error| RigError::new(format!("cannot delete session {id}: {e}"));
        let changed = self
            .lock()
            .execute(
                "UPDATE sessions SET deleted_at = ?2, name = NULL, status = 'purging',
                     work_json = NULL, record_json = '{}'
                 WHERE id = ?1",
                params![id, rig_core::core::time::now_rfc3339_millis()],
            )
            .map_err(err)?;
        if changed > 0 {
            self.changed();
            self.purge(id).map_err(err)?;
        }
        Ok(changed > 0)
    }

    /// Remove a session whose status is `purging`: no reader finds it any more,
    /// so its rows can go [`ROWS_AT_A_TIME`] at a time. Its own row goes last: a
    /// purge that was cut short is finished by [`Self::purge_tombstones`].
    fn purge(&self, id: &str) -> rusqlite::Result<()> {
        self.delete_rows("session_updates", id)?;
        self.delete_rows("session_logs", id)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        // What was written meanwhile goes with the row.
        for table in ["session_updates", "session_logs", "session_usage"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE session_id = ?1"),
                params![id],
            )?;
        }
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        tx.commit()?;
        self.recount(id);
        Ok(())
    }

    /// Delete the session's rows in `table`, with the connection free in between.
    fn delete_rows(&self, table: &str, session_id: &str) -> rusqlite::Result<()> {
        let sql = format!(
            "DELETE FROM {table} WHERE rowid IN
               (SELECT rowid FROM {table} WHERE session_id = ?1 LIMIT {ROWS_AT_A_TIME})"
        );
        let mut breaks = Breaks::default();
        while self.lock().execute(&sql, params![session_id])? == ROWS_AT_A_TIME {
            breaks.take(self);
        }
        Ok(())
    }

    /// The session's updates are not what they were: count them again when the
    /// next one comes.
    fn recount(&self, session_id: &str) {
        self.positions
            .lock()
            .expect("update positions")
            .remove(session_id);
    }

    /// Delete a session but keep its transcript. The row stays, invisible to
    /// [`Self::get`], [`Self::get_by_name`] and [`Self::list`]. It has
    /// `deleted_at` set and status `stopped`, gives its name up for reuse,
    /// and keeps only that name in its record: the sealed env and the work spec
    /// go. A session with its own `lifecycle.retentionMs` also keeps when that
    /// ends (`purgeAt`), so the delete never extends it. Its process logs go
    /// now; its `session_updates` stay until [`Self::purge_tombstones`].
    /// `false` when no live session has this id.
    pub fn tombstone(&self, id: &str, deleted_at: &str) -> Result<bool, RigError> {
        let err = |e: rusqlite::Error| RigError::new(format!("cannot delete session {id}: {e}"));
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(err)?;
        let row: Option<(Option<String>, String)> = tx
            .query_row(
                "SELECT name, record_json FROM sessions WHERE id = ?1 AND deleted_at IS NULL",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        let Some((name, record_json)) = row else {
            return Ok(false);
        };
        let mut kept = serde_json::json!({ "name": name });
        if let Some(at) = serde_json::from_str::<SessionRecord>(&record_json)
            .ok()
            .and_then(|record| crate::lifecycle::expires_at(&record))
        {
            kept["purgeAt"] = at
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                .into();
        }
        let kept = kept.to_string();
        tx.execute(
            "UPDATE sessions SET deleted_at = ?2, name = NULL, status = 'stopped',
                 work_json = NULL, record_json = ?3
             WHERE id = ?1",
            params![id, deleted_at, kept],
        )
        .map_err(err)?;
        tx.execute(
            "DELETE FROM session_usage WHERE session_id = ?1",
            params![id],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        drop(conn);
        self.changed();
        self.delete_rows("session_logs", id).map_err(err)?;
        Ok(true)
    }

    /// Delete every tombstone deleted at or before `cutoff` (RFC 3339, ms), or
    /// whose own `purgeAt` has come ([`Self::tombstone`]), with its transcript
    /// and any log rows written after the delete, and what a stop of the runtime
    /// kept [`Self::delete`] from finishing. Returns how many were purged.
    pub fn purge_tombstones(&self, cutoff: &str) -> Result<usize, RigError> {
        let err = |e: rusqlite::Error| RigError::new(format!("cannot purge deleted sessions: {e}"));
        let now = rig_core::core::time::now_rfc3339_millis();
        // All at once, so that no reader finds half a transcript.
        let purging: Vec<String> = {
            let conn = self.lock();
            conn.execute(
                "UPDATE sessions SET status = 'purging' WHERE deleted_at IS NOT NULL
                 AND (deleted_at <= ?1 OR json_extract(record_json, '$.purgeAt') <= ?2)",
                params![cutoff, now],
            )
            .map_err(err)?;
            conn.prepare(
                "SELECT id FROM sessions WHERE deleted_at IS NOT NULL AND status = 'purging'",
            )
            .and_then(|mut ids| ids.query_map([], |row| row.get(0))?.collect())
            .map_err(err)?
        };
        for id in &purging {
            self.purge(id).map_err(err)?;
        }
        Ok(purging.len())
    }

    /// A session's transcript for `GET /v1/transcripts/{id}`, live or
    /// tombstoned; `None` when the id is unknown or its tombstone was purged.
    /// Updates come in append order, normalized as `session/load` serves them.
    pub fn transcript(&self, id: &str) -> Result<Option<SessionTranscript>, RigError> {
        // The updates first: when the session is still there after them, no purge
        // had begun to take them away.
        let updates = self.session_updates_between(id, 0, u64::MAX)?;
        let Some(mut session) = self.transcript_head(id)? else {
            return Ok(None);
        };
        session.updates = updates
            .into_iter()
            .map(|(at, update)| TranscriptUpdate {
                at,
                update: crate::acp::normalize_tool_update(update),
            })
            .collect();
        Ok(Some(session))
    }

    /// [`Self::transcript`] without the updates.
    fn transcript_head(&self, id: &str) -> Result<Option<SessionTranscript>, RigError> {
        self.lock()
            .query_row(
                "SELECT id, name, agent, status, created_at, deleted_at, record_json
                 FROM sessions WHERE id = ?1 AND (deleted_at IS NULL OR status != 'purging')",
                params![id],
                |row| {
                    let record_json: String = row.get(6)?;
                    // A tombstone gave its name up for reuse; its record kept it.
                    let name = row.get::<_, Option<String>>(1)?.or_else(|| {
                        serde_json::from_str::<serde_json::Value>(&record_json)
                            .ok()?
                            .get("name")?
                            .as_str()
                            .map(str::to_string)
                    });
                    Ok(SessionTranscript {
                        session_id: row.get(0)?,
                        name,
                        agent: row.get(2)?,
                        status: row.get(3)?,
                        created_at: row.get(4)?,
                        deleted_at: row.get(5)?,
                        updates: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(|e| RigError::new(format!("cannot read transcript {id}: {e}")))
    }

    /// Whether `id` is a tombstone ([`Self::tombstone`]): deleted, its
    /// transcript kept.
    pub fn is_tombstone(&self, id: &str) -> Result<bool, RigError> {
        let found: Option<i64> = self
            .lock()
            .query_row(
                "SELECT 1 FROM sessions WHERE id = ?1 AND deleted_at IS NOT NULL",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| RigError::new(format!("cannot read session {id}: {e}")))?;
        Ok(found.is_some())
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

    /// Append one ACP session update to the durable transcript. Answers its
    /// position: the first update of a session has 1, and no update is ever
    /// taken out or put in between, so a reader can go on after the last
    /// position it has ([`Self::session_updates_between`]).
    pub fn append_session_update(
        &self,
        session_id: &str,
        at: &str,
        update: &serde_json::Value,
    ) -> Result<u64, RigError> {
        let json = serde_json::to_string(update)
            .map_err(|e| RigError::new(format!("cannot encode session update: {e}")))?;
        let err = |e: rusqlite::Error| RigError::new(format!("cannot write session update: {e}"));
        let conn = self.lock();
        conn.execute(
            "INSERT INTO session_updates (session_id, at, update_json) VALUES (?1, ?2, ?3)",
            params![session_id, at, json],
        )
        .map_err(err)?;
        let mut positions = self.positions.lock().expect("update positions");
        if let Some(position) = positions.get_mut(session_id) {
            *position += 1;
            return Ok(*position);
        }
        // Counted once per session, not for every update.
        let position = count_updates(&conn, session_id).map_err(err)?;
        positions.insert(session_id.to_string(), position);
        Ok(position)
    }

    /// How many updates the session has.
    pub fn count_session_updates(&self, session_id: &str) -> Result<u64, RigError> {
        let conn = self.lock();
        if let Some(position) = self
            .positions
            .lock()
            .expect("update positions")
            .get(session_id)
        {
            return Ok(*position);
        }
        count_updates(&conn, session_id)
            .map_err(|e| RigError::new(format!("cannot count session updates: {e}")))
    }

    /// The updates behind position `after`, up to position `until`. The ones
    /// before are not decoded.
    pub fn session_updates_between(
        &self,
        session_id: &str,
        after: u64,
        until: u64,
    ) -> Result<Vec<(String, serde_json::Value)>, RigError> {
        let (mut all, mut last, mut skip) = (Vec::new(), 0, after);
        let mut left = until.saturating_sub(after);
        while left > 0 {
            let page = left.min(UPDATES_PAGE as u64);
            // Every write waits for the connection, so it is free between two
            // pages and while one is decoded.
            let rows = stored_updates(&self.lock(), session_id, last, skip, page)
                .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))?;
            let Some((row, ..)) = rows.last() else {
                break;
            };
            (last, skip) = (*row, 0);
            left -= page;
            let end = rows.len() < UPDATES_PAGE;
            all.extend(decoded(rows));
            if end {
                break;
            }
        }
        Ok(all)
    }

    /// Keep what `session_id` last reported about its tokens, replacing the
    /// previous report. Refused for a deleted session, whose last update can
    /// arrive after the delete.
    pub fn record_session_usage(
        &self,
        session_id: &str,
        usage: &SessionUsage,
    ) -> Result<(), RigError> {
        self.lock()
            .execute(
                "INSERT INTO session_usage (session_id, last_request_at, usage_json)
                 SELECT ?1, ?2, ?3 WHERE EXISTS
                   (SELECT 1 FROM sessions WHERE id = ?1 AND deleted_at IS NULL)
                 ON CONFLICT(session_id) DO UPDATE SET
                   last_request_at = excluded.last_request_at,
                   usage_json = excluded.usage_json",
                params![session_id, usage.last_request_at, usage.usage.to_string()],
            )
            .map_err(|e| RigError::new(format!("cannot write session usage: {e}")))?;
        Ok(())
    }

    /// Every session's last report, by session id. Kept apart from the record,
    /// which many writers replace whole, and from the transcript, which a list
    /// must not read.
    pub fn session_usage(&self) -> Result<HashMap<String, SessionUsage>, RigError> {
        let err = |e: rusqlite::Error| RigError::new(format!("cannot read session usage: {e}"));
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT session_id, last_request_at, usage_json FROM session_usage")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |row| {
                let usage: String = row.get(2)?;
                Ok((
                    row.get(0)?,
                    SessionUsage {
                        last_request_at: row.get(1)?,
                        usage: serde_json::from_str(&usage).unwrap_or_default(),
                    },
                ))
            })
            .map_err(err)?;
        rows.collect::<Result<_, _>>().map_err(err)
    }

    /// Whether a session's transcript has anything in it, without reading it.
    pub fn has_session_updates(&self, session_id: &str) -> Result<bool, RigError> {
        self.lock()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM session_updates WHERE session_id = ?1)",
                params![session_id],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|e| RigError::new(format!("cannot read session updates: {e}")))
    }

    /// One session's stored transcript: `(at, update)` in append order.
    ///
    /// Read on demand — a session's transcript is only worth holding when
    /// something attaches to it, so nothing loads the whole table.
    pub fn session_updates(
        &self,
        session_id: &str,
    ) -> Result<Vec<(String, serde_json::Value)>, RigError> {
        self.session_updates_between(session_id, 0, u64::MAX)
    }

    /// One session's transcript rows as stored (`at`, raw JSON), for an
    /// overlay export: nothing is decoded.
    pub fn each_session_update_row(
        &self,
        session_id: &str,
        mut visit: impl FnMut(&str, &str) -> Result<(), RigError>,
    ) -> Result<(), RigError> {
        self.each_row(
            "SELECT rowid, at, update_json FROM session_updates",
            session_id,
            |row| visit(&row[0], &row[1]),
        )
    }

    /// One session's log rows as stored (`at`, `stream`, raw JSON).
    pub fn each_session_log_row(
        &self,
        session_id: &str,
        mut visit: impl FnMut(&str, &str, &str) -> Result<(), RigError>,
    ) -> Result<(), RigError> {
        self.each_row(
            "SELECT rowid, at, stream, frame_json FROM session_logs",
            session_id,
            |row| visit(&row[0], &row[1], &row[2]),
        )
    }

    /// Visit the session's rows of `select` (a rowid, then text) in append
    /// order, with the connection free while they are visited: an export
    /// compresses them there.
    fn each_row(
        &self,
        select: &str,
        session_id: &str,
        mut visit: impl FnMut(&[String]) -> Result<(), RigError>,
    ) -> Result<(), RigError> {
        let sql = format!(
            "{select} WHERE session_id = ?1 AND rowid > ?2 ORDER BY rowid LIMIT {ROWS_AT_A_TIME}"
        );
        let mut last = 0;
        loop {
            let rows: Vec<(i64, Vec<String>)> = self
                .lock()
                .prepare_cached(&sql)
                .and_then(|mut stmt| {
                    let columns = stmt.column_count();
                    let row = |row: &rusqlite::Row<'_>| {
                        let text = (1..columns).map(|i| row.get(i)).collect::<Result<_, _>>()?;
                        Ok((row.get(0)?, text))
                    };
                    stmt.query_map(params![session_id, last], row)?.collect()
                })
                .map_err(|e| RigError::new(format!("cannot read the rows of {session_id}: {e}")))?;
            for (_, row) in &rows {
                visit(row)?;
            }
            match rows.last() {
                Some((rowid, _)) if rows.len() == ROWS_AT_A_TIME => last = *rowid,
                _ => return Ok(()),
            }
        }
    }

    /// Insert an imported session's transcript and log rows, all or none. The
    /// session has no row of its own yet, so nobody reads them meanwhile.
    pub fn import_session_rows(
        &self,
        session_id: &str,
        updates: &[(String, String)],
        logs: &[(String, String, String)],
    ) -> Result<(), RigError> {
        let insert = || -> rusqlite::Result<()> {
            let mut breaks = Breaks::default();
            for rows in updates.chunks(ROWS_AT_A_TIME) {
                let mut conn = self.lock();
                let tx = conn.transaction()?;
                for (at, json) in rows {
                    tx.execute(
                        "INSERT INTO session_updates (session_id, at, update_json) VALUES (?1, ?2, ?3)",
                        params![session_id, at, json],
                    )?;
                }
                tx.commit()?;
                drop(conn);
                breaks.take(self);
            }
            for rows in logs.chunks(ROWS_AT_A_TIME) {
                let mut conn = self.lock();
                let tx = conn.transaction()?;
                for (at, stream, json) in rows {
                    tx.execute(
                        "INSERT INTO session_logs (session_id, at, stream, frame_json) VALUES (?1, ?2, ?3, ?4)",
                        params![session_id, at, stream, json],
                    )?;
                }
                tx.commit()?;
                drop(conn);
                breaks.take(self);
            }
            Ok(())
        };
        if let Err(e) = insert() {
            for table in ["session_updates", "session_logs"] {
                let _ = self.delete_rows(table, session_id);
            }
            return Err(RigError::new(format!(
                "cannot import the transcript and logs: {e}"
            )));
        }
        self.recount(session_id);
        Ok(())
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

    /// One session's newest stored log frames, in append order, stopping once
    /// their text passes `max_bytes`.
    ///
    /// Rows are read newest first, so the cost is the ring the caller keeps,
    /// not the session's whole history: a long-lived session's log grows
    /// without bound, and reading all of it under the connection mutex stalled
    /// every other store caller when a restart recovered many sessions at once.
    pub fn tail_session_log_frames(
        &self,
        session_id: &str,
        max_bytes: usize,
    ) -> Result<Vec<crate::session_logs::LogFrame>, RigError> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT frame_json FROM session_logs WHERE session_id = ?1 ORDER BY rowid DESC",
            )
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
        let mut rows = stmt
            .query(params![session_id])
            .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
        let mut frames = Vec::new();
        let mut bytes = 0usize;
        while bytes <= max_bytes {
            let Some(row) = rows
                .next()
                .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?
            else {
                break;
            };
            let json: String = row
                .get(0)
                .map_err(|e| RigError::new(format!("cannot read log frames: {e}")))?;
            let frame =
                serde_json::from_str(&json).unwrap_or_else(|_| crate::session_logs::LogFrame {
                    stream: crate::session_logs::LogStream::Process,
                    channel: None,
                    category: None,
                    text: String::new(),
                    at: String::new(),
                    kind: None,
                    tool: None,
                });
            bytes += frame.text.len();
            frames.push(frame);
        }
        frames.reverse();
        Ok(frames)
    }

    fn query_one(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Option<SessionRecord>, RigError> {
        let record = self
            .lock()
            .query_row(sql, params, row_to_record)
            .optional()
            .map_err(|e| RigError::new(format!("cannot read session: {e}")))?;
        Ok(record.map(|record| self.open_env(record)))
    }
}

/// The write-ahead log's length from which [`SessionStore::checkpoint_beside`]
/// moves it into the database, and what SQLite cuts it to afterwards. The write
/// that starts the log over still waits for one fsync, so it is not small.
const LOG_BYTES: u64 = 16 << 20;

/// Move what the log holds into the database, as far as readers allow. A failed
/// one is made up for by the next, or by a writer.
fn checkpoint(conn: &Connection) {
    let _ = conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()));
}

/// A connection to `rigdb.sqlite`.
///
/// `synchronous = NORMAL` is the documented pairing for WAL: a commit no longer
/// waits for an fsync of the WAL, and the database stays consistent (a power
/// loss can only drop the last commits). Under the default FULL every log-frame
/// INSERT fsynced while holding the one connection mutex, so a busy disk parked
/// every caller behind it.
///
/// A checkpoint still fsyncs, twice, and SQLite makes it part of the write that
/// finds the log long. [`SessionStore::checkpoint_beside`] is there first, so
/// `wal_autocheckpoint` (in pages, 64 MB) only bounds the log when writes never
/// pause.
fn connect(path: &Path) -> Result<Connection, RigError> {
    let conn = Connection::open(path)
        .map_err(|e| RigError::new(format!("cannot open {}: {e}", path.display())))?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 10000;
         PRAGMA wal_autocheckpoint = 16384; PRAGMA journal_size_limit = {LOG_BYTES};"
    ))
    .map_err(|e| RigError::new(format!("cannot configure {}: {e}", path.display())))?;
    Ok(conn)
}

/// Whether a write failed because another session has the name.
fn name_is_taken(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, Some(message))
            if code.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                && message.ends_with("sessions.name")
    )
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
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn an_update_keeps_its_position() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        let add = |store: &SessionStore, id: &str, n: u64| {
            store
                .append_session_update(id, "t", &serde_json::json!(n))
                .unwrap()
        };
        assert_eq!((add(&store, "a", 1), add(&store, "a", 2)), (1, 2));
        assert_eq!(add(&store, "b", 1), 1, "each session counts for itself");
        // The next process goes on, and others' rows in between do not count.
        let store = SessionStore::open(dir.path()).unwrap();
        assert_eq!(add(&store, "a", 3), 3);
        store
            .import_session_rows("a", &[("t".into(), "4".into())], &[])
            .unwrap();
        assert_eq!(add(&store, "a", 5), 5);
        assert_eq!(store.count_session_updates("a").unwrap(), 5);
        assert_eq!(store.count_session_updates("nobody").unwrap(), 0);
        let between = |after, until| {
            let updates = store.session_updates_between("a", after, until).unwrap();
            let numbers = updates.iter().map(|update| update.1.as_u64().unwrap());
            numbers.collect::<Vec<_>>()
        };
        assert_eq!(between(0, 5), [1, 2, 3, 4, 5]);
        assert_eq!(between(2, 4), [3, 4]);
        assert_eq!(between(3, u64::MAX), [4, 5]);
        assert!(between(5, 5).is_empty());
        assert!(between(u64::MAX, u64::MAX).is_empty());
    }

    #[test]
    fn a_long_transcript_is_read_in_pages() {
        let (_dir, store) = store();
        let all = 2 * UPDATES_PAGE as u64 + 1;
        let rows = |from: u64, to: u64| -> Vec<(String, String)> {
            (from..=to).map(|n| ("t".into(), n.to_string())).collect()
        };
        // Another session's rows lie in between.
        store.import_session_rows("a", &rows(1, 700), &[]).unwrap();
        store.import_session_rows("b", &rows(1, 700), &[]).unwrap();
        store
            .import_session_rows("a", &rows(701, all), &[])
            .unwrap();
        let page = UPDATES_PAGE as u64;
        for (after, until) in [
            (0, u64::MAX),
            (0, page),
            (0, page + 1),
            (1, 2 * page + 1),
            (page - 1, page),
            (699, all),
            (all, u64::MAX),
        ] {
            let read = store.session_updates_between("a", after, until).unwrap();
            let read: Vec<u64> = read.iter().map(|row| row.1.as_u64().unwrap()).collect();
            let want: Vec<u64> = (after + 1..=until.min(all)).collect();
            assert_eq!(read, want, "{after}..{until}");
        }
    }

    /// Whoever writes a record may have read it before the home got its token.
    #[test]
    fn an_old_copy_of_a_home_does_not_overwrite_its_token() {
        let (_dir, store) = store();
        let old = SessionRecord {
            id: "h1".into(),
            agent: "desk-env".into(),
            ..Default::default()
        };
        store.upsert(&old).unwrap();
        assert!(store.set_home_token("h1", "secret", "j-home").unwrap());
        assert!(store
            .set_home_used_at("h1", "2026-12-27T00:00:00.000Z")
            .unwrap());
        store.upsert(&old).unwrap();
        let home = store.get("h1").unwrap().unwrap();
        assert_eq!(home.home_token.as_deref(), Some("secret"));
        assert_eq!(home.home_token_jti.as_deref(), Some("j-home"));
        assert_eq!(
            home.home_used_at.as_deref(),
            Some("2026-12-27T00:00:00.000Z")
        );
        // And the other way: these change nothing else, also not a deleted row.
        let mut newer = home.clone();
        newer.error = Some("newer".into());
        newer.token_jti = Some("j-owner".into());
        store.upsert(&newer).unwrap();
        store.set_home_token("h1", "second", "j-second").unwrap();
        let home = store.get("h1").unwrap().unwrap();
        assert_eq!(home.token_jti.as_deref(), Some("j-owner"));
        assert_eq!(home.error.as_deref(), Some("newer"));
        assert_eq!(home.home_token.as_deref(), Some("second"));
        store.tombstone("h1", "2026-12-27T00:00:00.000Z").unwrap();
        assert!(!store.set_home_token("h1", "late", "j-late").unwrap());
    }

    #[test]
    fn create_time_env_is_sealed_at_rest() {
        let (dir, store) = store();
        let mut record = SessionRecord::new(
            "id-1".into(),
            None,
            "deepwriter".into(),
            "nix".into(),
            "2026-10-03T00:00:00Z".into(),
        );
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-secret".into());
        store.upsert(&record).unwrap();
        let raw: String = store
            .lock()
            .query_row(
                "SELECT record_json FROM sessions WHERE id = 'id-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!raw.contains("glpat-secret"), "{raw}");
        assert!(!raw.contains("GITLAB_TOKEN"), "{raw}");
        assert!(raw.contains("envSealed"));
        assert!(!serde_json::to_string(&store.get("id-1").unwrap().unwrap())
            .unwrap()
            .contains("envSealed"));

        // Reopened, the same runner key opens it; without the key it is gone.
        drop(store);
        let again = SessionStore::open(dir.path()).unwrap();
        assert_eq!(
            again.get("id-1").unwrap().unwrap().env["GITLAB_TOKEN"],
            "glpat-secret"
        );
        drop(again);
        std::fs::remove_file(dir.path().join("runner/identity")).unwrap();
        let rekeyed = SessionStore::open(dir.path()).unwrap();
        assert!(rekeyed.get("id-1").unwrap().unwrap().env.is_empty());
    }

    fn with_secrets(id: &str) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            agent: "deepwriter".into(),
            token_jti: Some("j1".into()),
            env: [("GITLAB_TOKEN".to_string(), "glpat-env".to_string())].into(),
            bag: [("KIT_TOKEN".to_string(), "kit-bag".to_string())].into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_session_listed_without_secrets_cannot_be_written_back() {
        let (_dir, store) = store();
        let mut only_bag = with_secrets("only-bag");
        only_bag.env.clear();
        let mut only_env = with_secrets("only-env");
        only_env.bag.clear();
        for record in [with_secrets("both"), only_bag, only_env] {
            store.upsert(&record).unwrap();
            store.set_home_token(&record.id, "secret", "j2").unwrap();
        }

        let listed = store.list_without_secrets().unwrap();
        assert_eq!(listed.len(), 3);
        for listed in &listed {
            // `upsert(listed)` does not compile (see `ListedSession`); nor
            // does the record inside it get past the store.
            let mut record = listed.as_ref().clone();
            assert!(record.env.is_empty() && record.bag.is_empty());
            assert_eq!(record.home_token, None);
            assert_eq!(record.home_token_jti.as_deref(), Some("j2"));
            record.error = Some("written back".into());
            let error = store.upsert(&record).unwrap_err();
            assert!(error.message.contains("without its secrets"), "{error:?}");
        }

        let kept = store.get("both").unwrap().unwrap();
        assert_eq!(kept.error, None);
        assert_eq!(kept.env, with_secrets("both").env);
        assert_eq!(kept.bag, with_secrets("both").bag);
        let kept = store.get("only-bag").unwrap().unwrap();
        assert_eq!(kept.bag, with_secrets("only-bag").bag);
        let kept = store.get("only-env").unwrap().unwrap();
        assert_eq!(kept.env, with_secrets("only-env").env);
        // The full list still brings everything a caller starts or writes back.
        let full = store.list().unwrap();
        assert_eq!(full[0].env, with_secrets("both").env);
        assert_eq!(full[0].home_token.as_deref(), Some("secret"));
        assert!(store.upsert(&full[0]).unwrap());
    }

    #[test]
    fn a_value_that_does_not_open_is_logged_once_until_it_is_sealed_again() {
        let (dir, store) = store();
        for id in ["s1", "s2"] {
            let mut record = with_secrets(id);
            record.env.clear();
            store.upsert(&record).unwrap();
        }
        drop(store);
        std::fs::remove_file(dir.path().join("runner/identity")).unwrap();
        let store = SessionStore::open(dir.path()).unwrap();
        crate::log::take_lines();

        for _ in 0..5 {
            store.list_without_secrets().unwrap();
        }
        assert!(crate::log::take_lines().is_empty());
        for _ in 0..5 {
            store.list().unwrap();
            store.get("s1").unwrap();
        }
        let lines = crate::log::take_lines();
        assert_eq!(lines.len(), 2, "{lines:?}");
        for (line, id) in lines.iter().zip(["s1", "s2"]) {
            let start = format!("session {id}: cannot open its stored token bag (");
            assert!(line.starts_with(&start), "{line}");
            assert!(line.ends_with("; it starts without it"), "{line}");
        }

        // A start says it every time.
        let record = store.get("s1").unwrap().unwrap();
        for _ in 0..2 {
            crate::session_create::spec_from_record(&record).unwrap();
            let lines = crate::log::take_lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(lines[0].starts_with("session s1 starts without its stored token bag ("));
        }

        // Sealed again with this key it opens; with another one it does not,
        // and that is news.
        store.upsert(&with_secrets("s1")).unwrap();
        assert_eq!(
            store.get("s1").unwrap().unwrap().bag["KIT_TOKEN"],
            "kit-bag"
        );
        assert!(crate::log::take_lines().is_empty());
        store
            .lock()
            .execute(
                "UPDATE sessions SET record_json = json_set(record_json, '$.bagSealed', 'YQ==')
                 WHERE id = 's1'",
                [],
            )
            .unwrap();
        for _ in 0..5 {
            store.list().unwrap();
        }
        let lines = crate::log::take_lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("session s1: cannot open its stored token bag ("));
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

    #[test]
    fn session_usage_keeps_the_last_report_and_goes_with_the_session() {
        let (dir, store) = store();
        let report = |used: u64, at: &str| SessionUsage {
            usage: serde_json::json!({"used": used, "size": 1000}),
            last_request_at: at.into(),
        };
        for id in ["removed", "kept"] {
            store.upsert(&named(id, id)).unwrap();
            store.record_session_usage(id, &report(1, "t1")).unwrap();
            store.record_session_usage(id, &report(2, "t2")).unwrap();
        }
        drop(store);

        let store = SessionStore::open(dir.path()).unwrap();
        let usage = store.session_usage().unwrap();
        assert_eq!(usage.len(), 2);
        assert_eq!(usage["kept"], report(2, "t2"), "it survives a restart");

        store.delete("removed").unwrap();
        store.tombstone("kept", "2026-12-09T10:00:00.000Z").unwrap();
        // The last update of a turn that outlived its session.
        for id in ["removed", "kept"] {
            store.record_session_usage(id, &report(3, "t3")).unwrap();
        }
        assert!(store.session_usage().unwrap().is_empty());
    }

    /// The schema as rig 0.5.10 wrote it, before `deleted_at`.
    const SCHEMA_0_5_10: &str = "
        CREATE TABLE sessions (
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
        CREATE TABLE session_updates (
            session_id TEXT NOT NULL,
            at TEXT NOT NULL,
            update_json TEXT NOT NULL
        );";

    fn has_column(store: &SessionStore, column: &str) -> bool {
        store
            .lock()
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name = ?1",
                params![column],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    }

    #[test]
    fn a_new_database_has_deleted_at() {
        let (_dir, store) = store();
        assert!(has_column(&store, "deleted_at"));
    }

    #[test]
    fn adds_deleted_at_to_an_old_database_and_keeps_its_rows() {
        let dir = tempfile::tempdir().unwrap();
        {
            let conn = rusqlite::Connection::open(dir.path().join("rigdb.sqlite")).unwrap();
            conn.execute_batch(SCHEMA_0_5_10).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, name, agent, backend, status, created_at, record_json)
                 VALUES ('id-1', 'old-1', 'a', 'nix', 'idle', '2026-12-01T00:00:00.000Z', '{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session_updates (session_id, at, update_json)
                 VALUES ('id-1', '2026-12-01T00:00:01.000Z', '{\"sessionUpdate\":\"plan\"}')",
                [],
            )
            .unwrap();
        }
        let store = SessionStore::open(dir.path()).unwrap();
        assert!(has_column(&store, "deleted_at"));
        assert_eq!(store.get_by_name("old-1").unwrap().unwrap().id, "id-1");
        assert_eq!(store.session_updates("id-1").unwrap().len(), 1);
        drop(store);
        // Opening again finds the column and changes nothing.
        let again = SessionStore::open(dir.path()).unwrap();
        assert!(has_column(&again, "deleted_at"));
        assert_eq!(again.list().unwrap().len(), 1);
    }

    fn named(id: &str, name: &str) -> SessionRecord {
        let mut record = SessionRecord::new(
            id.into(),
            Some(name.into()),
            "agency-developer".into(),
            "nix".into(),
            "2026-12-09T09:00:00.000Z".into(),
        );
        record.status = SessionStatus::Idle;
        record
            .env
            .insert("GITLAB_TOKEN".into(), "glpat-secret".into());
        record
    }

    fn chunk(text: &str) -> serde_json::Value {
        serde_json::json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
    }

    fn log_rows(store: &SessionStore, id: &str) -> i64 {
        store
            .lock()
            .query_row(
                "SELECT COUNT(*) FROM session_logs WHERE session_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn a_tombstone_hides_the_session_and_keeps_its_transcript() {
        let (_dir, store) = store();
        store.upsert(&named("id-1", "review-mr-42")).unwrap();
        store
            .append_session_update("id-1", "2026-12-09T09:00:01.000Z", &chunk("ok"))
            .unwrap();
        store
            .import_session_rows(
                "id-1",
                &[],
                &[(
                    "2026-12-09T09:00:01.000Z".into(),
                    "process".into(),
                    "{}".into(),
                )],
            )
            .unwrap();

        assert!(store.tombstone("id-1", "2026-12-10T09:00:00.000Z").unwrap());

        assert!(store.get("id-1").unwrap().is_none());
        assert!(store.get_by_name("review-mr-42").unwrap().is_none());
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.session_updates("id-1").unwrap().len(), 1);
        assert_eq!(log_rows(&store, "id-1"), 0, "process logs go at the delete");
        let (deleted_at, name, status, record_json): (
            Option<String>,
            Option<String>,
            String,
            String,
        ) = store
            .lock()
            .query_row(
                "SELECT deleted_at, name, status, record_json FROM sessions WHERE id = 'id-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(deleted_at.as_deref(), Some("2026-12-10T09:00:00.000Z"));
        assert_eq!(name, None, "the name is free for a new session");
        assert_eq!(status, "stopped");
        assert_eq!(
            record_json, r#"{"name":"review-mr-42"}"#,
            "no sealed env, no work spec"
        );

        // A second tombstone, or one for an unknown id, changes nothing.
        assert!(!store.tombstone("id-1", "2026-12-11T09:00:00.000Z").unwrap());
        assert!(!store.tombstone("nope", "2026-12-11T09:00:00.000Z").unwrap());
    }

    #[test]
    fn purge_tombstones_removes_only_expired_tombstones() {
        let (_dir, store) = store();
        let log = [(
            "2026-12-09T09:00:01.000Z".to_string(),
            "process".to_string(),
            "{}".to_string(),
        )];
        for id in ["old", "edge", "new", "live"] {
            store.upsert(&named(id, id)).unwrap();
            store
                .append_session_update(id, "2026-12-09T09:00:01.000Z", &chunk("ok"))
                .unwrap();
            store.import_session_rows(id, &[], &log).unwrap();
        }
        assert!(store.tombstone("old", "2026-12-10T08:00:00.000Z").unwrap());
        assert!(store.tombstone("edge", "2026-12-10T09:00:00.000Z").unwrap());
        assert!(store.tombstone("new", "2026-12-10T10:00:00.000Z").unwrap());
        // A stream still running appends a log row after the delete.
        store.import_session_rows("old", &[], &log).unwrap();

        let purged = store.purge_tombstones("2026-12-10T09:00:00.000Z").unwrap();

        assert_eq!(purged, 2, "older than the cutoff, and equal to it");
        for id in ["old", "edge"] {
            assert!(!store.is_tombstone(id).unwrap());
            assert!(store.session_updates(id).unwrap().is_empty());
            assert_eq!(log_rows(&store, id), 0);
        }
        assert!(store.is_tombstone("new").unwrap());
        assert_eq!(store.session_updates("new").unwrap().len(), 1);
        assert!(store.get("live").unwrap().is_some());
        assert_eq!(store.session_updates("live").unwrap().len(), 1);
        assert_eq!(log_rows(&store, "live"), 1);
    }

    #[test]
    fn a_transcript_is_served_live_and_after_a_tombstone_in_append_order() {
        let (_dir, store) = store();
        store.upsert(&named("id-1", "review-mr-42")).unwrap();
        // Appended out of time order: the transcript keeps append order.
        store
            .append_session_update("id-1", "2026-12-09T09:00:02.000Z", &chunk("b"))
            .unwrap();
        store
            .append_session_update("id-1", "2026-12-09T09:00:01.000Z", &chunk("a"))
            .unwrap();

        let live = store.transcript("id-1").unwrap().unwrap();
        assert_eq!(live.session_id, "id-1");
        assert_eq!(live.name.as_deref(), Some("review-mr-42"));
        assert_eq!(live.agent, "agency-developer");
        assert_eq!(live.status, "idle");
        assert_eq!(live.created_at, "2026-12-09T09:00:00.000Z");
        assert_eq!(live.deleted_at, None);
        let ats: Vec<&str> = live.updates.iter().map(|u| u.at.as_str()).collect();
        assert_eq!(
            ats,
            ["2026-12-09T09:00:02.000Z", "2026-12-09T09:00:01.000Z"]
        );
        assert_eq!(live.updates[0].update, chunk("b"));

        store.tombstone("id-1", "2026-12-10T09:00:00.000Z").unwrap();
        let kept = store.transcript("id-1").unwrap().unwrap();
        assert_eq!(kept.name.as_deref(), Some("review-mr-42"));
        assert_eq!(kept.status, "stopped");
        assert_eq!(kept.deleted_at.as_deref(), Some("2026-12-10T09:00:00.000Z"));
        assert_eq!(kept.updates, live.updates);

        assert!(store.transcript("unknown").unwrap().is_none());
        assert_eq!(
            store.purge_tombstones("2026-12-10T09:00:00.000Z").unwrap(),
            1
        );
        assert!(store.transcript("id-1").unwrap().is_none());
    }

    #[test]
    fn a_name_is_taken_whatever_its_session_does_until_it_is_deleted() {
        let (_dir, store) = store();
        for (id, status) in [
            ("running", SessionStatus::Running),
            ("failed", SessionStatus::Failed),
            ("recycled", SessionStatus::Recycled),
            ("deleted", SessionStatus::Idle),
        ] {
            let mut record = named(id, id);
            record.status = status;
            store.upsert(&record).unwrap();
        }
        store
            .upsert(&SessionRecord {
                id: "unnamed".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .tombstone("deleted", "2026-12-10T09:00:00.000Z")
            .unwrap();
        let taken = ["running", "failed", "recycled"].map(str::to_string);
        assert_eq!(store.names().unwrap(), taken.into());
    }

    #[test]
    fn a_name_taken_between_check_and_write_already_exists() {
        // Clients that agree on a name look for "already exists" to find out
        // that another one was first.
        let (_dir, store) = store();
        store.upsert(&named("id-1", "shared")).unwrap();
        let error = store.upsert(&named("id-2", "shared")).unwrap_err();
        assert_eq!(error.message, "session name 'shared' already exists");
        assert_eq!(store.get_by_name("shared").unwrap().unwrap().id, "id-1");
    }

    #[test]
    fn an_upsert_never_revives_a_tombstone() {
        let (_dir, store) = store();
        let mut record = named("id-1", "review-mr-42");
        store.upsert(&record).unwrap();
        store.tombstone("id-1", "2026-12-10T09:00:00.000Z").unwrap();
        // A create or failure that settles after the delete writes the record.
        record.status = SessionStatus::Failed;
        store.upsert(&record).unwrap();
        assert!(store.get("id-1").unwrap().is_none());
        let status: String = store
            .lock()
            .query_row("SELECT status FROM sessions WHERE id = 'id-1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(status, "stopped");
        // And it did not take the name back.
        store.upsert(&named("id-2", "review-mr-42")).unwrap();
    }

    type AtABreak = Box<dyn Fn(&SessionStore)>;

    thread_local! {
        /// What a test does at each break of a long write on its own thread.
        static AT_A_BREAK: RefCell<Option<AtABreak>> = const { RefCell::new(None) };
    }

    pub(super) fn at_a_break(store: &SessionStore) {
        AT_A_BREAK.with_borrow(|run| {
            if let Some(run) = run {
                run(store);
            }
        });
    }

    #[test]
    fn a_long_session_goes_in_parts_and_no_reader_finds_half_of_it() {
        let (_dir, store) = store();
        let rows = 40 * ROWS_AT_A_TIME;
        let update = |i: usize| ("t".to_string(), chunk(&i.to_string()).to_string());
        let updates: Vec<_> = (0..rows).map(update).collect();
        for id in ["deleted", "purged", "stays"] {
            store.upsert(&named(id, id)).unwrap();
            store.import_session_rows(id, &updates, &[]).unwrap();
        }
        store
            .tombstone("purged", "2026-12-10T09:00:00.000Z")
            .unwrap();
        for id in ["deleted", "purged"] {
            // Without the session's own row nothing would find the rest again.
            let left = move |store: &SessionStore| -> usize {
                let sql = "SELECT COUNT(*), EXISTS (SELECT 1 FROM sessions WHERE id = ?1)
                           FROM session_updates WHERE session_id = ?1";
                let read = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?));
                let (left, known) = store.lock().query_row(sql, params![id], read).unwrap();
                assert!(
                    known || left == 0,
                    "{id}: {left} rows of a session that is gone"
                );
                left
            };
            let reads = Rc::new(RefCell::new(Vec::new()));
            let seen = reads.clone();
            let read = move |store: &SessionStore| {
                // Whoever waits for the connection gets it here.
                assert!(store.conn.try_lock().is_ok(), "{id}: not free");
                assert!(store.transcript(id).unwrap().is_none());
                seen.borrow_mut().push(left(store));
            };
            AT_A_BREAK.set(Some(Box::new(read)));
            match id {
                "deleted" => assert!(store.delete(id).unwrap()),
                _ => assert_eq!(store.purge_tombstones("2027").unwrap(), 1),
            }
            AT_A_BREAK.set(None);
            let after_each: Vec<_> = (0..40).rev().map(|n| n * ROWS_AT_A_TIME).collect();
            assert_eq!(*reads.borrow(), after_each, "{id}");
            assert_eq!(left(&store), 0);
        }
        assert_eq!(store.session_updates("stays").unwrap().len(), rows);
    }

    /// A long write moves its log into the database between its parts. Left to
    /// the writer that finds 64 MB in it, everybody waits for that.
    #[test]
    fn a_long_import_moves_its_log_into_the_database() {
        let (dir, store) = store();
        let rows = vec![("t".to_string(), "x".repeat(4000)); 8_000];
        store.import_session_rows("a", &rows, &[]).unwrap();
        let database = std::fs::metadata(dir.path().join("rigdb.sqlite")).unwrap();
        // Two checkpoints of about 16 MB; this log is too short for a writer's.
        assert!(database.len() > 24 << 20, "{}", database.len());
    }

    #[test]
    fn every_row_of_an_export_comes_once_and_in_order_whatever_the_page_size() {
        let (_dir, store) = store();
        for rows in [
            0,
            1,
            ROWS_AT_A_TIME - 1,
            ROWS_AT_A_TIME,
            ROWS_AT_A_TIME + 1,
            250,
        ] {
            let id = format!("s{rows}");
            let updates: Vec<_> = (0..rows)
                .map(|i| (i.to_string(), format!("u{i}")))
                .collect();
            let logs: Vec<_> = (0..rows)
                .map(|i| (i.to_string(), "process".to_string(), format!("l{i}")))
                .collect();
            store.import_session_rows(&id, &updates, &logs).unwrap();
            let (mut read, mut read_logs) = (Vec::new(), Vec::new());
            let row = |at: &str, json: &str| {
                // The connection is free: another session writes.
                store
                    .append_session_update("other", at, &chunk(json))
                    .unwrap();
                read.push((at.to_string(), json.to_string()));
                Ok(())
            };
            store.each_session_update_row(&id, row).unwrap();
            let log = |at: &str, stream: &str, json: &str| {
                read_logs.push((at.to_string(), stream.to_string(), json.to_string()));
                Ok(())
            };
            store.each_session_log_row(&id, log).unwrap();
            assert!(read == updates && read_logs == logs, "{rows} rows");
        }
    }

    #[test]
    fn an_import_that_fails_leaves_no_rows() {
        let (_dir, store) = store();
        let sql = "CREATE TRIGGER full BEFORE INSERT ON session_logs
                   BEGIN SELECT RAISE(ABORT, 'disk full'); END";
        store.lock().execute_batch(sql).unwrap();
        let updates = vec![("t".to_string(), "{}".to_string()); 250];
        let logs = [("t".to_string(), "process".to_string(), "{}".to_string())];
        let error = store.import_session_rows("s", &updates, &logs).unwrap_err();
        assert!(error.message.contains("disk full"), "{}", error.message);
        assert!(store.session_updates("s").unwrap().is_empty());
    }

    #[test]
    fn a_delete_that_was_cut_short_is_finished_by_the_next_pass() {
        let (_dir, store) = store();
        store.upsert(&named("id-1", "review-mr-42")).unwrap();
        store
            .append_session_update("id-1", "t", &chunk("a"))
            .unwrap();
        // The state `delete` leaves when the runtime stops after its first step.
        let sql = "UPDATE sessions SET deleted_at = '9999', name = NULL, status = 'purging'";
        store.lock().execute(sql, []).unwrap();
        assert!(store.transcript("id-1").unwrap().is_none());
        assert!(store.get("id-1").unwrap().is_none());
        store.upsert(&named("id-2", "review-mr-42")).unwrap();
        assert_eq!(store.purge_tombstones("2026").unwrap(), 1);
        assert!(store.session_updates("id-1").unwrap().is_empty());
        assert!(!store.is_tombstone("id-1").unwrap());
        assert!(store.get("id-2").unwrap().is_some());
    }

    #[test]
    fn a_late_upsert_after_the_name_was_taken_again_changes_nothing() {
        // The order a create that settles after the delete meets in practice:
        // the name is reused first, then the old id writes with its old name.
        // The `ON CONFLICT(id)` target is checked before `name UNIQUE`, so the
        // guarded update skips the row instead of failing on the name.
        let (_dir, store) = store();
        let mut old = named("id-1", "review-mr-42");
        store.upsert(&old).unwrap();
        store.tombstone("id-1", "2026-12-10T09:00:00.000Z").unwrap();
        store.upsert(&named("id-2", "review-mr-42")).unwrap();

        old.status = SessionStatus::Idle;
        assert!(
            !store.upsert(&old).unwrap(),
            "the tombstone refuses the write"
        );

        assert_eq!(
            store.get_by_name("review-mr-42").unwrap().unwrap().id,
            "id-2"
        );
        let (name, status): (Option<String>, String) = store
            .lock()
            .query_row(
                "SELECT name, status FROM sessions WHERE id = 'id-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(name, None);
        assert_eq!(status, "stopped");
    }

    #[test]
    fn delete_still_removes_the_row_transcript_and_logs() {
        // Retention 0 is today's behaviour; this pins it.
        let (_dir, store) = store();
        store.upsert(&named("id-1", "review-mr-42")).unwrap();
        store
            .append_session_update("id-1", "2026-12-09T09:00:01.000Z", &chunk("ok"))
            .unwrap();
        store
            .import_session_rows("id-1", &[], &[("t".into(), "process".into(), "{}".into())])
            .unwrap();
        assert!(store.delete("id-1").unwrap());
        assert!(store.session_updates("id-1").unwrap().is_empty());
        assert_eq!(log_rows(&store, "id-1"), 0);
        let rows: i64 = store
            .lock()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    /// A record this runtime cannot read still holds its token.
    #[test]
    fn held_home_tokens_are_read_from_every_live_row_or_not_at_all() {
        let (_dir, store) = store();
        for id in ["h1", "h2", "gone", "plain"] {
            let record = SessionRecord {
                id: id.into(),
                ..Default::default()
            };
            store.upsert(&record).unwrap();
            if id != "plain" {
                store.set_home_token(id, "secret", id).unwrap();
            }
        }
        store.tombstone("gone", "2026-12-27T00:00:00.000Z").unwrap();
        let set = |json: &str| {
            let sql = format!("UPDATE sessions SET record_json = {json} WHERE id = 'h2'");
            assert_eq!(store.lock().execute(&sql, []).unwrap(), 1);
        };
        set("json_set(record_json, '$.status', 'unknown-to-this-runtime')");
        let held = store.held_home_tokens().unwrap();
        assert_eq!(held, ["h1", "h2"].map(String::from).into());
        set("'{'");
        assert!(store.held_home_tokens().is_err());
    }

    /// The log goes into the database while the store's connection is taken, and
    /// the next write starts it over: SQLite's own checkpoint has nothing to do.
    #[test]
    fn a_checkpoint_beside_the_store_empties_its_log() {
        let (dir, store) = store();
        let log = dir.path().join("rigdb.sqlite-wal");
        let database = dir.path().join("rigdb.sqlite");
        let size = |path: &Path| std::fs::metadata(path).unwrap().len();
        let text = serde_json::json!("x".repeat(4000));
        let add = || store.append_session_update("a", "t", &text).unwrap();
        let rows = 2_500;
        (0..rows).for_each(|_| assert!(add() > 0));
        assert!(size(&log) > LOG_BYTES);
        assert!(size(&database) < rows * 4000, "a writer did it");
        let beside = connect(&database).unwrap();
        {
            let _taken = store.lock();
            checkpoint(&beside);
        }
        assert!(size(&database) > rows * 4000, "the rows are not in it");
        add();
        assert!(size(&log) <= LOG_BYTES, "the log did not start over");
        assert_eq!(store.session_updates("a").unwrap().len() as u64, rows + 1);
    }
}
