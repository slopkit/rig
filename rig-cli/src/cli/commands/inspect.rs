//! `rig inspect <ref>`.
//!
//! Port of `inspectTarget` / `resolveInspectTarget` / the `printLayer`,
//! `printAgent`, and `formatPulledInspect` renderers in
//! `rig/src/lib/inspect.ts`. Lookup order matches the TypeScript:
//!
//!   1. pulled image refs (`host/…`, `s3://…`, `name@tag`) resolve against the
//!      local index *before* the workspace, so `rig inspect` works without a
//!      workspace flake;
//!   2. explicit filesystem paths (`./x`, `/x`, `layers/x`, …) evaluate that
//!      `default.nix` via the impure `.#rig.inspect` output;
//!   3. catalog names resolve from the workspace (`eval_layer` / `eval_agent`),
//!      with local names winning over the pulled index;
//!   4. anything else falls back to the pulled index, else
//!      `unknown layer or agent '<raw>'`.
//!
//! Human text is the contract; `--json` emits the resolved target (or the full
//! card for a pulled image).

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use crate::core::card::ArtifactCard;
use crate::core::error::RigError;
use crate::core::image_ref::{is_image_repo_ref, ImageKind};
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::root::is_kit_root;
use crate::nix::eval::{
    eval_agent, eval_layer, eval_local_path, AgentMeta, Catalog, LayerMeta, LocalInspect,
};
use crate::registry::local_images::{list_local_inspect_images, open_rig_db, LocalInspectImage};

/// Where a resolved target came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetSource {
    Local,
    Pulled,
}

/// One resolved inspect target, mirroring the TypeScript `InspectTarget`.
#[derive(Debug, Clone)]
struct InspectTarget {
    source: TargetSource,
    kind: ImageKind,
    name: String,
    tag: Option<String>,
    path: Option<String>,
    pulled: Option<LocalInspectImage>,
}

/// The `--json` view of a pulled image.
#[derive(Serialize)]
struct PulledJson {
    source: &'static str,
    kind: &'static str,
    name: String,
    tag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    card: ArtifactCard,
}

