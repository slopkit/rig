//! `[acp] agents` in the user-global rig config: the agents a box's "Rig"
//! provider offers in T3's model picker. The runtime reads the list on every
//! new thread (`rig_runtime_core` ACP catalog), so writing it needs no restart.

use std::path::{Path, PathBuf};

use crate::core::error::RigError;

/// `$RIG_USER_CONFIG`, else `<config dir>/config.toml` — the file the runtime
/// reads the list from.
pub fn user_config_path() -> PathBuf {
    if let Some(path) = crate::core::env::env_first(&["RIG_USER_CONFIG", "KIT_USER_CONFIG"]) {
        return PathBuf::from(path);
    }
    crate::core::paths::Paths::from_env()
        .config_dir()
        .join("config.toml")
}

/// The configured list, `None` when unset.
pub fn read_agents(text: &str) -> Result<Option<Vec<String>>, RigError> {
    let doc: toml::Value = toml::from_str(text).map_err(|e| RigError::new(e.to_string()))?;
    let Some(agents) = doc.get("acp").and_then(|acp| acp.get("agents")) else {
        return Ok(None);
    };
    let items = agents
        .as_array()
        .ok_or_else(|| RigError::new("acp.agents must be a list of agent names"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| RigError::new("acp.agents must be a list of agent names"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// Set `[acp] agents` in the text of a config file, keeping every other key and
/// comment. Returns `None` when the list is already that.
pub fn set_agents(text: &str, agents: &[String]) -> Result<Option<String>, RigError> {
    if read_agents(text)?.as_deref() == Some(agents) {
        return Ok(None);
    }
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| RigError::new(e.to_string()))?;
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

/// Normalise `--agents a,b`: trimmed, empty entries dropped, first wins.
pub fn parse_agent_list(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw.iter().flat_map(|value| value.split(',')) {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|seen| seen == item) {
            out.push(item.to_string());
        }
    }
    out
}

/// Write the list into `path`. Returns whether the file changed.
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
    fn the_list_is_added_and_the_rest_of_the_file_kept() {
        let text = "# mine\nrepositories = [\"https://repo.slopkit.dev\"]\n\n[analytics]\nenabled = false\n";
        let out = set_agents(text, &names(&["a", "b"]))
            .expect("set")
            .expect("changed");
        assert!(out.starts_with("# mine\nrepositories"));
        assert!(out.contains("[analytics]\nenabled = false"));
        assert_eq!(read_agents(&out).expect("read"), Some(names(&["a", "b"])));
        assert!(set_agents(&out, &names(&["a", "b"]))
            .expect("set")
            .is_none());
        let replaced = set_agents(&out, &names(&["c"]))
            .expect("set")
            .expect("changed");
        assert_eq!(read_agents(&replaced).expect("read"), Some(names(&["c"])));
    }

    #[test]
    fn an_acp_value_that_is_not_a_table_is_refused() {
        assert!(set_agents("acp = 1\n", &names(&["a"])).is_err());
    }

    #[test]
    fn agent_lists_split_on_commas() {
        assert_eq!(
            parse_agent_list(&["a, b,,a".into(), "c".into()]),
            names(&["a", "b", "c"])
        );
    }
}
