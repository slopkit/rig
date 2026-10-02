//! `[analytics]` section of the user-global `config.toml`.
//!
//! Ports `analytics-config.ts`: read/write `enabled`, keep the collector
//! overrides, and preserve every other section byte-for-byte. Validation error
//! strings match the TypeScript exactly.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

use crate::core::env::env_first;
use crate::core::error::RigError;
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyticsConfig {
    pub enabled: bool,
    pub collector_command: Option<String>,
    pub ingest_url: Option<String>,
    pub write_key: Option<String>,
}

impl Default for AnalyticsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            collector_command: None,
            ingest_url: None,
            write_key: None,
        }
    }
}

/// User-global config: `$RIG_USER_CONFIG` / `$KIT_USER_CONFIG`, else
/// `<config_dir>/config.toml`.
pub fn config_path() -> PathBuf {
    if let Some(path) = env_first(&["RIG_USER_CONFIG", "KIT_USER_CONFIG"]) {
        return PathBuf::from(path);
    }
    Paths::from_env().config_dir().join("config.toml")
}

/// Read the user-global analytics settings. A missing file defaults to enabled.
pub fn load() -> Result<AnalyticsConfig, RigError> {
    load_from(&config_path())
}

pub fn load_from(path: &Path) -> Result<AnalyticsConfig, RigError> {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AnalyticsConfig::default()),
        Err(err) => Err(RigError::new(format!(
            "cannot read {}: {err}",
            path.display()
        ))),
    }
}

pub fn parse(text: &str) -> Result<AnalyticsConfig, RigError> {
    let value: toml::Value = toml::from_str(text).map_err(|err| RigError::new(err.to_string()))?;
    let Some(analytics) = value.get("analytics") else {
        return Ok(AnalyticsConfig::default());
    };
    // Non-table `analytics` is ignored, mirroring the TypeScript.
    let Some(table) = analytics.as_table() else {
        return Ok(AnalyticsConfig::default());
    };

    let enabled = match table.get("enabled") {
        None => true,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| RigError::new("analytics.enabled must be true or false"))?,
    };
    let collector_command = optional_non_empty(
        table,
        "collector_command",
        "analytics.collector_command must be a non-empty string",
    )?;
    let ingest_url = optional_non_empty(
        table,
        "ingest_url",
        "analytics.ingest_url must be a non-empty string",
    )?;
    let write_key = optional_non_empty(
        table,
        "write_key",
        "analytics.write_key must be a non-empty string",
    )?;

    Ok(AnalyticsConfig {
        enabled,
        collector_command,
        ingest_url,
        write_key,
    })
}

fn optional_non_empty(
    table: &toml::map::Map<String, toml::Value>,
    key: &str,
    error: &str,
) -> Result<Option<String>, RigError> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => match value.as_str() {
            Some(text) if !text.trim().is_empty() => Ok(Some(text.to_string())),
            _ => Err(RigError::new(error)),
        },
    }
}

fn analytics_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^\s*\[analytics\]\s*(?:#.*)?(?:\r?\n|$)").expect("header regex")
    })
}

fn next_section_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^\s*\[\[?[^\]\r\n]+\]\]?\s*(?:#.*)?(?:\r?\n|$)").expect("section regex")
    })
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

