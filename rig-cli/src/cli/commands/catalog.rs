//! `rig layer list` / `rig agent list`.
//!
//! The default lists both the workspace catalog (`nix eval`, via
//! [`crate::registry::catalog`]) and the pulled index (`rigdb.sqlite`).
//! `--catalog` / `--pulled` narrow to one. Outside a workspace the catalog is
//! omitted with a short note instead of erroring. `--json` emits
//! `{ "catalog": [...], "pulled": [...] }`, omitting a filtered-out section.

use serde_json::{Map, Value};

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::root::{is_workspace_root, resolve_root};
use crate::registry::catalog::{list_agents, list_layers, AgentInfo, LayerInfo};
use crate::registry::local_images::{
    list_local_agents, list_local_layers, open_rig_db, remove_local_agent, remove_local_layer,
    LocalAgent, LocalLayer, RemoveOptions, SessionRef,
};

/// Which noun the `list` subcommand was invoked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Layer,
    Agent,
}

/// `pad` in the TypeScript CLI: right-pad a name to 16 columns.
const PAD_WIDTH: usize = 16;

fn pad(name: &str) -> String {
    if name.len() >= PAD_WIDTH {
        name.to_string()
    } else {
        format!("{name}{}", " ".repeat(PAD_WIDTH - name.len()))
    }
}

fn format_catalog_layers(layers: &[LayerInfo]) -> String {
    let mut text = String::from("Layers:");
    for layer in layers {
        text.push_str(&format!("\n  {} {}", pad(&layer.name), layer.description));
    }
    text
}

fn format_catalog_agents(agents: &[AgentInfo]) -> String {
    let mut text = String::from("Agents:");
    for agent in agents {
        text.push_str(&format!(
            "\n  {} compose: {}",
            pad(&agent.name),
            agent.compose.join(" ")
        ));
    }
    text
}

fn format_pulled_agents(agents: &[LocalAgent]) -> String {
    if agents.is_empty() {
        return "No pulled agents.".to_string();
    }
    let mut text = String::from("Pulled agents:");
    for agent in agents {
        let compose = if agent.compose.is_empty() {
            "(none)".to_string()
        } else {
            agent.compose.join(" ")
        };
        text.push_str(&format!(
            "\n  {} {}  compose: {}",
            pad(&agent.name),
            agent.tag,
            compose
        ));
    }
    text
}

fn format_pulled_layers(layers: &[LocalLayer]) -> String {
    if layers.is_empty() {
        return "No pulled layers.".to_string();
    }
    let mut text = String::from("Pulled layers:");
    for layer in layers {
        let used = if layer.used_by.is_empty() {
            "(none)".to_string()
        } else {
            layer.used_by.join(" ")
        };
        text.push_str(&format!(
            "\n  {} {}  used by: {}",
            pad(&layer.name),
            layer.tag,
            used
        ));
    }
    text
}

fn pulled_agent_json(agent: &LocalAgent) -> Value {
    serde_json::json!({
        "name": agent.name,
        "tag": agent.tag,
        "image": agent.image,
        "compose": agent.compose,
    })
}

fn pulled_layer_json(layer: &LocalLayer) -> Value {
    serde_json::json!({
        "name": layer.name,
        "tag": layer.tag,
        "image": layer.image,
        "usedBy": layer.used_by,
    })
}

/// Serialize a slice of catalog entries, surfacing the first failure instead of
/// panicking in the render path.
fn serialize_all<T: serde::Serialize>(items: &[T]) -> Result<Vec<Value>, RigError> {
    items
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| RigError::new(format!("cannot encode catalog: {e}")))
}

