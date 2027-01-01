//! Resolve `rig session create --agent` against an image ref, the pulled index,
//! or the local workspace catalog. Port of `rig/src/lib/session-agent.ts`.

use std::collections::BTreeMap;
use std::path::Path;

use crate::core::error::RigError;
use crate::core::image_ref::is_session_image_ref;
use crate::registry::local_images::{find_local_agent, open_rig_db, LocalImage};
use rig_nix::eval::{eval_agent_names, eval_catalog, eval_one_agent, AgentMeta, Catalog};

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
        let found = catalog_agent(
            trimmed,
            eval_one_agent(root, trimmed),
            || eval_agent_names(root),
            || eval_catalog(root),
        );
        return match (found, pulled) {
            (Ok(name), _) => Ok(ResolvedSessionAgent {
                source: SessionSource::Catalog,
                agent: name,
                image: trimmed.to_string(),
            }),
            (Err(_), Some(image)) => Ok(pulled_result(&image.image, trimmed)),
            (Err(err), None) => Err(err),
        };
    }

    match pulled {
        Some(image) => Ok(pulled_result(&image.image, trimmed)),
        None => Err(RigError::new(format!("pulled agent not found: {trimmed}"))),
    }
}

/// The name of the workspace agent `input` names. `alone` is that agent,
/// evaluated without the others. When it does not answer, `names` tells whether
/// it is absent or exported by another directory. Whatever those two leave
/// open, a broken agent above all, the whole `catalog` decides, and its error
/// is the one to show.
fn catalog_agent(
    input: &str,
    alone: Result<AgentMeta, rig_nix::Error>,
    names: impl FnOnce() -> Result<BTreeMap<String, String>, rig_nix::Error>,
    catalog: impl FnOnce() -> Result<Catalog, rig_nix::Error>,
) -> Result<String, RigError> {
    if alone.as_ref().is_ok_and(|agent| agent.name == input) {
        return Ok(input.to_string());
    }
    let names: Vec<String> = match names() {
        Ok(names) if alone.is_ok() || !names.contains_key(input) => names.into_values().collect(),
        _ => catalog()?.agents.into_values().map(|a| a.name).collect(),
    };
    resolve_agent_name(input, &names)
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

/// Exact-name resolution against exported agent names (TS `resolveAgentName`).
///
/// Catalog attr keys are workspace directory names; callers pass exported names.
pub fn resolve_agent_name(input: &str, names: &[String]) -> Result<String, RigError> {
    if let Some(name) = names.iter().find(|name| name.as_str() == input) {
        return Ok(name.clone());
    }
    let mut known: Vec<String> = names.to_vec();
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
        let resolved = resolve_session_agent(&root, &root, "deepwriter:latest").unwrap();
        assert_eq!(resolved.source, SessionSource::Image);
        assert_eq!(resolved.agent, "deepwriter:latest");
    }

    /// A directory of a made-up workspace: the name its agent exports, or what
    /// nix says of it. `Rest` is broken in a field other than the name.
    #[derive(Clone)]
    enum Made {
        Good(String),
        Rest(String),
        Broken,
    }

    fn said(dir: &str) -> rig_nix::Error {
        rig_nix::Error::new(format!("error in agents/{dir}"))
    }

    /// The whole evaluation: the first broken agent fails it.
    fn whole(made: &BTreeMap<String, Made>) -> Result<Catalog, rig_nix::Error> {
        let mut catalog = Catalog::default();
        for (dir, agent) in made {
            catalog.agents.insert(dir.clone(), alone(made, dir)?);
            assert!(matches!(agent, Made::Good(_)));
        }
        Ok(catalog)
    }

    fn alone(made: &BTreeMap<String, Made>, dir: &str) -> Result<AgentMeta, rig_nix::Error> {
        match made.get(dir) {
            Some(Made::Good(name)) => Ok(AgentMeta {
                name: name.clone(),
                ..Default::default()
            }),
            Some(_) => Err(said(dir)),
            None => Err(rig_nix::Error::new("no such attribute")),
        }
    }

    fn names(made: &BTreeMap<String, Made>) -> Result<BTreeMap<String, String>, rig_nix::Error> {
        made.iter()
            .map(|(dir, agent)| match agent {
                Made::Good(name) | Made::Rest(name) => Ok((dir.clone(), name.clone())),
                Made::Broken => Err(said(dir)),
            })
            .collect()
    }

    /// Against the rule this replaced: evaluate everything, then look for the
    /// name. Where that answered, the answer is the same; where it failed for
    /// the agent itself or because there is none, so is the text. Only another
    /// agent's fault no longer stands in the way.
    #[test]
    fn a_lookup_answers_what_the_whole_catalog_answers() {
        let mut seed = 0x9e37_79b9_u32;
        let mut below = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let (mut found, mut unknown, mut broken, mut past_another) = (0, 0, 0, 0);
        for case in 0..600 {
            let faults = below(3) == 0;
            let made: BTreeMap<String, Made> = (0..below(6))
                .map(|_| {
                    let dir = format!("a{}", below(6));
                    let exported = if below(4) == 0 {
                        format!("a{}", below(6))
                    } else {
                        dir.clone()
                    };
                    let agent = match below(6) {
                        0 if faults => Made::Rest(exported),
                        1 if faults => Made::Broken,
                        _ => Made::Good(exported),
                    };
                    (dir, agent)
                })
                .collect();
            let input = format!("a{}", below(6));
            let new = catalog_agent(
                &input,
                alone(&made, &input),
                || names(&made),
                || whole(&made),
            )
            .map_err(|err| err.message);
            let old = whole(&made).map_err(RigError::from).and_then(|catalog| {
                let names: Vec<String> = catalog.agents.into_values().map(|a| a.name).collect();
                resolve_agent_name(&input, &names)
            });
            match old {
                Ok(name) => {
                    assert_eq!(new, Ok(name), "case {case}");
                    found += 1;
                }
                Err(err) if whole(&made).is_ok() => {
                    assert_eq!(new, Err(err.message), "case {case}");
                    unknown += 1;
                }
                Err(err) => match (new, made.get(&input)) {
                    // Its own directory is broken: nobody else may answer.
                    (new, Some(Made::Rest(_) | Made::Broken)) => {
                        assert_eq!(new, Err(err.message), "case {case}");
                        broken += 1;
                    }
                    (Ok(name), _) => {
                        assert_eq!(name, input, "case {case}");
                        past_another += 1;
                    }
                    (Err(text), _) => assert!(
                        text == err.message || text.starts_with("unknown agent"),
                        "case {case}: {text}"
                    ),
                },
            }
        }
        assert!(
            found > 50 && unknown > 50 && broken > 10 && past_another > 10,
            "{found} {unknown} {broken} {past_another}"
        );
    }

    #[test]
    fn a_workspace_agent_is_found_without_asking_for_the_others() {
        let made = BTreeMap::from([("echo".to_string(), Made::Good("echo".to_string()))]);
        let found = catalog_agent(
            "echo",
            alone(&made, "echo"),
            || panic!("asked for every name"),
            || panic!("asked for the whole catalog"),
        );
        assert_eq!(found.unwrap(), "echo");
        // One that is not there costs the names, not the whole catalog.
        let missing = catalog_agent(
            "nope",
            alone(&made, "nope"),
            || names(&made),
            || panic!("asked for the whole catalog"),
        );
        assert_eq!(
            missing.unwrap_err().message,
            "unknown agent 'nope'. known agents: echo"
        );
    }

    #[test]
    fn unknown_catalog_name_errors_with_known_list() {
        let agents = vec!["base".to_string(), "git".to_string()];
        let err = resolve_agent_name("nope", &agents).unwrap_err();
        assert_eq!(err.message, "unknown agent 'nope'. known agents: base, git");
    }
}
