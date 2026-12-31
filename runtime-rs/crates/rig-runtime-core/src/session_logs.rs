//! Per-session ring buffers for ACP (session) and process stdout/stderr.
//! Ported from `runtime/src/session-logs.ts`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use rig_core::core::time::now_rfc3339_millis;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::session_part::{SessionPartKind, SessionToolPart};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    Session,
    Process,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessChannel {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogCategory {
    Runtime,
    Harness,
    Service,
    Trigger,
}

pub const LOG_CATEGORIES: [LogCategory; 4] = [
    LogCategory::Runtime,
    LogCategory::Harness,
    LogCategory::Service,
    LogCategory::Trigger,
];

pub const DEFAULT_LOG_CATEGORY: LogCategory = LogCategory::Runtime;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFrame {
    pub stream: LogStream,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<ProcessChannel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<LogCategory>,
    pub text: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<SessionPartKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<SessionToolPart>,
}

/// Fields accepted by [`SessionLogStore::append`]. `at` defaults to now.
#[derive(Debug, Clone)]
pub struct LogAppend {
    pub stream: LogStream,
    pub channel: Option<ProcessChannel>,
    pub category: Option<LogCategory>,
    pub text: String,
    pub at: Option<String>,
    pub kind: Option<SessionPartKind>,
    pub tool: Option<SessionToolPart>,
}

impl LogAppend {
    pub fn process(channel: ProcessChannel, text: impl Into<String>) -> Self {
        Self {
            stream: LogStream::Process,
            channel: Some(channel),
            category: None,
            text: text.into(),
            at: None,
            kind: None,
            tool: None,
        }
    }

    pub fn category(mut self, category: LogCategory) -> Self {
        self.category = Some(category);
        self
    }
}

const DEFAULT_MAX_BYTES: usize = 1_500_000;

/// Most frames one ring keeps, whatever their size. The byte budget counts
/// only `text`, so token-sized ACP chunks and tool frames with no text would
/// otherwise pile up without bound.
const MAX_FRAMES: usize = 20_000;

#[derive(Default)]
struct Bucket {
    frames: VecDeque<LogFrame>,
    bytes: usize,
}

struct Inner {
    max_bytes: usize,
    buckets: HashMap<String, Bucket>,
    /// Sessions whose stored frames have been pulled into `buckets`.
    loaded: HashSet<String>,
    senders: HashMap<String, broadcast::Sender<LogFrame>>,
    store: Option<crate::store::SessionStore>,
}

#[derive(Clone)]
pub struct SessionLogStore {
    inner: Arc<Mutex<Inner>>,
}

impl Default for SessionLogStore {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_BYTES)
    }
}

