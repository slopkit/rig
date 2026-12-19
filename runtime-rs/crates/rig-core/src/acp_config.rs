//! `[acp] agents` in the user-global rig config: the agents a runner offers in
//! an editor's model picker. The runtime reads it on every new ACP session
//! (`rig_runtime_core::acp_catalog`); `rig box setup` writes it. One reader and
//! one writer, here, so both agree on the file and the rules.

use std::path::{Path, PathBuf};

use crate::core::env::env_first;
use crate::core::error::RigError;
use crate::core::paths::Paths;

/// The runner's user-global config: `$RIG_USER_CONFIG`, else
/// `<config_dir>/config.toml`.
pub fn user_config_path() -> PathBuf {
    if let Some(path) = env_first(&["RIG_USER_CONFIG", "KIT_USER_CONFIG"]) {
        return PathBuf::from(path);
    }
    Paths::from_env().config_dir().join("config.toml")
}

/// `[acp] agents = [ … ]`, or `None` when the list is not set. Names are
/// trimmed; empty and repeated ones are dropped.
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

/// Normalise a list the way [`configured_agents`] reads it: split on commas,
/// trimmed, empty entries dropped, first occurrence wins.
pub fn normalize_agents(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw.iter().flat_map(|value| value.split(',')) {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|seen| seen == item) {
            out.push(item.to_string());
        }
    }
    out
}

/// Set `[acp] agents` in a config text, keeping every other key and comment.
/// `None` when the file already says that.
pub fn set_agents(text: &str, agents: &[String]) -> Result<Option<String>, RigError> {
    if configured_agents(text)?.as_deref() == Some(agents) {
        return Ok(None);
    }
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|err: toml_edit::TomlError| RigError::new(err.to_string()))?;
    let acp = doc
        .entry("acp")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
    let Some(table) = acp.as_table_like_mut() else {
        return Err(RigError::new("acp in the rig config is not a table"));
    };
    let mut array = toml_edit::Array::new();
    for agent in agents {
        array.push(agent.as_str());
    }
    table.insert("agents", toml_edit::value(array));
    Ok(Some(doc.to_string()))
}

/// Write the list into the config at `path`. Returns whether the file changed.
pub fn write_agents(path: &Path, agents: &[String]) -> Result<bool, RigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(RigError::new(format!(
                "cannot read {}: {err}",
                path.display()
            )))
        }
    };
    match set_agents(&text, agents)? {
        None => Ok(false),
        Some(updated) => {
            crate::core::atomic::write(path, updated)
                .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))?;
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_configured_list_is_read() {
        let text =
            "[acp]\nagents = [\"wito-opencode\", \"deepwriter\", \"wito-opencode\", \" \"]\n";
        assert_eq!(
            configured_agents(text).expect("parse"),
            Some(names(&["wito-opencode", "deepwriter"]))
        );
        assert_eq!(configured_agents("[acp]\n").expect("parse"), None);
        assert_eq!(configured_agents("").expect("parse"), None);
        assert_eq!(
            configured_agents("[acp]\nagents = []\n").expect("parse"),
            Some(Vec::new())
        );
        assert!(configured_agents("[acp]\nagents = \"x\"\n").is_err());
        assert!(configured_agents("[acp]\nagents = [1]\n").is_err());
    }

    #[test]
    fn the_list_is_written_and_the_rest_of_the_file_kept() {
        let text = "# mine\nrepositories = [\"https://repo.slopkit.dev\"]\n\n[analytics]\nenabled = false\n";
        let out = set_agents(text, &names(&["a", "b"]))
            .expect("set")
            .expect("changed");
        assert!(out.starts_with("# mine\nrepositories"));
        assert!(out.contains("[analytics]\nenabled = false"));
        assert_eq!(
            configured_agents(&out).expect("read"),
            Some(names(&["a", "b"]))
        );
        assert!(set_agents(&out, &names(&["a", "b"]))
            .expect("set")
            .is_none());
        let replaced = set_agents(&out, &names(&["c"]))
            .expect("set")
            .expect("changed");
        assert_eq!(
            configured_agents(&replaced).expect("read"),
            Some(names(&["c"]))
        );
    }

    #[test]
    fn an_acp_value_that_is_not_a_table_is_refused() {
        assert!(set_agents("acp = 1\n", &names(&["a"])).is_err());
    }

    #[test]
    fn lists_split_on_commas() {
        assert_eq!(
            normalize_agents(&["a, b,,a".into(), "c".into()]),
            names(&["a", "b", "c"])
        );
    }
}
