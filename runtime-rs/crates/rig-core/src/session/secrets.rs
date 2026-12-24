//! Secretspec-backed secret checks.
//!
//! [`check`] backs `rig secrets check`: it enumerates the secrets declared by
//! an agent's composed layers via `nix eval` (`agent.compose` order, first
//! occurrence wins) and resolves each value with the `secretspec` crate against
//! the agent's manifest chain — the workspace manifest
//! (`agents/<agent>/secretspec.toml`) then the materialized home manifest
//! (`<root>/.agent/secretspec.toml`), the home one winning per name.
//!
//! [`load_agent_secrets_sync`] backs the `session create` fail-fast check. It
//! no longer reads its own `[profiles.default]` list: required names come from
//! the `secretspec` crate report (which itself follows `project.extends`), and
//! values resolve through the crate's `env` provider plus the workspace `.env`.
//! Only descriptions are still read by a plain TOML walk of `project.extends`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use secretspec::Secrets;

use crate::core::error::RigError;
use crate::session::secretspec_util;
use rig_nix::eval::{eval_agent, AgentMeta};

#[derive(Debug, Clone, Default)]
pub struct AgentSecrets {
    pub values: BTreeMap<String, String>,
    pub missing: Vec<String>,
    pub missing_required: Vec<String>,
    pub hints: BTreeMap<String, String>,
}

/// One secret declared by a composed layer, in `agent.compose` order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeclaredSecret {
    name: String,
    required: bool,
}

pub fn manifest_path(root: &Path, agent: &str) -> PathBuf {
    root.join("agents").join(agent).join("secretspec.toml")
}

/// The materialized agent home manifest (`<root>/.agent/secretspec.toml`).
pub fn home_manifest_path(root: &Path) -> PathBuf {
    root.join(".agent").join("secretspec.toml")
}

/// Run `rig secrets check <agent>` and return its exact stdout text.
pub fn check(root: &Path, agent: &str) -> Result<String, RigError> {
    let evaluated = eval_agent(root, agent)?;
    let declared = declared_secrets(&evaluated);
    let names: Vec<String> = declared.iter().map(|secret| secret.name.clone()).collect();

    let workspace = resolve_manifest(
        root,
        &manifest_path(root, &evaluated.name),
        &names,
        "rig secrets check",
    )?;
    let home = resolve_manifest(root, &home_manifest_path(root), &names, "rig secrets check")?;

    // The home manifest is merged last and wins per name (TS `mergeSecrets`).
    let mut values = workspace;
    values.extend(home);

    Ok(render_check(&evaluated.name, &declared, &values))
}

/// Collect the secrets of each composed layer, first declaration wins.
fn declared_secrets(agent: &AgentMeta) -> Vec<DeclaredSecret> {
    let mut seen = BTreeSet::new();
    let mut declared = Vec::new();
    for layer_name in &agent.compose {
        let Some(layer) = agent.layers.get(layer_name) else {
            continue;
        };
        for (name, secret) in &layer.secrets {
            if seen.insert(name.clone()) {
                declared.push(DeclaredSecret {
                    name: name.clone(),
                    required: secret.required,
                });
            }
        }
    }
    declared
}

fn render_check(
    agent: &str,
    declared: &[DeclaredSecret],
    values: &BTreeMap<String, String>,
) -> String {
    let mut lines = vec![format!("secrets {agent}")];
    for secret in declared {
        let found = values
            .get(&secret.name)
            .map(|value| !value.is_empty())
            .unwrap_or(false);
        let status = if found { "found" } else { "missing" };
        let required = if secret.required { " required" } else { "" };
        lines.push(format!("  {}\t{status}{required}", secret.name));
    }
    lines.join("\n")
}

/// Resolve `names` against one manifest, values only. `env` is the base and a
/// workspace `.env` (dotenv) wins on overlap, matching the TypeScript
/// `loadSecretsFromManifest`. A missing manifest resolves to no values.
fn resolve_manifest(
    root: &Path,
    manifest: &Path,
    names: &[String],
    reason: &str,
) -> Result<BTreeMap<String, String>, RigError> {
    resolve_manifest_with(root, manifest, names, reason, &|_| true)
}