impl SessionLogStore {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                max_bytes,
                buckets: HashMap::new(),
                loaded: HashSet::new(),
                senders: HashMap::new(),
                store: None,
            })),
        }
    }

    /// Attach the durable store so process frames persist across restarts.
    pub fn set_store(&self, store: crate::store::SessionStore) {
        self.inner.lock().expect("session log store").store = Some(store);
    }

    /// Append a frame to a session's ring, dropping the oldest frames past the
    /// byte budget or the frame cap.
    ///
    /// Every session's ring sits behind the one `inner` lock, so this must stay
    /// cheap: the ring is a `VecDeque` because evicting from the front of a
    /// `Vec` moved every remaining frame, and a large chunk landing in a full
    /// ring of tiny frames held the lock for seconds while every tokio worker
    /// that logged (and `/healthz` behind them) waited.
    fn push_trimmed(bucket: &mut Bucket, max_bytes: usize, frame: LogFrame) {
        bucket.bytes += frame.text.len();
        bucket.frames.push_back(frame);
        while bucket.bytes > max_bytes || bucket.frames.len() > MAX_FRAMES {
            let Some(dropped) = bucket.frames.pop_front() else {
                break;
            };
            bucket.bytes = bucket.bytes.saturating_sub(dropped.text.len());
        }
    }

    /// Pull a session's stored frames into its ring, once.
    ///
    /// The runtime used to replay every session's logs at startup, which read
    /// the whole `session_logs` table into memory (and into one intermediate
    /// `Vec`) before the per-session budget trimmed it. Frames are streamed in
    /// when a client attaches instead, through the `idx_session_logs_session`
    /// index. Only the newest frames that fit the ring are read, so the read
    /// costs the ring rather than the session's history.
    fn ensure_loaded(inner: &mut Inner, session_id: &str) {
        if inner.loaded.contains(session_id) {
            return;
        }
        let Some(store) = inner.store.clone() else {
            inner.loaded.insert(session_id.to_string());
            return;
        };
        let max_bytes = inner.max_bytes;
        let mut bucket = inner.buckets.remove(session_id).unwrap_or_default();
        let read = match store.tail_session_log_frames(session_id, max_bytes) {
            Ok(frames) => {
                for frame in frames {
                    Self::push_trimmed(&mut bucket, max_bytes, frame);
                }
                true
            }
            Err(_) => false,
        };
        inner.buckets.insert(session_id.to_string(), bucket);
        // A failed read leaves the session unloaded (and drops whatever it
        // managed to stream) so the next attach retries instead of serving a
        // log that silently stopped where the read failed.
        if read {
            inner.loaded.insert(session_id.to_string());
        }
    }

    pub fn append(&self, session_id: &str, mut frame: LogAppend) -> LogFrame {
        let category = frame.category.or(match frame.stream {
            LogStream::Process => Some(DEFAULT_LOG_CATEGORY),
            LogStream::Session => None,
        });
        let item = LogFrame {
            stream: frame.stream,
            channel: frame.channel,
            category,
            text: std::mem::take(&mut frame.text),
            at: frame.at.unwrap_or_else(now_rfc3339_millis),
            kind: frame.kind,
            tool: frame.tool,
        };
        let store = {
            let mut inner = self.inner.lock().expect("session log store");
            // Persisted frames first, so the ring stays in append order.
            Self::ensure_loaded(&mut inner, session_id);
            let max_bytes = inner.max_bytes;
            let bucket = inner.buckets.entry(session_id.to_string()).or_default();
            Self::push_trimmed(bucket, max_bytes, item.clone());
            if let Some(sender) = inner.senders.get(session_id) {
                let _ = sender.send(item.clone());
            }
            inner.store.clone()
        };
        // Persist process frames outside the log-store lock.
        if let Some(store) = &store {
            if item.stream == LogStream::Process {
                let _ = store.append_log_frame(session_id, &item);
            }
        }
        item
    }

    pub fn backlog(&self, session_id: &str, stream: Option<LogStream>) -> Vec<LogFrame> {
        let mut inner = self.inner.lock().expect("session log store");
        Self::ensure_loaded(&mut inner, session_id);
        let Some(bucket) = inner.buckets.get(session_id) else {
            return Vec::new();
        };
        bucket
            .frames
            .iter()
            .filter(|f| stream.is_none_or(|stream| f.stream == stream))
            .cloned()
            .collect()
    }

    pub fn subscribe(&self, session_id: &str) -> broadcast::Receiver<LogFrame> {
        let mut inner = self.inner.lock().expect("session log store");
        Self::ensure_loaded(&mut inner, session_id);
        inner
            .senders
            .entry(session_id.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe()
    }

    /// Free the rings of parked sessions: up to 1.5 MB of text each, and several
    /// times that in small frames. The next reader gets the process frames from
    /// the store again. The ACP frames are not stored: they go as they would
    /// with a restart, and the transcript has what they said. An open log page
    /// keeps following. Call it off the async workers: a ring has thousands of
    /// frames to free.
    pub fn release(&self, sessions: &[String]) {
        let mut rings: Vec<Bucket> = Vec::new();
        let mut inner = self.inner.lock().expect("session log store");
        if inner.store.is_none() {
            return;
        }
        for id in sessions {
            rings.extend(inner.buckets.remove(id));
            inner.loaded.remove(id);
            if inner
                .senders
                .get(id)
                .is_some_and(|sender| sender.receiver_count() == 0)
            {
                inner.senders.remove(id);
            }
        }
        // Every session that logs waits for the lock, so the rings go after it.
        drop(inner);
    }

    pub fn clear(&self, session_id: &str) {
        let mut inner = self.inner.lock().expect("session log store");
        inner.buckets.remove(session_id);
        inner.loaded.remove(session_id);
        inner.senders.remove(session_id);
    }
}

