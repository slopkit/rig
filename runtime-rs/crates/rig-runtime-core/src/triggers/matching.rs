//! Kind matching for a trigger provider. Vendor-blind.

use serde_json::Value;

use super::catalog::{ProviderKind, TriggerProvider};

#[derive(Debug, Clone, Default)]
pub struct MatchContext {
    pub headers: std::collections::BTreeMap<String, String>,
    pub payload: Value,
}

/// Resolve a dotted JSON path. Walks objects only; the final value must be a string.
pub fn resolve_json_path(payload: &Value, path: &str) -> Option<String> {
    let mut current = payload;
    for part in path.split('.') {
        let Value::Object(map) = current else {
            return None;
        };
        current = map.get(part)?;
    }
    current.as_str().map(str::to_string)
}

fn match_value(actual: Option<&str>, expected: &Value) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    match expected {
        Value::Array(items) => items.iter().any(|item| item.as_str() == Some(actual)),
        Value::String(value) => value == actual,
        _ => false,
    }
}

/// A kind with no `match` always matches (unconditional / catch-all).
pub fn kind_matches(kind: &ProviderKind, ctx: &MatchContext) -> bool {
    let Some(matches) = &kind.match_ else {
        return true;
    };
    for (key, expected) in matches {
        let actual = match key.strip_prefix("payload.") {
            Some(path) => resolve_json_path(&ctx.payload, path),
            None => ctx.headers.get(&key.to_ascii_lowercase()).cloned(),
        };
        if !match_value(actual.as_deref(), expected) {
            return false;
        }
    }
    true
}

/// All matching kinds for a provider, in declaration order.
pub fn match_kinds<'a>(
    provider: &'a TriggerProvider,
    ctx: &MatchContext,
) -> Vec<(&'a str, &'a ProviderKind)> {
    provider
        .kinds
        .iter()
        .filter(|(_, kind)| kind_matches(kind, ctx))
        .map(|(name, kind)| (name.as_str(), kind))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triggers::catalog::{ProviderKind, TriggerProvider};
    use serde_json::json;

    #[test]
    fn resolves_json_paths() {
        let payload = json!({"event": {"type": "app_mention"}});
        assert_eq!(
            resolve_json_path(&payload, "event.type"),
            Some("app_mention".to_string())
        );
        assert_eq!(resolve_json_path(&payload, "event.missing"), None);
        assert_eq!(resolve_json_path(&payload, "event.type.deep"), None);
    }

    #[test]
    fn matches_kinds_by_payload_and_header() {
        let mut kinds = std::collections::BTreeMap::new();
        let mut match_ = serde_json::Map::new();
        match_.insert("payload.event.type".to_string(), json!("app_mention"));
        kinds.insert(
            "eyes".to_string(),
            ProviderKind {
                match_: Some(match_),
                dedup: None,
                respond: None,
            },
        );
        let provider = TriggerProvider {
            id: "slack".into(),
            auth: crate::triggers::catalog::ProviderAuth {
                env: "S".into(),
                header: None,
                hmac: None,
            },
            routes: vec![],
            kinds,
        };
        let ctx = MatchContext {
            headers: Default::default(),
            payload: json!({"event": {"type": "app_mention"}}),
        };
        assert_eq!(match_kinds(&provider, &ctx).len(), 1);
        let no_match = MatchContext {
            headers: Default::default(),
            payload: json!({"event": {"type": "other"}}),
        };
        assert!(match_kinds(&provider, &no_match).is_empty());
    }
}