/// [`resolve_manifest`], reading the process environment (and the runtime's
/// startup copy of it) only for the names `from_env` admits. The `.env` next
/// to `root` is read for every name.
fn resolve_manifest_with(
    root: &Path,
    manifest: &Path,
    names: &[String],
    reason: &str,
    from_env: &dyn Fn(&str) -> bool,
) -> Result<BTreeMap<String, String>, RigError> {
    let mut values = BTreeMap::new();
    if !manifest.exists() {
        return Ok(values);
    }
    let env_spec = load_spec(manifest, "env", reason)?;
    let dotenv_spec = load_spec(manifest, &dotenv_provider(root), reason)?;

    for name in names {
        let value = match secretspec_util::resolve_named_text(&dotenv_spec, name)? {
            Some(value) => Some(value),
            None if from_env(name) => secretspec_util::resolve_named_text(&env_spec, name)?
                // The runtime clears secrets from its process environment at
                // startup and keeps the startup copy: read it there.
                .or_else(|| crate::core::env::var(name).ok()),
            None => None,
        };
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            values.insert(name.clone(), value);
        }
    }
    Ok(values)
}

/// Load a manifest, select the `development` profile, and pin one provider.
fn load_spec(manifest: &Path, provider: &str, reason: &str) -> Result<Secrets, RigError> {
    let mut spec = Secrets::load_from(manifest).map_err(secretspec_util::format_error)?;
    spec.set_profile("development");
    spec.set_provider(provider.to_string());
    Ok(spec.with_reason(reason))
}

/// The dotenv provider URI: `<root>/.env`, never one found elsewhere (the
/// process's working directory is not the agent's). Without one, a path that
/// does not exist, so the provider reads nothing.
fn dotenv_provider(root: &Path) -> String {
    let path = root.join(".env");
    if path.is_file() {
        format!("dotenv://{}", path.display())
    } else {
        format!("dotenv://{}", root.join(".env.absent").display())
    }
}

/// Required secret names for `agents/<agent>`, following `project.extends`, via
/// the secretspec crate's value-free report (TS `requiredSecretNames`).
fn required_secret_names(manifest: &Path) -> Result<Vec<String>, RigError> {
    let mut spec = Secrets::load_from(manifest).map_err(secretspec_util::format_error)?;
    spec.set_profile("default");
    spec.set_provider("env");
    let spec = spec.with_reason("rig session required-secrets check");
    let report = spec.report().map_err(secretspec_util::format_error)?;
    Ok(report
        .secrets
        .into_iter()
        .filter(|secret| secret.required)
        .map(|secret| secret.name)
        .collect())
}

/// Every secret name declared by the manifest chain, required and optional, via
/// the secretspec crate's value-free report. This is what lets the runtime
/// forward a layer's declared secrets without naming any of them itself.
fn declared_secret_names(manifest: &Path) -> Result<Vec<String>, RigError> {
    let mut spec = Secrets::load_from(manifest).map_err(secretspec_util::format_error)?;
    spec.set_profile("development");
    spec.set_provider("env");
    let spec = spec.with_reason("rig session declared secrets");
    let report = spec.report().map_err(secretspec_util::format_error)?;
    Ok(report
        .secrets
        .into_iter()
        .map(|secret| secret.name)
        .collect())
}

/// Resolve every secret the manifest chain declares (required or optional) from
/// the `env`/dotenv providers, skipping any no provider supplies. The layer is
/// the source of truth for which host variables reach a session; the runtime
/// owns no allowlist.
pub fn load_declared_secret_values(
    manifest: &Path,
    root: &Path,
) -> Result<BTreeMap<String, String>, RigError> {
    if !manifest.exists() {
        return Ok(BTreeMap::new());
    }
    load_declared_secret_values_with(manifest, root, &|_| true)
}

