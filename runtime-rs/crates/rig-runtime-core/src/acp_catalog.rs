//! The runner's agents as ACP models.
//!
//! An ACP session created without an agent offers the catalog as the values of
//! its `model` config option. The catalog is the runner config's
//! `[acp] agents` list, or every agent already built or pulled on the runner.
//! When an agent's harness reports models of its own, each one is offered as
//! `<agent> · <model>`; the runtime learns them the first time a session of
//! that agent connects to its harness, and keeps them here per agent.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rig_core::core::env::env_first;
use rig_core::core::error::RigError;
use rig_core::core::paths::Paths;
use serde::{Deserialize, Serialize};

use crate::acp_work::HarnessModel;

/// The id of the ACP config option that picks the agent.
pub const MODEL_CONFIG_ID: &str = "model";

/// Between an agent and its harness model in a composite value. Image refs
/// never contain spaces, so the first occurrence splits.
pub const COMPOSITE_SEPARATOR: &str = " · ";

/// One agent a client may pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogAgent {
    /// What the client sends back, and what the session is created from.
    pub value: String,
    /// What the picker shows.
    pub name: String,
}

/// `<agent> · <model>`.
pub fn composite(agent: &str, model: &str) -> String {
    format!("{agent}{COMPOSITE_SEPARATOR}{model}")
}

/// A model value as `(agent, inner model)`.
pub fn split_model_value(value: &str) -> (&str, Option<&str>) {
    match value.split_once(COMPOSITE_SEPARATOR) {
        Some((agent, model)) if !model.trim().is_empty() => (agent.trim(), Some(model.trim())),
        Some((agent, _)) => (agent.trim(), None),
        None => (value.trim(), None),
    }
}

/// `deepwriter` and `repo.slopkit.dev/deepwriter:latest` are the same agent.
pub fn same_agent(left: &str, right: &str) -> bool {
    fn leaf(value: &str) -> Option<String> {
        crate::session_names::image_name_base(value).ok()
    }
    left == right || (leaf(left).is_some() && leaf(left) == leaf(right))
}

/// The runner's user-global config: `$RIG_USER_CONFIG`, else
/// `<config_dir>/config.toml`.
fn user_config_path() -> PathBuf {
    if let Some(path) = env_first(&["RIG_USER_CONFIG", "KIT_USER_CONFIG"]) {
        return PathBuf::from(path);
    }
    Paths::from_env().config_dir().join("config.toml")
}

/// `[acp] agents = [ … ]`, or `None` when the list is not set.
///
/// An empty list counts as set: an operator who writes `agents = []` offers
/// nothing, which is different from not choosing.
pub fn configured_agents(text: &str) -> Result<Option<Vec<String>>, RigError> {
    let value: toml::Value = toml::from_str(text)
        .map_err(|err| RigError::new(format!("invalid runner config: {err}")))?;
    let Some(agents) = value.get("acp").and_then(|acp| acp.get("agents")) else {
        return Ok(None);
    };
    let items = agents
        .as_array()
        .ok_or_else(|| RigError::new("acp.agents must be a list of agent names"))?;
    let mut out = Vec::new();
    for item in items {
        let name = item
            .as_str()
            .ok_or_else(|| RigError::new("acp.agents must be a list of agent names"))?
            .trim();
        if !name.is_empty() && !out.iter().any(|known: &String| known == name) {
            out.push(name.to_string());
        }
    }
    Ok(Some(out))
}

/// Every agent built (`rig add`) or pulled into this runner's inventory.
/// Nothing here needs a pull to start.
pub fn local_agents(data_dir: &Path) -> Vec<CatalogAgent> {
    let Ok(db) = rig_core::registry::local_images::open_rig_db(data_dir) else {
        return Vec::new();
    };
    let Ok(images) = rig_core::registry::local_images::list_local_inspect_images(&db) else {
        return Vec::new();
    };
    let mut out: Vec<CatalogAgent> = Vec::new();
    for image in images.into_iter().filter(|image| image.kind == "agent") {
        if out.iter().any(|known| known.value == image.image) {
            continue;
        }
        let name = if image.tag.is_empty() || image.tag == "latest" {
            image.name.clone()
        } else {
            format!("{}:{}", image.name, image.tag)
        };
        out.push(CatalogAgent {
            value: image.image,
            name,
        });
    }
    out
}

