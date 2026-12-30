//! Trigger provider catalog reader (`trigger-providers.json`, `triggers.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HmacAuth {
    pub header: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    pub prefix: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<HmacTimestamp>,
}

/// The signed header that dates a request, and how far it may be from now.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HmacTimestamp {
    pub header: String,
    pub tolerance_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuth {
    pub env: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac: Option<HmacAuth>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderRoute {
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDedup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRespond {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderKind {
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_: Option<serde_json::Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedup: Option<ProviderDedup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respond: Option<ProviderRespond>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerProvider {
    #[serde(default)]
    pub id: String,
    pub auth: ProviderAuth,
    pub routes: Vec<ProviderRoute>,
    /// Declaration order is preserved by the JSON object ordering.
    #[serde(default)]
    pub kinds: BTreeMap<String, ProviderKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerProvidersFile {
    pub providers: Vec<TriggerProvider>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDecl {
    pub name: String,
    pub provider: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggersFile {
    pub triggers: Vec<TriggerDecl>,
}

fn normalize_providers(value: &Value) -> Option<Vec<TriggerProvider>> {
    if let Value::Array(_) = value {
        return serde_json::from_value(value.clone()).ok();
    }
    let Value::Object(map) = value else {
        return None;
    };
    let mut out = Vec::with_capacity(map.len());
    for (id, provider) in map {
        let mut provider: TriggerProvider = serde_json::from_value(provider.clone()).ok()?;
        if provider.id.is_empty() {
            provider.id = id.clone();
        }
        out.push(provider);
    }
    Some(out)
}

pub fn read_trigger_providers(home: &str) -> Option<TriggerProvidersFile> {
    let parsed: Value =
        crate::beneath::read_home_json(std::path::Path::new(home), "trigger-providers.json")?;
    let providers = normalize_providers(parsed.get("providers")?)?;
    Some(TriggerProvidersFile { providers })
}

/// The agent's triggers, `None` when it declares none. A `triggers.json` that
/// cannot be read or parsed is an error, not an agent without triggers.
pub fn read_triggers(home: &str) -> std::io::Result<Option<TriggersFile>> {
    match crate::beneath::read_home_text(std::path::Path::new(home), "triggers.json") {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Match a remaining path against provider routes (`:param` segments allowed).
pub fn match_route<'a>(
    rest: &str,
    providers: &'a [TriggerProvider],
) -> Option<(&'a TriggerProvider, BTreeMap<String, String>)> {
    let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    for provider in providers {
        for route in &provider.routes {
            let pattern: Vec<&str> = route.path.split('/').filter(|s| !s.is_empty()).collect();
            if pattern.len() != segments.len() {
                continue;
            }
            let mut params = BTreeMap::new();
            let mut ok = true;
            for (pat, seg) in pattern.iter().zip(&segments) {
                if let Some(name) = pat.strip_prefix(':') {
                    params.insert(name.to_string(), seg.to_string());
                } else if pat != seg {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some((provider, params));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fifo_in_the_home_neither_blocks_nor_is_read() {
        let home = tempfile::tempdir().unwrap();
        for name in [
            "triggers.json",
            "trigger-providers.json",
            "secretFiles.json",
            "flake.nix",
        ] {
            let path =
                std::ffi::CString::new(home.path().join(name).to_string_lossy().into_owned())
                    .unwrap();
            // SAFETY: mkfifo on a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o644) }, 0);
        }
        let dir = home.path().to_string_lossy().into_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let triggers = super::read_triggers(&dir).is_err();
            let providers = super::read_trigger_providers(&dir).is_none();
            let files = crate::session_secrets::secret_files(std::path::Path::new(&dir)).is_empty();
            let _ = crate::dev_env::fingerprint(
                std::path::Path::new(&dir),
                crate::dev_env::Kind::Flake,
            );
            let _ = tx.send(triggers && providers && files);
        });
        let read = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a FIFO blocked the runtime");
        assert!(read);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_object_keyed_providers() {
        let value = json!({"slack": {"auth": {"env": "SLACK"}, "routes": [{"path": "/hooks"}], "kinds": {}}});
        let providers = normalize_providers(&value).unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id, "slack");
    }

    #[test]
    fn matches_param_routes() {
        let provider = TriggerProvider {
            id: "slack".into(),
            auth: ProviderAuth {
                env: "SLACK".into(),
                header: None,
                hmac: None,
            },
            routes: vec![ProviderRoute {
                path: "/hooks/:trigger".into(),
            }],
            kinds: BTreeMap::new(),
        };
        let providers = [provider];
        let (matched, params) = match_route("hooks/eyes", &providers).unwrap();
        assert_eq!(matched.id, "slack");
        assert_eq!(params["trigger"], "eyes");
        assert!(match_route("nope", &[]).is_none());
    }
}