/// [`load_declared_secret_values`] that reads the environment only for the
/// names `from_env` admits: a runtime gives a session only the host variables
/// its operator listed for the agent.
pub fn load_declared_secret_values_with(
    manifest: &Path,
    root: &Path,
    from_env: &dyn Fn(&str) -> bool,
) -> Result<BTreeMap<String, String>, RigError> {
    if !manifest.exists() {
        return Ok(BTreeMap::new());
    }
    let names = declared_secret_names(manifest)?;
    resolve_manifest_with(
        root,
        manifest,
        &names,
        "rig session declared secrets",
        from_env,
    )
}

/// Resolve an `extends` entry relative to the manifest that declares it.
/// Mirrors `resolveExtendPath` in `session-secrets.ts`.
fn resolve_extend_path(from_manifest: &Path, rel: &str) -> PathBuf {
    let base = from_manifest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(rel);
    if rel.ends_with(".toml") {
        base
    } else {
        base.join("secretspec.toml")
    }
}

/// `profiles.default` descriptions, walking `project.extends` so the layer copy
/// wins over the manifests it extends. Mirrors `secretDescriptionsFromManifest`.
fn secret_descriptions_from_manifest(path: &Path) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(value) = text.parse::<toml::Value>() else {
        return BTreeMap::new();
    };

    let mut out = BTreeMap::new();
    if let Some(extends) = value
        .get("project")
        .and_then(|project| project.get("extends"))
        .and_then(toml::Value::as_array)
    {
        for rel in extends.iter().filter_map(toml::Value::as_str) {
            let child = resolve_extend_path(path, rel);
            out.extend(secret_descriptions_from_manifest(&child));
        }
    }
    if let Some(defaults) = value
        .get("profiles")
        .and_then(|profiles| profiles.get("default"))
        .and_then(toml::Value::as_table)
    {
        for (name, decl) in defaults {
            if let Some(description) = decl.get("description").and_then(toml::Value::as_str) {
                if !description.is_empty() {
                    out.insert(name.clone(), description.to_string());
                }
            }
        }
    }
    out
}

/// Required secrets declared by the agent's manifest chain.
///
/// This backs the `session create` pre-check. A genuinely missing manifest has
/// no requirements (`Ok`); a manifest the crate rejects (unsupported revision,
/// provider/config error) is surfaced as a `RigError` rather than misreported
/// as every secret missing. Descriptions come from a plain TOML walk of
/// `project.extends` (the secretspec crate report does not expose them).
pub fn load_agent_secrets_sync(root: &Path, agent: &str) -> Result<AgentSecrets, RigError> {
    load_secrets_from_manifest(&manifest_path(root, agent), root)
}

/// Load secretspec values from an arbitrary manifest path (e.g. a materialized
/// agent home's `secretspec.toml`). Missing manifest → no requirements.
pub fn load_secrets_from_manifest(manifest: &Path, root: &Path) -> Result<AgentSecrets, RigError> {
    if !manifest.exists() {
        return Ok(AgentSecrets::default());
    }

    let names = required_secret_names(manifest)?;
    let values = resolve_manifest(root, manifest, &names, "rig session secrets")?;
    let descriptions = secret_descriptions_from_manifest(manifest);
    let mut secrets = AgentSecrets::default();
    for name in names {
        match values.get(&name) {
            Some(value) => {
                secrets.values.insert(name.clone(), value.clone());
            }
            None => {
                if let Some(description) = descriptions.get(&name) {
                    secrets.hints.insert(name.clone(), description.clone());
                }
                secrets.missing_required.push(name.clone());
            }
        }
    }
    secrets.missing = secrets.missing_required.clone();
    Ok(secrets)
}

pub fn assert_required_secrets(secrets: &AgentSecrets) -> Result<(), RigError> {
    if secrets.missing_required.is_empty() {
        return Ok(());
    }
    Err(RigError::new(format_missing_required(
        &secrets.missing_required,
        &secrets.hints,
    )))
}

