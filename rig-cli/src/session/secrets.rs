//! Secretspec-backed secret checks.
//!
//! [`check`] backs `rig secrets check`: it enumerates the secrets declared by
//! an agent's composed layers via `nix eval` (`agent.compose` order, first
//! occurrence wins) and resolves each value with the `secretspec` crate against
//! the agent's manifest chain — the workspace manifest
//! (`agents/<agent>/secretspec.toml`) then the materialized home manifest
//! (`<root>/.agent/secretspec.toml`), the home one winning per name.
//!
//! [`load_agent_secrets_sync`] still backs the `session create` fail-fast check:
//! it reads the agent's own `[profiles.default]` required names, but values now
//! come from the `secretspec` crate (`env` + workspace `.env`) instead of a
//! bespoke TOML+dotenv reader.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use secretspec::{NamedResolution, ResolvedSecret, SecretSpecError, Secrets};

use crate::core::error::RigError;
use crate::nix::eval::{eval_agent, AgentMeta};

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
    let mut values = BTreeMap::new();
    if !manifest.exists() {
        return Ok(values);
    }
    let env_spec = load_spec(manifest, "env", reason)?;
    let dotenv_spec = load_spec(manifest, &dotenv_provider(root), reason)?;

    for name in names {
        let value = match resolve_found(&dotenv_spec, name)? {
            Some(value) => Some(value),
            None => resolve_found(&env_spec, name)?,
        };
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            values.insert(name.clone(), value);
        }
    }
    Ok(values)
}

/// Load a manifest, select the `development` profile, and pin one provider.
fn load_spec(manifest: &Path, provider: &str, reason: &str) -> Result<Secrets, RigError> {
    let mut spec = Secrets::load_from(manifest).map_err(map_load_error)?;
    spec.set_profile("development");
    spec.set_provider(provider.to_string());
    Ok(spec.with_reason(reason))
}

/// The dotenv provider URI: `<root>/.env` then the process cwd's `.env`, else a
/// bare `dotenv` (mirrors `dotenvProvider` in the TypeScript).
fn dotenv_provider(root: &Path) -> String {
    let cwd = std::env::current_dir().ok().map(|dir| dir.join(".env"));
    let found = [Some(root.join(".env")), cwd]
        .into_iter()
        .flatten()
        .find(|path| path.exists());
    match found {
        Some(path) => format!("dotenv://{}", path.display()),
        None => "dotenv".to_string(),
    }
}

/// Resolve one name on the active surface. Undeclared and missing names are
/// `None`; a genuine provider/configuration failure becomes a `RigError`.
fn resolve_found(spec: &Secrets, name: &str) -> Result<Option<String>, RigError> {
    match spec.resolve_named(name).map_err(format_secretspec_error)? {
        NamedResolution::Resolved(secret) => resolved_text(secret),
        NamedResolution::Missing { .. } | NamedResolution::Undeclared => Ok(None),
    }
}

/// A resolved secret is either an inline value or, for `as_path`, a file whose
/// contents hold the value. Empty values count as absent.
fn resolved_text(secret: ResolvedSecret) -> Result<Option<String>, RigError> {
    if secret.as_path {
        match secret.path {
            Some(path) => {
                let contents = std::fs::read_to_string(&path).map_err(|e| {
                    RigError::new(format!("cannot read secretspec value file '{path}': {e}"))
                })?;
                Ok((!contents.is_empty()).then_some(contents))
            }
            None => Ok(None),
        }
    } else {
        Ok(secret.value.filter(|value| !value.is_empty()))
    }
}

/// Map a `Secrets::load_from` failure to the first line of its message.
fn map_load_error(error: SecretSpecError) -> RigError {
    format_secretspec_error(error)
}

/// First line of a secretspec error (matches `formatSecretSpecError`).
fn format_secretspec_error(error: SecretSpecError) -> RigError {
    let first = error
        .to_string()
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    RigError::new(first)
}

/// Required secrets declared by the agent's own `[profiles.default]` profile.
///
/// This backs the `session create` pre-check. Values are resolved with the
/// secretspec crate; a resolution failure leaves the name missing rather than
/// failing the function, since the caller only needs a fail-fast hint.
pub fn load_agent_secrets_sync(root: &Path, agent: &str) -> AgentSecrets {
    let mut secrets = AgentSecrets::default();
    let manifest = manifest_path(root, agent);
    let text = match std::fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(_) => return secrets,
    };
    let doc: toml::Value = match text.parse() {
        Ok(doc) => doc,
        Err(_) => return secrets,
    };

    let names = required_names(&doc);
    let values =
        resolve_manifest(root, &manifest, &names, "rig session secrets").unwrap_or_default();
    for name in names {
        match values.get(&name) {
            Some(value) => {
                secrets.values.insert(name.clone(), value.clone());
            }
            None => secrets.missing_required.push(name.clone()),
        }
        if let Some(description) = description(&doc, &name) {
            secrets.hints.insert(name, description);
        }
    }
    secrets.missing = secrets.missing_required.clone();
    secrets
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

fn required_names(doc: &toml::Value) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(profile) = doc
        .get("profiles")
        .and_then(|p| p.get("default"))
        .and_then(|d| d.as_table())
    {
        for (name, spec) in profile {
            if spec
                .get("required")
                .and_then(|r| r.as_bool())
                .unwrap_or(false)
            {
                names.push(name.clone());
            }
        }
    }
    names.sort();
    names
}

fn description(doc: &toml::Value, name: &str) -> Option<String> {
    doc.get("profiles")
        .and_then(|p| p.get("default"))
        .and_then(|d| d.get(name))
        .and_then(|spec| spec.get("description"))
        .and_then(|d| d.as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nix::eval::LayerMeta;

    fn agent_with_layers() -> AgentMeta {
        let mut base = LayerMeta {
            name: "base".to_string(),
            ..LayerMeta::default()
        };
        base.secrets.insert(
            "TOKEN".to_string(),
            crate::nix::eval::Secret {
                description: "tok".to_string(),
                required: true,
                ..Default::default()
            },
        );
        base.secrets.insert(
            "OPT".to_string(),
            crate::nix::eval::Secret {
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
            crate::nix::eval::Secret {
                description: "override".to_string(),
                required: false,
                ..Default::default()
            },
        );
        git.secrets.insert(
            "GITLAB_TOKEN".to_string(),
            crate::nix::eval::Secret {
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
        let secrets = load_agent_secrets_sync(&dir, "nope");
        assert!(assert_required_secrets(&secrets).is_ok());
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
}
