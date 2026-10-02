//! Required-secrets check for `session create` on a catalog agent.
//!
//! Reads the agent's `secretspec.toml` for `[profiles.default]` `required`
//! names and descriptions, and resolves values from the environment and
//! `<root>/.env`. The runtime still performs real secret injection; this only
//! fails fast with the TypeScript CLI's message.
//!
//! NOTE: unlike the TypeScript (which uses the secretspec SDK and follows
//! `project.extends`), this reads only the agent's own manifest. Layer-inherited
//! required secrets are not counted here. Revisit when the secretspec crate is
//! adopted (Phase 5 `rig secrets check`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::core::error::RigError;

#[derive(Debug, Clone, Default)]
pub struct AgentSecrets {
    pub values: BTreeMap<String, String>,
    pub missing: Vec<String>,
    pub missing_required: Vec<String>,
    pub hints: BTreeMap<String, String>,
}

pub fn manifest_path(root: &Path, agent: &str) -> PathBuf {
    root.join("agents").join(agent).join("secretspec.toml")
}

pub fn load_agent_secrets_sync(root: &Path, agent: &str) -> AgentSecrets {
    let mut secrets = AgentSecrets::default();
    let text = match std::fs::read_to_string(manifest_path(root, agent)) {
        Ok(text) => text,
        Err(_) => return secrets,
    };
    let doc: toml::Value = match text.parse() {
        Ok(doc) => doc,
        Err(_) => return secrets,
    };

    let dotenv = read_dotenv(&root.join(".env"));
    for name in required_names(&doc) {
        let value = std::env::var(&name)
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| dotenv.get(&name).cloned());
        match value {
            Some(value) => {
                secrets.values.insert(name.clone(), value);
            }
            None => secrets.missing_required.push(name.clone()),
        }
        if let Some(description) = description(&doc, &name) {
            secrets.hints.insert(name, description);
        }
    }
    secrets.missing = secrets.missing_required.clone();
    secrets
}

pub fn assert_required_secrets(secrets: &AgentSecrets) -> Result<(), RigError> {
    if secrets.missing_required.is_empty() {
        return Ok(());
    }
    Err(RigError::new(format_missing_required(
        &secrets.missing_required,
        &secrets.hints,
    )))
}

pub fn format_missing_required(names: &[String], hints: &BTreeMap<String, String>) -> String {
    let mut text = format!(
        "missing required secrets: {} — copy .env.example to .env (or export them) for the layers on this agent",
        names.join(", ")
    );
    let hint_text = names
        .iter()
        .filter_map(|name| hints.get(name).map(|hint| format!("{name}: {hint}")))
        .collect::<Vec<_>>()
        .join("; ");
    if !hint_text.is_empty() {
        text.push_str(&format!(". {hint_text}"));
    }
    text
}

fn required_names(doc: &toml::Value) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(profile) = doc
        .get("profiles")
        .and_then(|p| p.get("default"))
        .and_then(|d| d.as_table())
    {
        for (name, spec) in profile {
            if spec
                .get("required")
                .and_then(|r| r.as_bool())
                .unwrap_or(false)
            {
                names.push(name.clone());
            }
        }
    }
    names.sort();
    names
}

fn description(doc: &toml::Value, name: &str) -> Option<String> {
    doc.get("profiles")
        .and_then(|p| p.get("default"))
        .and_then(|d| d.get(name))
        .and_then(|spec| spec.get("description"))
        .and_then(|d| d.as_str())
        .map(str::to_string)
}

fn read_dotenv(path: &Path) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return values;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            values.insert(key.trim().to_string(), value.to_string());
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_required_message_includes_hints() {
        let mut hints = BTreeMap::new();
        hints.insert("TOKEN".to_string(), "a token".to_string());
        assert_eq!(
            format_missing_required(&["TOKEN".to_string()], &hints),
            "missing required secrets: TOKEN — copy .env.example to .env (or export them) for the layers on this agent. TOKEN: a token"
        );
    }

    #[test]
    fn absent_manifest_has_no_requirements() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let secrets = load_agent_secrets_sync(&dir, "nope");
        assert!(assert_required_secrets(&secrets).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
