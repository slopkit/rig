//! Webhook dedup key resolution (the DB lives in the session store).

use super::catalog::ProviderKind;
use super::matching::resolve_json_path;

#[derive(Debug, Clone, Default)]
pub struct DedupContext {
    pub headers: std::collections::BTreeMap<String, String>,
    pub payload: serde_json::Value,
}

/// Resolve the dedup key for a kind, or `None` (event is not a duplicate).
pub fn dedup_key(kind: &ProviderKind, ctx: &DedupContext) -> Option<String> {
    let dedup = kind.dedup.as_ref()?;
    if let Some(header) = &dedup.header {
        if let Some(value) = ctx.headers.get(&header.to_ascii_lowercase()) {
            return Some(value.clone());
        }
    }
    if let Some(path) = &dedup.payload {
        if let Some(value) = resolve_json_path(&ctx.payload, path) {
            return Some(value);
        }
    }
    None
}