pub fn format_missing_required(names: &[String], hints: &BTreeMap<String, String>) -> String {
    let mut text = format!(
        "missing required secrets: {} — copy .env.example to .env (or export them) for the layers on this agent",
        names.join(", ")
    );
    let hint_text = names
        .iter()
        .filter_map(|name| hints.get(name))
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if !hint_text.is_empty() {
        text.push_str(&format!(". {hint_text}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_nix::eval::LayerMeta;

    fn agent_with_layers() -> AgentMeta {
        let mut base = LayerMeta {
            name: "base".to_string(),
            ..LayerMeta::default()
        };
        base.secrets.insert(
            "TOKEN".to_string(),
            rig_nix::eval::Secret {
                description: "tok".to_string(),
                required: true,
                ..Default::default()
            },
        );
        base.secrets.insert(
            "OPT".to_string(),
            rig_nix::eval::Secret {
                description: "opt".to_string(),
                required: false,
                ..Default::default()
            },
        );
        let mut git = LayerMeta {
            name: "git".to_string(),
            ..LayerMeta::default()
        };
        // Same name as base: first occurrence (base) wins.
        git.secrets.insert(
            "TOKEN".to_string(),
            rig_nix::eval::Secret {
                description: "override".to_string(),
                required: false,
                ..Default::default()
            },
        );
        git.secrets.insert(
            "GITLAB_TOKEN".to_string(),
            rig_nix::eval::Secret {
                description: "gl".to_string(),
                required: true,
                ..Default::default()
            },
        );

        let mut layers = BTreeMap::new();
        layers.insert("base".to_string(), base);
        layers.insert("git".to_string(), git);
        AgentMeta {
            name: "demo".to_string(),
            compose: vec!["base".to_string(), "git".to_string()],
            layers,
            ..AgentMeta::default()
        }
    }

    #[test]
    fn missing_required_message_includes_hints() {
        let mut hints = BTreeMap::new();
        hints.insert("TOKEN".to_string(), "a token".to_string());
        assert_eq!(
            format_missing_required(&["TOKEN".to_string()], &hints),
            "missing required secrets: TOKEN — copy .env.example to .env (or export them) for the layers on this agent. a token"
        );
    }

    #[test]
    fn absent_manifest_has_no_requirements() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let secrets = load_agent_secrets_sync(&dir, "nope").unwrap();
        assert!(assert_required_secrets(&secrets).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn required_names_follow_extends_chain() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-extends-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/demo")).unwrap();
        std::fs::create_dir_all(dir.join("layers/git")).unwrap();
        std::fs::write(
            dir.join("layers/git/secretspec.toml"),
            r#"[project]
name = "layer-git"
revision = "1.0"

[profiles.default]
INHERITED = { description = "inherited", required = true }
OPTIONAL = { description = "optional", required = false }

[profiles.development]
INHERITED = { description = "inherited", required = true }
OPTIONAL = { description = "optional", required = false }
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("agents/demo/secretspec.toml"),
            r#"[project]
name = "agent-demo"
revision = "1.0"
extends = ["../../layers/git/secretspec.toml"]

[providers]
env = "env://"

[profiles.default]

[profiles.development]
"#,
        )
        .unwrap();

        let names = required_secret_names(&manifest_path(&dir, "demo")).unwrap();
        assert_eq!(names, vec!["INHERITED".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hints_follow_extends_chain_and_layer_copy_wins() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-hints-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/demo")).unwrap();
        std::fs::create_dir_all(dir.join("layers/git")).unwrap();
        std::fs::write(
            dir.join("layers/git/secretspec.toml"),
            r#"[project]
name = "layer-git"
revision = "1.0"

[profiles.default]
INHERITED = { description = "from layer", required = true }
OVERRIDDEN = { description = "from layer", required = true }

[profiles.development]
INHERITED = { description = "from layer", required = true }
OVERRIDDEN = { description = "from layer", required = true }
"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("agents/demo/secretspec.toml"),
            r#"[project]
name = "agent-demo"
revision = "1.0"
extends = ["../../layers/git/secretspec.toml"]

[providers]
env = "env://"

[profiles.default]
OVERRIDDEN = { description = "from agent", required = true }

[profiles.development]
OVERRIDDEN = { description = "from agent", required = true }
"#,
        )
        .unwrap();

        let descriptions = secret_descriptions_from_manifest(&manifest_path(&dir, "demo"));
        assert_eq!(
            descriptions.get("INHERITED").map(String::as_str),
            Some("from layer")
        );
        assert_eq!(
            descriptions.get("OVERRIDDEN").map(String::as_str),
            Some("from agent")
        );

        let secrets = load_agent_secrets_sync(&dir, "demo").unwrap();
        let mut missing = secrets.missing_required.clone();
        missing.sort();
        assert_eq!(
            missing,
            vec!["INHERITED".to_string(), "OVERRIDDEN".to_string()]
        );
        assert_eq!(
            secrets.hints.get("INHERITED").map(String::as_str),
            Some("from layer")
        );
        assert_eq!(
            secrets.hints.get("OVERRIDDEN").map(String::as_str),
            Some("from agent")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_revision_surfaces_an_error() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-badrev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/demo")).unwrap();
        std::fs::write(
            dir.join("agents/demo/secretspec.toml"),
            r#"[project]
name = "agent-demo"
revision = "2.0"

[profiles.default]

[profiles.development]
"#,
        )
        .unwrap();

        let err = load_agent_secrets_sync(&dir, "demo").unwrap_err();
        assert!(
            err.message
                .contains("Unsupported secretspec revision '2.0'"),
            "got: {}",
            err.message
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn declared_secrets_follow_compose_order_and_first_wins() {
        let declared = declared_secrets(&agent_with_layers());
        let names: Vec<&str> = declared.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["OPT", "TOKEN", "GITLAB_TOKEN"]);
        // `TOKEN` keeps base's `required = true`, not git's override.
        assert!(
            declared
                .iter()
                .find(|s| s.name == "TOKEN")
                .unwrap()
                .required
        );
        assert!(
            declared
                .iter()
                .find(|s| s.name == "GITLAB_TOKEN")
                .unwrap()
                .required
        );
    }

    #[test]
    fn render_check_marks_found_and_required_suffix() {
        let declared = declared_secrets(&agent_with_layers());
        let mut values = BTreeMap::new();
        values.insert("TOKEN".to_string(), "abc".to_string());
        values.insert("EMPTY".to_string(), String::new());
        assert_eq!(
            render_check("demo", &declared, &values),
            "secrets demo\n  OPT\tmissing\n  TOKEN\tfound required\n  GITLAB_TOKEN\tmissing required"
        );
    }

    #[test]
    fn resolve_manifest_uses_dotenv_values() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/demo")).unwrap();
        std::fs::write(dir.join(".env"), "PRESENT=yes\n").unwrap();
        std::fs::write(
            dir.join("agents/demo/secretspec.toml"),
            r#"[project]
name = "agent-demo"
revision = "1.0"

[providers]
dotenv = "dotenv://.env"
env = "env://"

[defaults]
providers = ["dotenv", "env"]

[profiles.default]
PRESENT = { description = "present", required = true }
ABSENT = { description = "absent", required = true }

[profiles.development]
PRESENT = { description = "present", required = true }
ABSENT = { description = "absent", required = true }
"#,
        )
        .unwrap();

        let manifest = manifest_path(&dir, "demo");
        let names = vec!["PRESENT".to_string(), "ABSENT".to_string()];
        let values = resolve_manifest(&dir, &manifest, &names, "test").unwrap();
        assert_eq!(values.get("PRESENT").map(String::as_str), Some("yes"));
        assert!(!values.contains_key("ABSENT"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn declared_values_resolve_optional_and_skip_missing() {
        let dir = std::env::temp_dir().join(format!("rig-declared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("secretspec.toml"),
            r#"[project]
name = "agent-demo"
revision = "1.0"

[providers]
env = "env://"

[defaults]
providers = ["dotenv", "env"]

[profiles.default]
OPTIONAL = { description = "optional", required = false }
MISSING = { description = "missing", required = false }

[profiles.development]
OPTIONAL = { description = "optional", required = false }
MISSING = { description = "missing", required = false }
"#,
        )
        .unwrap();
        std::fs::write(dir.join(".env"), "OPTIONAL=present\n").unwrap();

        let values = load_declared_secret_values(&dir.join("secretspec.toml"), &dir).unwrap();
        assert_eq!(values.get("OPTIONAL").map(String::as_str), Some("present"));
        assert!(!values.contains_key("MISSING"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
