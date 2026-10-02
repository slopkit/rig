//! Read the workspace catalog: layers and agents by name.
//!
//! Port of `rig/src/lib/catalog.ts`. Module data comes only from
//! `nix::eval::eval_catalog` (which shells out to `nix eval .#rig.catalog`);
//! this module never inspects `default.nix` or the workspace tree.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::core::error::RigError;
use crate::nix::eval::eval_catalog;

/// One layer declared by the workspace flake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LayerInfo {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// One agent declared by the workspace flake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentInfo {
    pub name: String,
    pub compose: Vec<String>,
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
        })
        .collect();
    agents.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(agents)
}
