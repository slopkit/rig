//! Read the workspace catalog: layers and agents by name.
//!
//! Port of `rig/src/lib/catalog.ts`. Module data comes only from
//! `rig_nix::eval::eval_catalog` (which shells out to `nix eval .#rig.catalog`);
//! this module never inspects `default.nix` or the workspace tree.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::core::error::RigError;
use rig_nix::eval::eval_catalog;

/// One layer declared by the workspace flake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LayerInfo {
    pub name: String,
    pub description: String,
    /// Layers this one composes, by catalog name.
    pub compose: Vec<String>,
    /// `agent.layers.<name>.publish`: false keeps the layer out of
    /// catalog-wide publishing.
    pub publish: bool,
    pub path: PathBuf,
}

/// One agent declared by the workspace flake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentInfo {
    pub name: String,
    pub compose: Vec<String>,
    /// `agent.publish`: false keeps the agent out of catalog-wide publishing.
    pub publish: bool,
    pub path: PathBuf,
}

/// Catalog layers, sorted by name, with each layer's directory path.
pub fn list_layers(root: &Path) -> Result<Vec<LayerInfo>, RigError> {
    let catalog = eval_catalog(root)?;
    let mut layers: Vec<LayerInfo> = catalog
        .layers
        .into_iter()
        .map(|(name, layer)| LayerInfo {
            path: root.join("layers").join(&name),
            name,
            description: layer.description,
            compose: layer.compose,
            publish: layer.publish,
        })
        .collect();
    layers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(layers)
}

/// Catalog agents, sorted by name, with each agent's directory path.
pub fn list_agents(root: &Path) -> Result<Vec<AgentInfo>, RigError> {
    let catalog = eval_catalog(root)?;
    let mut agents: Vec<AgentInfo> = catalog
        .agents
        .into_iter()
        .map(|(name, agent)| AgentInfo {
            path: root.join("agents").join(&name),
            name,
            compose: agent.compose,
            publish: agent.publish,
        })
        .collect();
    agents.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(agents)
}