/// Run `rig inspect`. Returns the process exit code.
pub fn run(root: &Path, name: &str, cwd: &Path, out: &Output) -> i32 {
    match inspect(root, name, cwd, out) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn inspect(root: &Path, name: &str, cwd: &Path, out: &Output) -> Result<(), RigError> {
    let paths = Paths::from_env();
    let db = open_rig_db(paths.data_dir())?;
    let pulled = list_local_inspect_images(&db)?;
    // `inspectTarget` always resolves against an empty catalog: local names are
    // handled by the workspace branch below, not by `resolveInspectTarget`.
    let catalog = Catalog::default();

    // Image refs are never local paths or catalog names. Resolve them from the
    // pulled index before evaluating RIG_ROOT, which may be unavailable.
    if is_pulled_inspect_ref(name) {
        let target = resolve_inspect_target(name, cwd, &catalog, &pulled)?;
        return print_pulled(&target, out);
    }

    if is_explicit_inspect_path(name) {
        let target = resolve_inspect_target(name, cwd, &catalog, &pulled)?;
        let path = target.path.clone().unwrap_or_default();
        match target.kind {
            ImageKind::Layer => match eval_local_path(root, &path, ImageKind::Layer, &target.name)?
            {
                LocalInspect::Layer(layer) => print_layer(&layer, out),
                LocalInspect::Agent(_) => unreachable!("layer eval returned an agent"),
            },
            ImageKind::Agent => match eval_local_path(root, &path, ImageKind::Agent, &target.name)?
            {
                LocalInspect::Agent(agent) => print_agent(&agent, target.path.as_deref(), out),
                LocalInspect::Layer(_) => unreachable!("agent eval returned a layer"),
            },
        }
        return Ok(());
    }

    if is_kit_root(root) {
        if root.join("layers").join(name).join("default.nix").exists() {
            let layer = eval_layer(root, name)?;
            print_layer(&layer, out);
            return Ok(());
        }
        if root.join("agents").join(name).join("default.nix").exists() {
            let agent = eval_agent(root, name)?;
            print_agent(&agent, None, out);
            return Ok(());
        }
        if let Ok(layer) = eval_layer(root, name) {
            print_layer(&layer, out);
            return Ok(());
        }
        if let Ok(agent) = eval_agent(root, name) {
            print_agent(&agent, None, out);
            return Ok(());
        }
    }

    let target = resolve_inspect_target(name, cwd, &catalog, &pulled)?;
    print_pulled(&target, out)
}

fn print_pulled(target: &InspectTarget, out: &Output) -> Result<(), RigError> {
    let pulled = target
        .pulled
        .as_ref()
        .ok_or_else(|| RigError::new("internal: pulled target is missing its image"))?;
    let card: ArtifactCard = serde_json::from_str(&pulled.card)
        .map_err(|e| RigError::new(format!("invalid card JSON for '{}': {e}", pulled.image)))?;
    if out.json {
        out.print_json(&PulledJson {
            source: "pulled",
            kind: target.kind.as_str(),
            name: target.name.clone(),
            tag: target.tag.clone().unwrap_or_else(|| "latest".to_string()),
            path: target.path.clone(),
            card,
        });
    } else {
        out.human(&format_pulled_inspect(&card));
    }
    Ok(())
}

fn print_layer(layer: &LayerMeta, out: &Output) {
    if out.json {
        out.print_json(&serde_json::json!({
            "source": "local",
            "kind": "layer",
            "name": layer.name,
            "path": layer.dir,
        }));
    } else {
        out.human(&render_layer(layer));
    }
}

fn print_agent(agent: &AgentMeta, path: Option<&str>, out: &Output) {
    if out.json {
        let mut obj = serde_json::Map::new();
        obj.insert("source".to_string(), "local".into());
        obj.insert("kind".to_string(), "agent".into());
        obj.insert("name".to_string(), agent.name.clone().into());
        if let Some(path) = path {
            obj.insert("path".to_string(), path.into());
        }
        out.print_json(&serde_json::Value::Object(obj));
    } else {
        out.human(&render_agent(agent));
    }
}

/// True for `isImageRepoRef(input)` or a bare `name@tag`.
fn is_pulled_inspect_ref(raw: &str) -> bool {
    let input = raw.trim();
    is_image_repo_ref(input) || re_at_seg().is_match(input)
}

/// True for a filesystem path, matching `isExplicitInspectPath`.
fn is_explicit_inspect_path(raw: &str) -> bool {
    if raw.starts_with("http://") || raw.starts_with("https://") || is_image_repo_ref(raw) {
        return false;
    }
    Path::new(raw).is_absolute()
        || raw == "."
        || raw == ".."
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.contains('/')
}

fn re_at_seg() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[A-Za-z0-9._-]+@[A-Za-z0-9._-]+$").unwrap())
}

/// Resolve a target, mirroring the TypeScript `resolveInspectTarget`.
fn resolve_inspect_target(
    raw: &str,
    cwd: &Path,
    catalog: &Catalog,
    pulled: &[LocalInspectImage],
) -> Result<InspectTarget, RigError> {
    let input = raw.trim();

    if is_explicit_inspect_path(input) {
        let resolved = normalize_path(&cwd.join(input));
        if !resolved.exists() {
            return Err(RigError::new(format!("no layer or agent at {input}")));
        }
        let path = if resolved.is_dir() {
            resolved.join("default.nix")
        } else {
            resolved
        };
        let is_default_nix = path
            .file_name()
            .map(|name| name == "default.nix")
            .unwrap_or(false);
        if !is_default_nix || !path.exists() {
            return Err(RigError::new(format!("no layer or agent at {input}")));
        }
        let artifact_dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let name = artifact_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let parent = artifact_dir
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let kind = if parent == "agents" {
            ImageKind::Agent
        } else if parent == "layers" {
            ImageKind::Layer
        } else if catalog.agents.contains_key(&name) {
            ImageKind::Agent
        } else {
            ImageKind::Layer
        };
        return Ok(InspectTarget {
            source: TargetSource::Local,
            kind,
            name,
            tag: None,
            path: Some(path.to_string_lossy().into_owned()),
            pulled: None,
        });
    }

    if let Some(layer) = catalog.layers.get(input) {
        return Ok(InspectTarget {
            source: TargetSource::Local,
            kind: ImageKind::Layer,
            name: input.to_string(),
            tag: None,
            path: Some(layer.dir.clone()),
            pulled: None,
        });
    }
    if catalog.agents.contains_key(input) {
        return Ok(InspectTarget {
            source: TargetSource::Local,
            kind: ImageKind::Agent,
            name: input.to_string(),
            tag: None,
            path: None,
            pulled: None,
        });
    }

    let image_ref = is_image_repo_ref(input);
    let found = pulled.iter().find(|item| {
        item.image == input
            || format!("{}@{}", item.name, item.tag) == input
            || (item.name == input && item.tag == "latest")
            || (image_ref && item.image == input)
    });
    if let Some(item) = found {
        let kind = if item.kind == "layer" {
            ImageKind::Layer
        } else {
            ImageKind::Agent
        };
        return Ok(InspectTarget {
            source: TargetSource::Pulled,
            kind,
            name: item.name.clone(),
            tag: Some(item.tag.clone()),
            path: None,
            pulled: Some(item.clone()),
        });
    }

    Err(RigError::new(format!("unknown layer or agent '{raw}'")))
}

