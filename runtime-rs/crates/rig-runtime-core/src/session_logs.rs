//! Per-session ring buffers for ACP (session) and process stdout/stderr.
//! Ported from `runtime/src/session-logs.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::session_part::{session_part_from_acp, SessionPartKind, SessionToolPart};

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

#[derive(Default)]
struct Bucket {
    frames: Vec<LogFrame>,
    bytes: usize,
}

struct Inner {
    max_bytes: usize,
    buckets: HashMap<String, Bucket>,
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
                senders: HashMap::new(),
                store: None,
            })),
        }
    }

    /// Attach the durable store so process frames persist across restarts.
    pub fn set_store(&self, store: crate::store::SessionStore) {
        self.inner.lock().expect("session log store").store = Some(store);
    }

    /// Restore a persisted frame into the in-memory ring buffer (recovery).
    pub fn restore(&self, session_id: &str, frame: LogFrame) {
        let mut inner = self.inner.lock().expect("session log store");
        let max_bytes = inner.max_bytes;
        let bucket = inner.buckets.entry(session_id.to_string()).or_default();
        bucket.bytes += frame.text.len();
        bucket.frames.push(frame);
        while bucket.bytes > max_bytes && !bucket.frames.is_empty() {
            let dropped = bucket.frames.remove(0);
            bucket.bytes = bucket.bytes.saturating_sub(dropped.text.len());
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
            at: frame.at.unwrap_or_else(|| {
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            }),
            kind: frame.kind,
            tool: frame.tool,
        };
        let store = {
            let mut inner = self.inner.lock().expect("session log store");
            let max_bytes = inner.max_bytes;
            let bucket = inner.buckets.entry(session_id.to_string()).or_default();
            bucket.bytes += item.text.len();
            bucket.frames.push(item.clone());
            while bucket.bytes > max_bytes && !bucket.frames.is_empty() {
                let dropped = bucket.frames.remove(0);
                bucket.bytes = bucket.bytes.saturating_sub(dropped.text.len());
            }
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
        let inner = self.inner.lock().expect("session log store");
        let frames = inner
            .buckets
            .get(session_id)
            .map(|bucket| bucket.frames.as_slice())
            .unwrap_or(&[]);
        match stream {
            Some(stream) => frames
                .iter()
                .filter(|f| f.stream == stream)
                .cloned()
                .collect(),
            None => frames.to_vec(),
        }
    }

    pub fn subscribe(&self, session_id: &str) -> broadcast::Receiver<LogFrame> {
        let mut inner = self.inner.lock().expect("session log store");
        inner
            .senders
            .entry(session_id.to_string())
            .or_insert_with(|| broadcast::channel(1024).0)
            .subscribe()
    }

    pub fn clear(&self, session_id: &str) {
        let mut inner = self.inner.lock().expect("session log store");
        inner.buckets.remove(session_id);
        inner.senders.remove(session_id);
    }

    /// Append an ACP update as a `session` frame.
    pub fn append_acp(&self, session_id: &str, update: &serde_json::Value) -> LogFrame {
        let part = session_part_from_acp(update);
        self.append(
            session_id,
            LogAppend {
                stream: LogStream::Session,
                channel: None,
                category: None,
                text: part.text,
                at: None,
                kind: Some(part.kind),
                tool: part.tool,
            },
        )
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
}