static SHARED: OnceLock<SessionLogStore> = OnceLock::new();

pub fn session_log_store() -> &'static SessionLogStore {
    SHARED.get_or_init(SessionLogStore::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_process_frames_with_default_category() {
        let store = SessionLogStore::new(1024);
        let frame = store.append("s1", LogAppend::process(ProcessChannel::Stdout, "hello\n"));
        assert_eq!(frame.category, Some(LogCategory::Runtime));
        assert_eq!(store.backlog("s1", None).len(), 1);
        assert_eq!(store.backlog("s1", Some(LogStream::Process)).len(), 1);
        assert_eq!(store.backlog("s1", Some(LogStream::Session)).len(), 0);
    }

    #[test]
    fn trims_oldest_frames_over_the_byte_budget() {
        let store = SessionLogStore::new(5);
        store.append("s1", LogAppend::process(ProcessChannel::Stdout, "12345"));
        store.append("s1", LogAppend::process(ProcessChannel::Stdout, "abcde"));
        let frames = store.backlog("s1", None);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "abcde");
    }

    #[test]
    fn caps_frames_without_text_and_keeps_the_newest_in_order() {
        let store = SessionLogStore::new(1_000_000);
        for i in 0..MAX_FRAMES + 10 {
            let mut frame = LogAppend::process(ProcessChannel::Stdout, "");
            frame.at = Some(i.to_string());
            store.append("s1", frame);
        }
        let frames = store.backlog("s1", None);
        assert_eq!(frames.len(), MAX_FRAMES);
        assert_eq!(frames[0].at, "10");
        assert_eq!(frames[MAX_FRAMES - 1].at, (MAX_FRAMES + 9).to_string());
    }

    #[test]
    fn a_large_frame_into_a_full_ring_of_tiny_frames_trims_fast() {
        // Token-sized frames under a large byte budget; each 1 kB frame then
        // evicts 1000 of them. With no frame cap and a `Vec` shifted per
        // eviction, this took seconds under the lock every session shares.
        let store = SessionLogStore::new(5 * MAX_FRAMES);
        for _ in 0..5 * MAX_FRAMES {
            store.append("s1", LogAppend::process(ProcessChannel::Stdout, "x"));
        }
        let big = "y".repeat(1000);
        let started = std::time::Instant::now();
        for _ in 0..20 {
            store.append(
                "s1",
                LogAppend::process(ProcessChannel::Stdout, big.clone()),
            );
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "trimming took {:?}",
            started.elapsed()
        );
        let frames = store.backlog("s1", None);
        let bytes: usize = frames.iter().map(|f| f.text.len()).sum();
        assert!(bytes <= 5 * MAX_FRAMES);
        assert!(frames.len() <= MAX_FRAMES);
        assert_eq!(frames.last().unwrap().text, big);
    }

    #[test]
    fn a_restarted_store_reads_a_sessions_frames_on_first_attach() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::store::SessionStore::open(dir.path()).unwrap();
        let before = SessionLogStore::new(1024);
        before.set_store(db.clone());
        before.append("s1", LogAppend::process(ProcessChannel::Stdout, "one\n"));
        before.append("s1", LogAppend::process(ProcessChannel::Stdout, "two\n"));
        before.append("s2", LogAppend::process(ProcessChannel::Stdout, "other\n"));

        // A fresh store starts empty: nothing replays at startup.
        let after = SessionLogStore::new(1024);
        after.set_store(db.clone());

        let frames = after.backlog("s1", None);
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0].text, "one\n");
        assert_eq!(frames[1].text, "two\n");
        // Only the attached session was read.
        assert!(after.inner.lock().unwrap().loaded.contains("s1"));
        assert!(!after.inner.lock().unwrap().loaded.contains("s2"));

        // A frame appended after the load lands behind the persisted ones.
        after.append("s1", LogAppend::process(ProcessChannel::Stdout, "three\n"));
        let texts: Vec<String> = after
            .backlog("s1", Some(LogStream::Process))
            .into_iter()
            .map(|frame| frame.text)
            .collect();
        assert_eq!(texts, ["one\n", "two\n", "three\n"]);
    }

    #[test]
    fn a_restarted_store_reads_only_the_tail_that_fits_the_ring() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::store::SessionStore::open(dir.path()).unwrap();
        let before = SessionLogStore::new(1_000_000);
        before.set_store(db.clone());
        for i in 0..100 {
            before.append(
                "s1",
                LogAppend::process(ProcessChannel::Stdout, format!("{i:04}\n")),
            );
        }

        // Each frame is 5 bytes; a 12-byte ring keeps the newest two, exactly
        // what replaying the whole history through the ring would keep.
        let after = SessionLogStore::new(12);
        after.set_store(db.clone());
        let texts: Vec<String> = after
            .backlog("s1", None)
            .into_iter()
            .map(|frame| frame.text)
            .collect();
        assert_eq!(texts, ["0098\n", "0099\n"]);

        // The store read stops just past the budget instead of at the start.
        let tail = db.tail_session_log_frames("s1", 12).unwrap();
        let tail: Vec<&str> = tail.iter().map(|frame| frame.text.as_str()).collect();
        assert_eq!(tail, ["0097\n", "0098\n", "0099\n"]);
    }

    #[test]
    fn a_released_ring_is_read_again_and_its_open_page_keeps_following() {
        let line = |text: &str| LogAppend::process(ProcessChannel::Stdout, text);
        let texts = |store: &SessionLogStore, id: &str| -> Vec<String> {
            let frames = store.backlog(id, None);
            frames.into_iter().map(|frame| frame.text).collect()
        };
        let dir = tempfile::tempdir().unwrap();
        let store = SessionLogStore::new(1024);
        store.append("s1", line("unstored\n"));
        store.release(&["s1".to_string()]);
        assert_eq!(texts(&store, "s1"), ["unstored\n"], "no store to read from");

        let store = SessionLogStore::new(1024);
        store.set_store(crate::store::SessionStore::open(dir.path()).unwrap());
        for id in ["s1", "s2", "live"] {
            store.append(id, line("one\n"));
        }
        let mut page = store.subscribe("s1");
        drop(store.subscribe("s2"));
        store.release(&["s1", "s2", "unknown"].map(str::to_string));
        {
            let inner = store.inner.lock().unwrap();
            let held: Vec<&String> = inner.buckets.keys().collect();
            assert_eq!(held, ["live"]);
            assert!(!inner.senders.contains_key("s2"));
        }
        store.append("s1", line("two\n"));
        assert_eq!(page.try_recv().unwrap().text, "two\n");
        assert_eq!(texts(&store, "s1"), ["one\n", "two\n"]);
    }

    #[test]
    fn clearing_a_session_forgets_that_it_was_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::store::SessionStore::open(dir.path()).unwrap();
        let store = SessionLogStore::new(1024);
        store.set_store(db);
        store.append("s1", LogAppend::process(ProcessChannel::Stdout, "kept\n"));
        assert!(store.inner.lock().unwrap().loaded.contains("s1"));

        store.clear("s1");
        let inner = store.inner.lock().unwrap();
        assert!(!inner.loaded.contains("s1"));
        assert!(!inner.buckets.contains_key("s1"));
        drop(inner);

        // The next attach re-reads instead of trusting a stale "already loaded".
        assert_eq!(store.backlog("s1", None).len(), 1);
    }
}
