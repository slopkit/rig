//! Session-scoped context: a JSON object persisted at `context.json` in the
//! session home, deep-merged by triggers and read by tools and other triggers.
//!
//! A trigger returns `{ prompt, contextOverrides? }`. The overrides are
//! deep-merged into the persisted object here; the full object is then passed
//! to Flue as `{ prompt, context }` and exposed to tools at `context.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

const CONTEXT_FILE: &str = "context.json";

fn locks() -> &'static Mutex<HashMap<PathBuf, Arc<std::sync::Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<std::sync::Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_for(home: &Path) -> Arc<std::sync::Mutex<()>> {
    let mut map = locks().lock().expect("context locks");
    map.entry(home.to_path_buf())
        .or_insert_with(|| Arc::new(std::sync::Mutex::new(())))
        .clone()
}

/// Read the persisted context, defaulting to `{}` when absent or malformed.
pub fn read_session_context(home: &Path) -> Value {
    match crate::beneath::read_home_text(home, CONTEXT_FILE) {
        Ok(text) => serde_json::from_str(&text).unwrap_or(Value::Object(serde_json::Map::new())),
        Err(_) => Value::Object(serde_json::Map::new()),
    }
}

/// Deep-merge `overrides` into the persisted context and atomically rewrite
/// `context.json`, returning the new full context. Only object overrides are
/// merged; anything else leaves the context untouched.
pub fn merge_session_context(home: &Path, overrides: Option<&Value>) -> Value {
    let lock = lock_for(home);
    let _guard = lock.lock().expect("context lock poisoned");
    let mut current = read_session_context(home);
    let Some(overrides) = overrides else {
        return current;
    };
    let Value::Object(map) = overrides else {
        return current;
    };
    if map.is_empty() {
        return current;
    }
    deep_merge(&mut current, overrides);
    write_session_context(home, &current);
    current
}

fn write_session_context(home: &Path, context: &Value) {
    let text = serde_json::to_string(context).unwrap_or_else(|_| "{}".to_string());
    // A new file renamed over the old one, by descriptor: a concurrent reader
    // never sees half, and a link the session put there is replaced, never
    // written through.
    if let Ok(root) = crate::beneath::Root::open(home) {
        let _ = root.write_file(std::path::Path::new(CONTEXT_FILE), text.as_bytes(), 0o644);
    }
}

/// Recursively merge JSON objects; any non-object value replaces the prior one.
pub fn deep_merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t), Value::Object(p)) => {
            for (key, value) in p {
                match t.get_mut(key) {
                    Some(existing) => deep_merge(existing, value),
                    None => {
                        t.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (t, p) => *t = p.clone(),
    }
}

/// Whether a context key names a secret, so its value must not leave the host.
fn key_is_secret(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "private_key",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Deep-copy `context` with secret-looking values replaced by a marker, keeping
/// the key so the client still sees *which* values were withheld.
pub fn redact_secrets(context: &Value) -> Value {
    match context {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let redacted = if key_is_secret(key) {
                        Value::String("[redacted]".to_string())
                    } else {
                        redact_secrets(value)
                    };
                    (key.clone(), redacted)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_secrets).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deep_merge_merges_objects_and_replaces_scalars() {
        let mut target = json!({"a": 1, "nested": {"x": 1, "y": 2}, "arr": [1, 2]});
        deep_merge(
            &mut target,
            &json!({"a": 2, "nested": {"y": 3, "z": 4}, "arr": [9], "new": true}),
        );
        assert_eq!(
            target,
            json!({"a": 2, "nested": {"x": 1, "y": 3, "z": 4}, "arr": [9], "new": true})
        );
    }

    #[test]
    fn merge_roundtrips_through_the_file() {
        let dir = std::env::temp_dir().join(format!("rig-ctx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = merge_session_context(&dir, Some(&json!({"projectId": "7", "mrIid": 42})));
        let _ = merge_session_context(&dir, Some(&json!({"role": "planner", "nested": {"a": 1}})));
        let context = read_session_context(&dir);
        assert_eq!(
            context,
            json!({"projectId": "7", "mrIid": 42, "role": "planner", "nested": {"a": 1}})
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn redact_secrets_keeps_keys_and_recurses() {
        let value = json!({
            "projectId": 7,
            "gitlabToken": "glpat-secret",
            "nested": {"api_key": "k", "safe": "ok"},
            "list": [{"password": "p"}, "plain"]
        });
        assert_eq!(
            redact_secrets(&value),
            json!({
                "projectId": 7,
                "gitlabToken": "[redacted]",
                "nested": {"api_key": "[redacted]", "safe": "ok"},
                "list": [{"password": "[redacted]"}, "plain"]
            })
        );
    }
}