/// Lexically normalize a path (drop `.`, apply `..`), as `path.resolve` does.
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Render a pulled business card, matching `formatPulledInspect`.
pub fn format_pulled_inspect(card: &ArtifactCard) -> String {
    let mut lines = vec![
        format!("=== {}: {} ===", card.kind.as_str(), card.name),
        "source: pulled image".to_string(),
        format!("image: {}", card.image),
        format!("description: {}", card.description),
    ];
    if let Some(store_path) = &card.store_path {
        lines.push(format!("store path: {store_path}"));
    }
    if let Some(materialize) = &card.materialize_store_path {
        lines.push(format!("materialize store path: {materialize}"));
    }
    lines.push(format!(
        "compose: {}",
        join_or(&card.compose, " → ", "(none)")
    ));
    lines.push(format!(
        "depends: {}",
        join_or(&card.depends, ", ", "(none)")
    ));
    let skills: Vec<String> = match &card.skill_details {
        Some(details) => details.iter().map(|s| s.name.clone()).collect(),
        None => card.skills.clone(),
    };
    lines.push(format!("skills: {}", join_or(&skills, ", ", "(none)")));
    let mcp: Vec<String> = match &card.mcp_servers {
        Some(servers) => servers.iter().map(|s| s.name.clone()).collect(),
        None => card.mcp.clone(),
    };
    lines.push(format!("mcp: {}", join_or(&mcp, ", ", "(none)")));
    let secrets: Vec<String> = card.secrets.iter().map(|s| s.name.clone()).collect();
    lines.push(format!("secrets: {}", join_or(&secrets, ", ", "(none)")));
    let network = card
        .sandbox_rules
        .as_ref()
        .map(|rules| rules.network_allow.join(", "))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| card.sandbox.network_allow.to_string());
    let writes = card
        .sandbox_rules
        .as_ref()
        .map(|rules| rules.write_allow.join(", "))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| card.sandbox.write_allow.to_string());
    lines.push(format!("sandbox: network={network} writes={writes}"));
    lines.join("\n")
}

fn render_agent(agent: &AgentMeta) -> String {
    let mut lines = vec![
        format!("=== agent: {} ===", agent.name),
        "source: local workspace".to_string(),
        format!("description: {}", agent.description),
        format!(
            "compose (declared): {}",
            if agent.compose_declared.is_empty() {
                "(none)".to_string()
            } else {
                agent.compose_declared.join(" → ")
            }
        ),
        format!("compose (resolved): {}", agent.compose.join(" → ")),
    ];
    if !agent.skills.is_empty() {
        let skills: Vec<String> = agent.skills.iter().map(|s| s.name.clone()).collect();
        lines.push(format!("skills: {}", skills.join(", ")));
    }
    if !agent.harnesses.is_empty() {
        lines.push(format!("harnesses: {}", agent.harnesses.join(", ")));
    }
    lines.push("layers:".to_string());
    for name in &agent.compose {
        if let Some(layer) = agent.layers.get(name) {
            lines.push(format!(
                "  {name}: skills={} mcp={} hooks={}",
                layer.skills.len(),
                layer.mcp.len(),
                layer.hooks.len()
            ));
        }
    }
    lines.join("\n")
}

