//! Resolve `rig session create --agent` against an image ref, the pulled index,
//! or the local workspace catalog. Port of `rig/src/lib/session-agent.ts`.

use std::path::Path;

use crate::core::error::RigError;
use crate::core::image_ref::is_session_image_ref;
use crate::nix::eval::eval_catalog;
use crate::registry::local_images::{find_local_agent, open_rig_db, LocalImage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSource {
    Image,
    Catalog,
    Pulled,
}

#[derive(Debug, Clone)]
pub struct ResolvedSessionAgent {
    pub source: SessionSource,
    /// Value posted as `agent` (resolved catalog name or the image URL).
    pub agent: String,
    /// Original `--agent` token, used for default session names.
    pub image: String,
}

pub fn resolve_session_agent(
    root: &Path,
    data_dir: &Path,
    raw: &str,
) -> Result<ResolvedSessionAgent, RigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RigError::new("agent name is empty"));
    }
    if is_session_image_ref(trimmed) {
        return Ok(ResolvedSessionAgent {
            source: SessionSource::Image,
            agent: trimmed.to_string(),
            image: trimmed.to_string(),
        });
    }

    let pulled = try_pulled_agent(data_dir, trimmed)?;

    if root.join("flake.nix").exists() {
        match eval_catalog(root) {
            Ok(catalog) => {
                let names: Vec<(String, String)> = catalog
                    .agents
                    .iter()
                    .map(|(key, agent)| (key.clone(), agent.name.clone()))
                    .collect();
                match resolve_agent_name(trimmed, &names) {
                    Ok(name) => {
                        return Ok(ResolvedSessionAgent {
                            source: SessionSource::Catalog,
                            agent: name,
                            image: trimmed.to_string(),
                        })
                    }
                    Err(err) => match pulled {
                        Some(image) => return Ok(pulled_result(&image.image, trimmed)),
                        None => return Err(err),
                    },
                }
            }
            Err(err) => match pulled {
                Some(image) => return Ok(pulled_result(&image.image, trimmed)),
                None => return Err(err),
            },
        }
    }

    match pulled {
        Some(image) => Ok(pulled_result(&image.image, trimmed)),
        None => Err(RigError::new(format!("pulled agent not found: {trimmed}"))),
    }
}

fn pulled_result(image: &str, raw: &str) -> ResolvedSessionAgent {
    ResolvedSessionAgent {
        source: SessionSource::Pulled,
        agent: image.to_string(),
        image: raw.to_string(),
    }
}

fn try_pulled_agent(data_dir: &Path, raw: &str) -> Result<Option<LocalImage>, RigError> {
    let db = open_rig_db(data_dir)?;
    match find_local_agent(&db, raw) {
        Ok(image) => Ok(Some(image)),
        Err(err) if err.message.contains("ambiguous") => Err(err),
        Err(_) => Ok(None),
    }
}

/// Exact-name resolution over `(attrKey, exportedName)` pairs.
pub fn resolve_agent_name(input: &str, agents: &[(String, String)]) -> Result<String, RigError> {
    for (key, name) in agents {
        if key == input || name == input {
            return Ok(name.clone());
        }
    }
    let mut known: Vec<String> = agents.iter().map(|(_, name)| name.clone()).collect();
    known.sort();
    known.dedup();
    let list = if known.is_empty() {
        "(none)".to_string()
    } else {
        known.join(", ")
    };
    Err(RigError::new(format!(
        "unknown agent '{input}'. known agents: {list}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_refs_resolve_without_the_index() {
        let root = std::env::temp_dir();
        let resolved = resolve_session_agent(&root, &root, "deepwriter@latest").unwrap();
        assert_eq!(resolved.source, SessionSource::Image);
        assert_eq!(resolved.agent, "deepwriter@latest");
    }

    #[test]
    fn unknown_catalog_name_errors_with_known_list() {
        let agents = vec![
            ("base".to_string(), "base".to_string()),
            ("git".to_string(), "git".to_string()),
        ];
        let err = resolve_agent_name("nope", &agents).unwrap_err();
        assert_eq!(err.message, "unknown agent 'nope'. known agents: base, git");
    }
}