/// Run `rig layer list` / `rig agent list`. `catalog` and `pulled` are the
/// `--catalog` / `--pulled` flags; they conflict, so at most one is true.
pub fn dispatch(kind: ArtifactKind, catalog: bool, pulled: bool, out: &Output) -> i32 {
    let show_catalog = catalog || !pulled;
    let show_pulled = pulled || !catalog;

    let paths = Paths::from_env();
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let root = resolve_root(&cwd);
    let in_workspace = is_workspace_root(&root);

    let mut catalog_text = String::new();
    let mut catalog_json: Vec<Value> = Vec::new();
    if show_catalog {
        if in_workspace {
            match kind {
                ArtifactKind::Layer => match list_layers(&root) {
                    Ok(layers) => {
                        catalog_text = format_catalog_layers(&layers);
                        catalog_json = match serialize_all(&layers) {
                            Ok(json) => json,
                            Err(err) => {
                                out.error(&err);
                                return 1;
                            }
                        };
                    }
                    Err(err) => {
                        out.error(&err);
                        return 1;
                    }
                },
                ArtifactKind::Agent => match list_agents(&root) {
                    Ok(agents) => {
                        catalog_text = format_catalog_agents(&agents);
                        catalog_json = match serialize_all(&agents) {
                            Ok(json) => json,
                            Err(err) => {
                                out.error(&err);
                                return 1;
                            }
                        };
                    }
                    Err(err) => {
                        out.error(&err);
                        return 1;
                    }
                },
            }
        } else {
            catalog_text = "(no workspace catalog)".to_string();
        }
    }

    let mut pulled_text = String::new();
    let mut pulled_json: Vec<Value> = Vec::new();
    if show_pulled {
        let db = match open_rig_db(paths.data_dir()) {
            Ok(db) => db,
            Err(err) => {
                out.error(&err);
                return 1;
            }
        };
        match kind {
            ArtifactKind::Layer => match list_local_layers(&db) {
                Ok(layers) => {
                    pulled_text = format_pulled_layers(&layers);
                    pulled_json = layers.iter().map(pulled_layer_json).collect();
                }
                Err(err) => {
                    out.error(&err);
                    return 1;
                }
            },
            ArtifactKind::Agent => match list_local_agents(&db) {
                Ok(agents) => {
                    pulled_text = format_pulled_agents(&agents);
                    pulled_json = agents.iter().map(pulled_agent_json).collect();
                }
                Err(err) => {
                    out.error(&err);
                    return 1;
                }
            },
        }
    }

    if out.json {
        let mut obj = Map::new();
        if show_catalog {
            obj.insert("catalog".to_string(), Value::Array(catalog_json));
        }
        if show_pulled {
            obj.insert("pulled".to_string(), Value::Array(pulled_json));
        }
        out.print_json(&Value::Object(obj));
    } else {
        if show_catalog {
            out.human(&catalog_text);
        }
        if show_pulled {
            out.human(&pulled_text);
        }
    }
    0
}

