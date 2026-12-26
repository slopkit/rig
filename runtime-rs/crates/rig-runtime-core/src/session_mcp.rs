//! The session's stdio MCP servers, for the harness to start.
//!
//! A stdio MCP server answers whoever started it, so the runtime starts none:
//! it hands the ones `mcp.json` declares to the ACP harness, in `session/new`
//! and `session/load`, and the harness runs them as its own children.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::log::runtime_log;

#[derive(Debug, Deserialize)]
struct McpServer {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// The home's `mcp.json` as ACP `mcpServers`.
///
/// `harness_env` is the environment the harness starts with (after the secret
/// guard). Its value for a variable the server declares wins over the server's
/// own, and is sent, because a harness need not pass its environment on (Codex
/// does not). A variable no server declares never goes in the message.
///
/// The home's file is the agent's to edit, so an entry that is not a stdio
/// server is logged and left out: it must not stop the session from starting.
pub fn acp_mcp_servers(home_dir: &str, harness_env: &BTreeMap<String, String>) -> Vec<Value> {
    let Ok(text) = crate::beneath::read_home_text(Path::new(home_dir), "mcp.json") else {
        return Vec::new();
    };
    let file: Value = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(err) => {
            runtime_log(format!("{home_dir}/mcp.json ignored: {err}"));
            return Vec::new();
        }
    };
    let declared: BTreeMap<String, Value> =
        BTreeMap::deserialize(&file["mcpServers"]).unwrap_or_default();
    declared
        .into_iter()
        .filter_map(|(name, server)| {
            let server = match serde_json::from_value::<McpServer>(server) {
                Ok(server) if !server.command.is_empty() => server,
                Ok(_) => {
                    runtime_log(format!("{home_dir}/mcp.json: {name} ignored: no command"));
                    return None;
                }
                Err(err) => {
                    runtime_log(format!("{home_dir}/mcp.json: {name} ignored: {err}"));
                    return None;
                }
            };
            let env: Vec<Value> = server
                .env
                .into_iter()
                .map(|(key, own)| {
                    let value = harness_env.get(&key).cloned().unwrap_or(own);
                    json!({"name": key, "value": value})
                })
                .collect();
            Some(json!({
                "name": name,
                "command": server.command,
                "args": server.args,
                "env": env,
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(mcp_json: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if let Some(text) = mcp_json {
            std::fs::write(dir.path().join("mcp.json"), text).unwrap();
        }
        dir
    }

    fn servers(dir: &tempfile::TempDir, harness_env: &[(&str, &str)]) -> Vec<Value> {
        let env = harness_env
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        acp_mcp_servers(&dir.path().to_string_lossy(), &env)
    }

    #[test]
    fn declared_servers_become_acp_entries() {
        let dir = home(Some(
            r#"{"mcpServers":{
                "forge":{"command":"npx","args":["-y","forge"],"env":{"API_URL":"https://forge.test"},"secretsScope":"forge"},
                "bare":{"command":"/bin/bare"}}}"#,
        ));
        assert_eq!(
            servers(&dir, &[]),
            vec![
                json!({"name": "bare", "command": "/bin/bare", "args": [], "env": []}),
                json!({"name": "forge", "command": "npx", "args": ["-y", "forge"],
                    "env": [{"name": "API_URL", "value": "https://forge.test"}]}),
            ]
        );
    }

    #[test]
    fn a_session_value_wins_and_an_undeclared_one_is_not_sent() {
        let dir = home(Some(
            r#"{"mcpServers":{"forge":{"command":"npx","env":{"API_URL":"https://forge.test","REGION":"eu"}}}}"#,
        ));
        let sent = servers(
            &dir,
            &[
                ("API_URL", "https://session.test"),
                ("FORGE_TOKEN", "glpat-real"),
            ],
        );
        assert_eq!(
            sent[0]["env"],
            json!([
                {"name": "API_URL", "value": "https://session.test"},
                {"name": "REGION", "value": "eu"},
            ])
        );
        assert!(!json!(sent).to_string().contains("glpat-real"));
    }

    #[test]
    fn a_missing_or_broken_file_is_no_servers() {
        assert!(servers(&home(None), &[]).is_empty());
        for text in [r#"{"mcpServers":{}}"#, "{", "[]", r#"{"mcpServers":null}"#] {
            assert!(servers(&home(Some(text)), &[]).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_broken_entry_does_not_drop_the_others() {
        let dir = home(Some(
            r#"{"mcpServers":{
                "remote":{"type":"http","url":"https://docs.test"},
                "empty":{"command":""},
                "nulls":{"command":"/bin/x","args":null},
                "good":{"command":"/bin/good"}}}"#,
        ));
        assert_eq!(
            servers(&dir, &[]),
            vec![json!({"name": "good", "command": "/bin/good", "args": [], "env": []})]
        );
    }
}