fn render_layer(layer: &LayerMeta) -> String {
    let mut lines = vec![
        format!("=== layer: {} ===", layer.name),
        "source: local workspace".to_string(),
        format!("path: {}", layer.dir),
        format!("description: {}", layer.description),
    ];
    if let Some(image) = &layer.image {
        lines.push(format!("image: {image}"));
    }
    if !layer.compose.is_empty() {
        lines.push(format!("compose: {}", layer.compose.join(" → ")));
    }
    lines.push(format!(
        "depends: {}",
        join_or(&layer.depends, ", ", "(none)")
    ));
    let skills: Vec<String> = layer.skills.iter().map(|s| s.name.clone()).collect();
    lines.push(format!("skills: {}", join_or(&skills, ", ", "(none)")));
    let mcp: Vec<String> = layer.mcp.keys().cloned().collect();
    lines.push(format!("mcp: {}", join_or(&mcp, ", ", "(none)")));
    lines.push(format!(
        "sandbox: allowNet={} denyNet={} writeAllow={}",
        layer.sandbox.network_allow.len(),
        layer.sandbox.network_deny.len(),
        layer.sandbox.fs_write_allow.len()
    ));
    let files: Vec<String> = layer.files.iter().map(|f| f.path.clone()).collect();
    lines.push(format!("files: {}", join_or(&files, ", ", "(none)")));
    let hooks: Vec<String> = layer.hooks.iter().map(|h| h.id.clone()).collect();
    lines.push(format!("hooks: {}", join_or(&hooks, ", ", "(none)")));
    let secret_names: Vec<String> = layer.secrets.keys().cloned().collect();
    if !secret_names.is_empty() {
        lines.push(format!("secrets: {}", secret_names.join(", ")));
    }
    lines.join("\n")
}