/// The catalog for one runner config text (`None`: no config file).
pub fn catalog_from(config: Option<&str>, data_dir: &Path) -> Vec<CatalogAgent> {
    let configured = match config.map(configured_agents) {
        Some(Ok(list)) => list,
        Some(Err(err)) => {
            crate::log::runtime_log(format!(
                "acp: ignoring [acp] agents: {}; offering the local agents",
                err.message
            ));
            None
        }
        None => None,
    };
    match configured {
        Some(list) => list
            .into_iter()
            .map(|value| CatalogAgent {
                name: value.clone(),
                value,
            })
            .collect(),
        None => local_agents(data_dir),
    }
}

/// The catalog as the runner config says now. Read on every call, so an edit
/// to `[acp] agents` shows on the next new thread without a restart.
pub fn catalog(data_dir: &Path) -> Vec<CatalogAgent> {
    let text = std::fs::read_to_string(user_config_path()).ok();
    catalog_from(text.as_deref(), data_dir)
}

/// What a client could have asked for, for an error when it asked for nothing.
pub fn describe(catalog: &[CatalogAgent]) -> String {
    if catalog.is_empty() {
        "no agents are pulled on this runtime (rig pull <image>), and [acp] agents is unset"
            .to_string()
    } else {
        let names: Vec<&str> = catalog.iter().map(|agent| agent.value.as_str()).collect();
        format!("agents on this runner: {}", names.join(", "))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedModels {
    /// The image digest of the session that reported them, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    models: Vec<HarnessModel>,
}

/// Harness models per agent, as the last session of that agent reported them.
///
/// Kept in `$RIG_DATA_DIR/acp-models.json`, so a restart still offers the
/// composite values. A session of a newer image replaces the entry.
pub struct ModelCache {
    path: PathBuf,
    entries: Mutex<Option<HashMap<String, CachedModels>>>,
}

impl ModelCache {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("acp-models.json"),
            entries: Mutex::new(None),
        }
    }

    fn with_entries<T>(&self, f: impl FnOnce(&mut HashMap<String, CachedModels>) -> T) -> T {
        let mut guard = self.entries.lock().expect("acp model cache");
        let entries = guard.get_or_insert_with(|| {
            std::fs::read_to_string(&self.path)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        });
        f(entries)
    }

    /// The models an agent's harness offers, if a session of it reported any.
    pub fn get(&self, agent: &str) -> Vec<HarnessModel> {
        self.with_entries(|entries| {
            if let Some(entry) = entries.get(agent) {
                return entry.models.clone();
            }
            entries
                .iter()
                .find(|(known, _)| same_agent(known, agent))
                .map(|(_, entry)| entry.models.clone())
                .unwrap_or_default()
        })
    }

    /// Remember what a session of `agent` reported.
    pub fn record(&self, agent: &str, digest: Option<&str>, models: &[HarnessModel]) {
        let snapshot = self.with_entries(|entries| {
            let fresh = CachedModels {
                digest: digest.map(str::to_string),
                models: models.to_vec(),
            };
            let unchanged = entries
                .get(agent)
                .is_some_and(|known| known.models == fresh.models && known.digest == fresh.digest);
            if unchanged {
                return None;
            }
            entries.insert(agent.to_string(), fresh);
            serde_json::to_string_pretty(entries).ok()
        });
        if let Some(text) = snapshot {
            if let Err(err) = rig_core::core::atomic::write(&self.path, text) {
                crate::log::runtime_log(format!(
                    "acp: cannot write {}: {err}",
                    self.path.display()
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_values_split_on_the_first_separator() {
        assert_eq!(split_model_value("deepwriter"), ("deepwriter", None));
        assert_eq!(
            split_model_value("wito-opencode · deepseek-v4"),
            ("wito-opencode", Some("deepseek-v4"))
        );
        assert_eq!(
            split_model_value("a · provider/model · x"),
            ("a", Some("provider/model · x"))
        );
        assert_eq!(split_model_value("a · "), ("a", None));
        assert_eq!(composite("a", "m"), "a · m");
    }

    #[test]
    fn the_config_list_is_read_in_order_without_duplicates() {
        let text = r#"
repositories = ["https://repo.example"]
[acp]
agents = ["wito-opencode", "deepwriter", "wito-opencode", " "]
"#;
        assert_eq!(
            configured_agents(text).expect("parse"),
            Some(vec!["wito-opencode".to_string(), "deepwriter".to_string()])
        );
        assert_eq!(configured_agents("[acp]\n").expect("parse"), None);
        assert_eq!(configured_agents("").expect("parse"), None);
        assert_eq!(
            configured_agents("[acp]\nagents = []\n").expect("parse"),
            Some(Vec::new()),
            "an empty list is a choice"
        );
        assert!(configured_agents("[acp]\nagents = \"x\"\n").is_err());
        assert!(configured_agents("[acp]\nagents = [1]\n").is_err());
    }

    fn seed_images(data_dir: &Path, rows: &[(&str, &str, &str, &str)]) {
        let db = rig_core::registry::local_images::open_rig_db(data_dir).expect("rigdb");
        for (kind, name, tag, image) in rows {
            db.execute(
                "INSERT INTO images (kind, name, tag, repo, image, card_json, pulled_at)
                 VALUES (?1, ?2, ?3, 'https://repo.example', ?4, '{}', '2026-12-19T00:00:00Z')",
                rusqlite::params![kind, name, tag, image],
            )
            .expect("insert image");
        }
    }

    #[test]
    fn without_a_config_list_the_catalog_is_the_local_agents() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_images(
            dir.path(),
            &[
                ("agent", "echo", "latest", "repo.example/echo:latest"),
                ("layer", "git", "latest", "repo.example/git:latest"),
                ("agent", "deepwriter", "v2", "repo.example/deepwriter:v2"),
            ],
        );
        let catalog = catalog_from(None, dir.path());
        assert_eq!(
            catalog,
            vec![
                CatalogAgent {
                    value: "repo.example/deepwriter:v2".to_string(),
                    name: "deepwriter:v2".to_string(),
                },
                CatalogAgent {
                    value: "repo.example/echo:latest".to_string(),
                    name: "echo".to_string(),
                },
            ],
            "layers are not agents, and a latest tag is not shown"
        );
    }

    #[test]
    fn a_config_list_replaces_the_local_agents() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_images(
            dir.path(),
            &[("agent", "echo", "latest", "repo.example/echo:latest")],
        );
        let catalog = catalog_from(Some("[acp]\nagents = [\"wito-opencode\"]\n"), dir.path());
        assert_eq!(
            catalog,
            vec![CatalogAgent {
                value: "wito-opencode".to_string(),
                name: "wito-opencode".to_string(),
            }]
        );
        // A broken config falls back instead of offering nothing.
        let catalog = catalog_from(Some("[acp\n"), dir.path());
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].value, "repo.example/echo:latest");
    }

    #[test]
    fn the_model_cache_survives_a_restart_and_matches_image_refs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let models = vec![HarnessModel {
            id: "deepseek-v4".to_string(),
            name: "DeepSeek V4".to_string(),
        }];
        ModelCache::new(dir.path()).record("wito-opencode", Some("sha256:1"), &models);
        let cache = ModelCache::new(dir.path());
        assert_eq!(cache.get("wito-opencode"), models);
        assert_eq!(
            cache.get("repo.example/wito-opencode:latest"),
            models,
            "the bare name and the image ref are one agent"
        );
        assert!(cache.get("deepwriter").is_empty());
    }
}