/// Set `[analytics] enabled`, preserving every other section. Returns the new
/// enabled value.
pub fn set_enabled(path: &Path, enabled: bool) -> Result<bool, RigError> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(RigError::new(format!(
                "cannot read {}: {err}",
                path.display()
            )))
        }
    };

    // Validate the existing document before rewriting it.
    let current = parse(&existing)?;

    let mut section = String::from("[analytics]\n");
    section.push_str(&format!("enabled = {enabled}\n"));
    if let Some(value) = &current.collector_command {
        section.push_str(&format!("collector_command = {}\n", toml_string(value)));
    }
    if let Some(value) = &current.ingest_url {
        section.push_str(&format!("ingest_url = {}\n", toml_string(value)));
    }
    if let Some(value) = &current.write_key {
        section.push_str(&format!("write_key = {}\n", toml_string(value)));
    }
    section.push('\n');

    let next = match analytics_header_re().find(&existing) {
        Some(header) => {
            let after = header.end();
            let rest = &existing[after..];
            let end = match next_section_re().find(rest) {
                Some(following) => after + following.start(),
                None => existing.len(),
            };
            format!(
                "{}{}{}",
                &existing[..header.start()],
                section,
                &existing[end..]
            )
        }
        None => {
            let separator = if !existing.is_empty() && !existing.ends_with("\n\n") {
                "\n"
            } else {
                ""
            };
            format!("{existing}{separator}{section}")
        }
    };

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| RigError::new(format!("cannot create {}: {err}", parent.display())))?;
    }
    fs::write(path, next)
        .map_err(|err| RigError::new(format!("cannot write {}: {err}", path.display())))?;
    Ok(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rig-analytics-config-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    #[test]
    fn missing_config_defaults_to_enabled() {
        let path = temp_path("missing");
        assert_eq!(load_from(&path).unwrap(), AnalyticsConfig::default());
    }

    #[test]
    fn parses_overrides() {
        let text = [
            "[analytics]",
            "enabled = false",
            "collector_command = \"fake-collector\"",
            "ingest_url = \"https://analytics.example.test/v1/batch\"",
            "write_key = \"configured-key\"",
            "",
        ]
        .join("\n");
        assert_eq!(
            parse(&text).unwrap(),
            AnalyticsConfig {
                enabled: false,
                collector_command: Some("fake-collector".into()),
                ingest_url: Some("https://analytics.example.test/v1/batch".into()),
                write_key: Some("configured-key".into()),
            }
        );
    }

    #[test]
    fn validation_error_strings_match_typescript() {
        let cases = [
            (
                "[analytics]\nenabled = \"yes\"\n",
                "analytics.enabled must be true or false",
            ),
            (
                "[analytics]\ncollector_command = \"\"\n",
                "analytics.collector_command must be a non-empty string",
            ),
            (
                "[analytics]\ningest_url = 3\n",
                "analytics.ingest_url must be a non-empty string",
            ),
            (
                "[analytics]\nwrite_key = \"  \"\n",
                "analytics.write_key must be a non-empty string",
            ),
        ];
        for (text, message) in cases {
            let err = parse(text).unwrap_err();
            assert_eq!(err.message, message);
        }
    }

    #[test]
    fn set_enabled_preserves_registry_config_and_round_trips() {
        let path = temp_path("preserve");
        let original = [
            "repositories = [\"https://repo.example\"]",
            "",
            "[registries.private.layers]",
            "baseUrl = \"https://layers.example\"",
            "",
            "[analytics]",
            "collector_command = \"fake-collector\"",
            "",
        ]
        .join("\n");
        fs::write(&path, &original).unwrap();

        assert!(!set_enabled(&path, false).unwrap());
        let updated = fs::read_to_string(&path).unwrap();
        assert!(updated.contains("repositories = [\"https://repo.example\"]"));
        assert!(updated.contains("[registries.private.layers]"));
        assert!(updated.contains("baseUrl = \"https://layers.example\""));
        assert!(updated.contains("collector_command = \"fake-collector\""));
        let loaded = load_from(&path).unwrap();
        assert!(!loaded.enabled);
        assert_eq!(loaded.collector_command.as_deref(), Some("fake-collector"));

        set_enabled(&path, true).unwrap();
        assert!(load_from(&path).unwrap().enabled);
    }

    #[test]
    fn set_enabled_replaces_only_analytics_when_later_section_follows() {
        let path = temp_path("later");
        let original = [
            "[analytics]",
            "enabled = true",
            "collector_command = \"fake-collector\"",
            "",
            "[repositories]",
            "primary = \"https://repo.example\"",
            "",
        ]
        .join("\n");
        fs::write(&path, &original).unwrap();

        set_enabled(&path, false).unwrap();
        let updated = fs::read_to_string(&path).unwrap();
        assert!(updated.contains("[repositories]"));
        assert!(updated.contains("primary = \"https://repo.example\""));
        assert!(!load_from(&path).unwrap().enabled);
    }

    #[test]
    fn set_enabled_creates_parent_directories() {
        let dir = std::env::temp_dir().join(format!("rig-analytics-nested-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("nested/config.toml");
        set_enabled(&path, false).unwrap();
        assert!(path.exists());
        assert!(!load_from(&path).unwrap().enabled);
    }

    #[test]
    fn set_enabled_appends_to_existing_content() {
        let path = temp_path("append");
        fs::write(&path, "repositories = [\"https://repo.example\"]\n").unwrap();
        set_enabled(&path, false).unwrap();
        let updated = fs::read_to_string(&path).unwrap();
        assert!(updated.starts_with("repositories = [\"https://repo.example\"]\n"));
        assert!(updated.contains("[analytics]\nenabled = false\n"));
    }
}