fn join_or(items: &[String], separator: &str, empty: &str) -> String {
    if items.is_empty() {
        empty.to_string()
    } else {
        items.join(separator)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn empty_catalog() -> Catalog {
        Catalog {
            layers: BTreeMap::new(),
            agents: BTreeMap::new(),
        }
    }

    fn pulled_agent(name: &str, tag: &str) -> LocalInspectImage {
        LocalInspectImage {
            id: 1,
            kind: "agent".to_string(),
            name: name.to_string(),
            tag: tag.to_string(),
            image: format!("https://repo.slopkit.dev/agents/{name}@{tag}"),
            store_path: None,
            card: format!(r#"{{"kind":"agent","name":"{name}","tag":"{tag}"}}"#),
        }
    }

    #[test]
    fn classifies_pulled_refs_and_paths() {
        assert!(is_pulled_inspect_ref("deepwriter@latest"));
        assert!(is_pulled_inspect_ref(
            "https://repo.slopkit.dev/agents/x@latest"
        ));
        assert!(is_pulled_inspect_ref("repo.slopkit.dev/agents/x"));
        assert!(!is_pulled_inspect_ref("deepwriter"));
        assert!(!is_pulled_inspect_ref("layers/base"));

        assert!(is_explicit_inspect_path("./x"));
        assert!(is_explicit_inspect_path("../layers/base"));
        assert!(is_explicit_inspect_path("/abs/layers/base"));
        assert!(is_explicit_inspect_path("layers/base"));
        assert!(is_explicit_inspect_path("."));
        assert!(!is_explicit_inspect_path("deepwriter"));
        assert!(!is_explicit_inspect_path(
            "https://repo.slopkit.dev/agents/x"
        ));
        assert!(!is_explicit_inspect_path("repo.slopkit.dev/agents/x"));
    }

    #[test]
    fn unknown_name_errors_with_the_raw_ref() {
        let err =
            resolve_inspect_target(" nope ", Path::new("."), &empty_catalog(), &[]).unwrap_err();
        assert_eq!(err.message, "unknown layer or agent ' nope '");
    }

    #[test]
    fn pulled_name_at_latest_matches_a_bare_name() {
        let pulled = vec![pulled_agent("deepwriter", "latest")];
        let target =
            resolve_inspect_target("deepwriter", Path::new("."), &empty_catalog(), &pulled)
                .unwrap();
        assert_eq!(target.source, TargetSource::Pulled);
        assert_eq!(target.kind, ImageKind::Agent);
        assert_eq!(target.name, "deepwriter");
        assert_eq!(target.tag.as_deref(), Some("latest"));

        let tagged = resolve_inspect_target(
            "deepwriter@v1",
            Path::new("."),
            &empty_catalog(),
            &[pulled_agent("deepwriter", "v1")],
        )
        .unwrap();
        assert_eq!(tagged.tag.as_deref(), Some("v1"));
    }

    #[test]
    fn missing_explicit_path_errors() {
        let dir = std::env::temp_dir().join(format!("rig-inspect-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = resolve_inspect_target("./ghost", &dir, &empty_catalog(), &[]).unwrap_err();
        assert_eq!(err.message, "no layer or agent at ./ghost");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_path_classifies_by_parent_dir() {
        let dir = std::env::temp_dir().join(format!("rig-inspect-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/foo")).unwrap();
        std::fs::write(dir.join("agents/foo/default.nix"), "{}").unwrap();

        let target = resolve_inspect_target("agents/foo", &dir, &empty_catalog(), &[]).unwrap();
        assert_eq!(target.kind, ImageKind::Agent);
        assert_eq!(target.name, "foo");
        assert!(target.path.unwrap().ends_with("agents/foo/default.nix"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pulled_render_matches_ts_shape() {
        let card = ArtifactCard {
            kind: ImageKind::Agent,
            name: "deepwriter".to_string(),
            tag: "latest".to_string(),
            image: "https://repo.slopkit.dev/agents/deepwriter@latest".to_string(),
            description: "writes deeply".to_string(),
            compose: vec!["base".to_string(), "opencode".to_string()],
            depends: vec!["base".to_string()],
            sandbox: crate::core::card::CardSandboxCounts {
                network_allow: 0,
                write_allow: 0,
            },
            ..ArtifactCard::default()
        };
        assert_eq!(
            format_pulled_inspect(&card),
            "=== agent: deepwriter ===\n\
             source: pulled image\n\
             image: https://repo.slopkit.dev/agents/deepwriter@latest\n\
             description: writes deeply\n\
             compose: base → opencode\n\
             depends: base\n\
             skills: (none)\n\
             mcp: (none)\n\
             secrets: (none)\n\
             sandbox: network=0 writes=0"
        );
    }

    #[test]
    fn layer_render_matches_ts_shape() {
        let layer = LayerMeta {
            name: "git".to_string(),
            description: "git layer".to_string(),
            dir: "/ws/layers/git".to_string(),
            compose: vec!["base".to_string()],
            depends: vec!["base".to_string()],
            ..LayerMeta::default()
        };
        assert_eq!(
            render_layer(&layer),
            "=== layer: git ===\n\
             source: local workspace\n\
             path: /ws/layers/git\n\
             description: git layer\n\
             compose: base\n\
             depends: base\n\
             skills: (none)\n\
             mcp: (none)\n\
             sandbox: allowNet=0 denyNet=0 writeAllow=0\n\
             files: (none)\n\
             hooks: (none)"
        );
    }

    #[test]
    fn agent_render_matches_ts_shape() {
        let agent = AgentMeta {
            name: "deepwriter".to_string(),
            description: "an agent".to_string(),
            compose_declared: vec!["git".to_string()],
            compose: vec!["base".to_string(), "git".to_string()],
            ..AgentMeta::default()
        };
        assert_eq!(
            render_agent(&agent),
            "=== agent: deepwriter ===\n\
             source: local workspace\n\
             description: an agent\n\
             compose (declared): git\n\
             compose (resolved): base → git\n\
             layers:"
        );
    }
}