/// Run `rig layer remove` / `rig agent remove`. Without `--force`, the runtime
/// session list guards the removal; a runtime that cannot be reached is an
/// error rather than a silent delete.
pub fn remove(
    kind: ArtifactKind,
    reference: &str,
    force: bool,
    runtime: Option<&str>,
    out: &Output,
) -> i32 {
    if let Some(url) = runtime {
        std::env::set_var("RIG_RUNTIME_URL", url);
        std::env::set_var("KIT_RUNTIME_URL", url);
    }
    let paths = Paths::from_env();
    let db = match open_rig_db(paths.data_dir()) {
        Ok(db) => db,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };

    let list_sessions = || -> Result<Vec<SessionRef>, RigError> {
        let endpoint = crate::runtime::endpoint::resolve(&paths);
        let client = crate::runtime::client::RuntimeClient::new(endpoint)?;
        let sessions = crate::core::async_rt::block_on(client.list())?;
        Ok(sessions
            .into_iter()
            .map(|s| SessionRef {
                id: s.id,
                name: s.name,
                agent: s.agent,
            })
            .collect())
    };

    let mut opts = RemoveOptions::new(paths.data_dir().join("store"));
    opts.force = force;
    if !force {
        opts.list_sessions = Some(&list_sessions);
    }

    let result = match kind {
        ArtifactKind::Agent => remove_local_agent(&db, reference, &opts),
        ArtifactKind::Layer => remove_local_layer(&db, reference, &opts),
    };
    match result {
        Ok(result) => {
            out.human(&format!("removed {}", result.image));
            for name in &result.dropped {
                out.human(&format!("  dropped {name}"));
            }
            for name in &result.kept {
                out.human(&format!("  kept {name} (used by other images)"));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// A short error used for `layer`/`agent` subcommands not yet ported.
pub fn not_implemented(invoked: &str, out: &Output) -> i32 {
    out.error(&RigError::new(format!(
        "'rig {invoked}' is not implemented yet in the Rust CLI"
    )));
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(name: &str, tag: &str, used_by: &[&str]) -> LocalLayer {
        LocalLayer {
            name: name.to_string(),
            tag: tag.to_string(),
            image: format!("https://repo.slopkit.dev/layers/{name}@{tag}"),
            used_by: used_by.iter().map(|s| s.to_string()).collect(),
            ..LocalLayer::default()
        }
    }

    fn agent(name: &str, tag: &str, compose: &[&str]) -> LocalAgent {
        LocalAgent {
            name: name.to_string(),
            tag: tag.to_string(),
            image: format!("https://repo.slopkit.dev/agents/{name}@{tag}"),
            compose: compose.iter().map(|s| s.to_string()).collect(),
            ..LocalAgent::default()
        }
    }

    #[test]
    fn pad_matches_typescript() {
        assert_eq!(pad("base"), "base            ");
        assert_eq!(pad("sixteencharsname"), "sixteencharsname");
        assert_eq!(pad("seventeen-chars!!"), "seventeen-chars!!");
        assert_eq!(pad("longer-than-16!"), "longer-than-16! ");
    }

    #[test]
    fn catalog_layers_human_format() {
        let layers = vec![
            LayerInfo {
                name: "base".into(),
                description: "Base layer".into(),
                compose: Vec::new(),
                publish: true,
                path: "/ws/layers/base".into(),
            },
            LayerInfo {
                name: "shell".into(),
                description: "Shell".into(),
                compose: vec!["base".into()],
                publish: true,
                path: "/ws/layers/shell".into(),
            },
        ];
        assert_eq!(
            format_catalog_layers(&layers),
            "Layers:\n  base             Base layer\n  shell            Shell"
        );
    }

    #[test]
    fn catalog_agents_human_format() {
        let agents = vec![AgentInfo {
            name: "deepwriter".into(),
            compose: vec!["base".into(), "opencode".into()],
            publish: true,
            path: "/ws/agents/deepwriter".into(),
        }];
        assert_eq!(
            format_catalog_agents(&agents),
            "Agents:\n  deepwriter       compose: base opencode"
        );
    }

    #[test]
    fn pulled_agents_empty_and_populated() {
        assert_eq!(format_pulled_agents(&[]), "No pulled agents.");
        let agents = vec![agent("deepwriter", "latest", &["base", "opencode"])];
        assert_eq!(
            format_pulled_agents(&agents),
            "Pulled agents:\n  deepwriter       latest  compose: base opencode"
        );
        let none = vec![agent("ghost", "v1", &[])];
        assert_eq!(
            format_pulled_agents(&none),
            "Pulled agents:\n  ghost            v1  compose: (none)"
        );
    }

    #[test]
    fn pulled_layers_empty_and_populated() {
        assert_eq!(format_pulled_layers(&[]), "No pulled layers.");
        let layers = vec![layer("base", "latest", &["deepwriter"])];
        assert_eq!(
            format_pulled_layers(&layers),
            "Pulled layers:\n  base             latest  used by: deepwriter"
        );
        let none = vec![layer("shell", "latest", &[])];
        assert_eq!(
            format_pulled_layers(&none),
            "Pulled layers:\n  shell            latest  used by: (none)"
        );
    }
}
