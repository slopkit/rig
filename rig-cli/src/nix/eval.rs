//! The single place that runs `nix eval` for module data.
//!
//! Catalog / layer / agent metadata come from the umbrella flake
//! (`.#rig.catalog`, `.#rig.catalog.layers.<name>`, `.#rig.catalog.agents.<name>`)
//! as JSON — never by parsing `default.nix`. This module only shells out.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::core::error::RigError;
use crate::core::image_ref::ImageKind;
use crate::nix::bin::resolve_nix;

/// A skill declaration collected onto a layer or agent.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Skill {
    pub name: String,
    pub path: Option<String>,
    pub repo: Option<String>,
    pub skill: Option<String>,
    pub rev: Option<String>,
    pub hash: Option<String>,
    pub layer: Option<String>,
}

/// An MCP server declaration from a layer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpServer {
    pub command: String,
    pub args: Vec<String>,
    pub description: String,
    pub secrets_scope: Option<String>,
    pub env: BTreeMap<String, String>,
}

/// A SecretSpec secret declaration from a layer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Secret {
    pub description: String,
    pub required: bool,
    pub default: Option<String>,
    pub secret: bool,
}

/// One network sandbox allow/deny selector.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SandboxRule {
    pub domain: Option<String>,
    pub ip: Option<String>,
    pub cidr: Option<String>,
}

/// Sandbox policy exported for a layer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sandbox {
    pub network_allow: Vec<SandboxRule>,
    pub network_deny: Vec<SandboxRule>,
    pub fs_write_allow: Vec<String>,
    pub fs_write_deny: Vec<String>,
}

/// A file a layer materializes.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FileSpec {
    pub path: String,
    pub source: String,
    pub mergeable: bool,
}

/// A portable hook declaration.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Hook {
    pub id: String,
    pub command: String,
}

/// A layer script (`agent.layers.<name>.scripts.<name>`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Script {
    pub exec: String,
}

/// A trigger declared by a layer (`agent.layers.<name>.triggers.<name>`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Trigger {
    pub name: String,
    pub provider: String,
    pub kind: String,
    pub prompt: Option<String>,
    pub handler: Option<String>,
    pub session: Option<String>,
}

/// A layer's trigger provider (`agent.layers.<name>.triggerProvider`). Only the
/// presence is needed here; the provider's auth/routes stay opaque.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TriggerProvider {
    pub id: String,
}

/// A model display name inside a provider's `models` map.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelName {
    pub name: String,
}

/// One portable model provider declared by a layer.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelProvider {
    pub name: String,
    pub kind: String,
    /// The engine emits `baseURL` (not `baseUrl`).
    #[serde(rename = "baseURL")]
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub models: BTreeMap<String, ModelName>,
}

/// Portable model configuration declared by a layer (`NixModels`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Models {
    pub default: Option<String>,
    pub providers: BTreeMap<String, ModelProvider>,
}

/// Catalog metadata for one layer (the `.#rig.catalog.layers.<name>` shape).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LayerMeta {
    pub name: String,
    pub description: String,
    pub image: Option<String>,
    pub dir: String,
    /// `depends ?? compose ?? []`, matching `evalCatalog`/`evalLayer`.
    pub depends: Vec<String>,
    /// The declared compose list, when the engine emits it.
    pub compose: Vec<String>,
    pub skills: Vec<Skill>,
    pub mcp: BTreeMap<String, McpServer>,
    pub secrets: BTreeMap<String, Secret>,
    pub sandbox: Sandbox,
    pub files: Vec<FileSpec>,
    pub hooks: Vec<Hook>,
    pub packages: Vec<String>,
    pub scripts: BTreeMap<String, Script>,
    pub models: Models,
    /// `agent.layers.<name>.triggers` — collected triggers keyed by name.
    pub triggers: BTreeMap<String, Trigger>,
    /// `agent.layers.<name>.triggerProvider`, when the layer declares one.
    pub trigger_provider: Option<TriggerProvider>,
}

impl LayerMeta {
    /// `depends ?? compose ?? []` with the same nullish fallback as TS: an
    /// absent `depends` borrows `compose`; an explicitly empty `depends` wins.
    fn normalize(&mut self) {
        if self.depends.is_empty() {
            self.depends = self.compose.clone();
        }
    }
}

/// Catalog metadata for one agent (the `.#rig.catalog.agents.<name>` shape).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentMeta {
    pub name: String,
    pub description: String,
    pub avatar: Option<String>,
    pub compose_declared: Vec<String>,
    pub compose: Vec<String>,
    pub skills: Vec<Skill>,
    pub harnesses: Vec<String>,
    pub layers: BTreeMap<String, LayerMeta>,
}

/// The workspace catalog: layers and agents by name.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Catalog {
    pub layers: BTreeMap<String, LayerMeta>,
    pub agents: BTreeMap<String, AgentMeta>,
}

/// Result of evaluating one local `default.nix` via `.#rig.inspect`, tagged by
/// the requested kind. Mirrors the TypeScript `evalLocalPath` overloads.
#[derive(Debug, Clone)]
pub enum LocalInspect {
    // Boxed: `LayerMeta` grew past clippy's large-enum-variant threshold once
    // card build started reading packages/scripts/models.
    Layer(Box<LayerMeta>),
    Agent(Box<AgentMeta>),
}

/// Context used to render a `nix eval` failure. `command`/`target` mirror the
/// TypeScript `ErrorContext` fields.
#[derive(Debug, Clone, Default)]
pub struct EvalContext {
    pub command: String,
    pub target: String,
    pub apply: Option<String>,
    pub impure: bool,
}

/// Build the exact `nix eval` argv. Pure so tests never spawn a process.
pub fn eval_argv(nix: &Path, installable: &str, ctx: &EvalContext) -> Vec<String> {
    let mut argv = vec![
        nix.to_string_lossy().into_owned(),
        "--extra-experimental-features".to_string(),
        "nix-command".to_string(),
        "--extra-experimental-features".to_string(),
        "flakes".to_string(),
        "eval".to_string(),
        "--json".to_string(),
        "--no-update-lock-file".to_string(),
        "--no-write-lock-file".to_string(),
    ];
    if ctx.impure {
        argv.push("--impure".to_string());
    }
    if let Some(apply) = &ctx.apply {
        argv.push("--apply".to_string());
        argv.push(apply.clone());
    }
    argv.push(installable.to_string());
    argv
}

/// Run `nix eval --json <installable>` in `root` and return the parsed JSON.
pub fn nix_eval_json(
    root: &Path,
    installable: &str,
    ctx: EvalContext,
) -> Result<serde_json::Value, RigError> {
    let nix = resolve_nix()?;
    let argv = eval_argv(&nix, installable, &ctx);
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .output()
        .map_err(|e| RigError::new(format!("failed to run nix: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let joined = [stderr.trim(), stdout.trim()]
            .iter()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let detail = if joined.is_empty() {
            format!("exit {}", output.status.code().unwrap_or(-1))
        } else {
            joined
        };
        return Err(RigError::new(map_nix_failure(&detail, &ctx)));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_eval_stdout(&stdout)
}

/// Parse `nix eval --json` stdout, matching the TS invalid-JSON message.
fn parse_eval_stdout(stdout: &str) -> Result<serde_json::Value, RigError> {
    serde_json::from_str(stdout).map_err(|e| {
        let snippet: String = stdout.chars().take(500).collect();
        RigError::new(format!("nix eval returned invalid JSON: {e}\n{snippet}"))
    })
}

/// Evaluate and deserialize one installable into typed catalog data.
fn eval_typed<T: DeserializeOwned>(
    root: &Path,
    installable: &str,
    ctx: EvalContext,
) -> Result<T, RigError> {
    let value = nix_eval_json(root, installable, ctx)?;
    serde_json::from_value(value)
        .map_err(|e| RigError::new(format!("nix eval returned unexpected JSON: {e}")))
}

/// `.#rig.catalog` as a typed [`Catalog`].
pub fn eval_catalog(root: &Path) -> Result<Catalog, RigError> {
    let mut catalog: Catalog = eval_typed(
        root,
        ".#rig.catalog",
        EvalContext {
            command: "rig inspect".to_string(),
            target: "workspace catalog".to_string(),
            ..Default::default()
        },
    )?;
    for layer in catalog.layers.values_mut() {
        layer.normalize();
    }
    Ok(catalog)
}

/// `.#rig.catalog.layers.<name>` as a typed [`LayerMeta`].
pub fn eval_layer(root: &Path, name: &str) -> Result<LayerMeta, RigError> {
    let installable = format!(".#rig.catalog.layers.{}", nix_string(name));
    let ctx = EvalContext {
        command: "rig inspect".to_string(),
        target: format!("layer '{name}'"),
        ..Default::default()
    };
    match eval_typed::<LayerMeta>(root, &installable, ctx) {
        Ok(mut layer) => {
            layer.normalize();
            Ok(layer)
        }
        Err(_) => Err(layer_missing(name)),
    }
}

/// `.#rig.catalog.agents.<name>` as a typed [`AgentMeta`].
pub fn eval_agent(root: &Path, name: &str) -> Result<AgentMeta, RigError> {
    let installable = format!(".#rig.catalog.agents.{}", nix_string(name));
    let ctx = EvalContext {
        command: "rig inspect".to_string(),
        target: format!("agent '{name}'"),
        ..Default::default()
    };
    match eval_typed::<AgentMeta>(root, &installable, ctx) {
        Ok(agent) => Ok(agent),
        Err(_) => Err(agent_missing(name)),
    }
}

/// Evaluate one local `default.nix` (layer or agent) via the impure
/// `.#rig.inspect` output. Port of `evalLocalPath` in `rig/src/lib/nix-eval.ts`.
///
/// The `--apply` string is byte-for-byte the TypeScript template: the module
/// path goes through `builtins.toPath`, and `kind`/`name` are JSON-quoted.
pub fn eval_local_path(
    root: &Path,
    module_path: &str,
    kind: ImageKind,
    name: &str,
) -> Result<LocalInspect, RigError> {
    let apply = local_inspect_apply(module_path, kind, name);
    let ctx = || EvalContext {
        command: "rig inspect".to_string(),
        target: module_path.to_string(),
        apply: Some(apply.clone()),
        impure: true,
    };
    match kind {
        ImageKind::Layer => {
            let mut layer: LayerMeta = eval_typed(root, ".#rig.inspect", ctx())?;
            layer.normalize();
            Ok(LocalInspect::Layer(Box::new(layer)))
        }
        ImageKind::Agent => {
            let agent: AgentMeta = eval_typed(root, ".#rig.inspect", ctx())?;
            Ok(LocalInspect::Agent(Box::new(agent)))
        }
    }
}

/// The `--apply` template for `.#rig.inspect`, matching `evalLocalPath`.
pub fn local_inspect_apply(module_path: &str, kind: ImageKind, name: &str) -> String {
    format!(
        "inspect: inspect {{ path = builtins.toPath {}; kind = {}; name = {}; }}",
        nix_string(module_path),
        nix_string(kind.as_str()),
        nix_string(name)
    )
}

fn layer_missing(name: &str) -> RigError {
    RigError::new(format!(
        "layer '{name}' is not in this workspace\nor create it locally: rig new layer {name}"
    ))
}

fn agent_missing(name: &str) -> RigError {
    RigError::new(format!(
        "agent '{name}' not found (agents/{name}). Create it: rig new agent {name}"
    ))
}

/// Quote a name as a Nix attribute selector, matching `JSON.stringify(name)`.
fn nix_string(name: &str) -> String {
    serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
}

/// Wrap a `nix eval` failure with the command/target context.
fn map_nix_failure(detail: &str, ctx: &EvalContext) -> String {
    let prefix = [ctx.command.as_str(), ctx.target.as_str()]
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if prefix.is_empty() {
        detail.trim().to_string()
    } else {
        format!("while {prefix}:\n{}", detail.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> EvalContext {
        EvalContext {
            command: "rig inspect".into(),
            target: "workspace catalog".into(),
            apply: None,
            impure: false,
        }
    }

    #[test]
    fn builds_ts_equivalent_argv() {
        let argv = eval_argv(Path::new("/nix/bin/nix"), ".#rig.catalog", &ctx());
        assert_eq!(argv[0], "/nix/bin/nix");
        assert!(argv
            .windows(2)
            .any(|w| w == ["--extra-experimental-features", "nix-command"]));
        assert!(argv
            .windows(2)
            .any(|w| w == ["--extra-experimental-features", "flakes"]));
        assert!(argv.contains(&"eval".to_string()));
        assert!(argv.contains(&"--json".to_string()));
        assert!(argv.last().unwrap() == ".#rig.catalog");
    }

    #[test]
    fn argv_puts_impure_and_apply_before_installable() {
        let argv = eval_argv(
            Path::new("/nix/bin/nix"),
            ".#rig.inspect",
            &EvalContext {
                command: "rig inspect".into(),
                target: "path".into(),
                apply: Some("inspect: x".into()),
                impure: true,
            },
        );
        assert_eq!(
            &argv[argv.len() - 3..],
            &[
                "--apply".to_string(),
                "inspect: x".to_string(),
                ".#rig.inspect".to_string()
            ]
        );
        assert!(argv
            .windows(2)
            .any(|w| w == ["--no-write-lock-file", "--impure"]));
    }

    #[test]
    fn argv_omits_impure_and_apply_by_default() {
        let argv = eval_argv(Path::new("/nix/bin/nix"), ".#rig.catalog", &ctx());
        assert!(!argv.contains(&"--impure".to_string()));
        assert!(!argv.contains(&"--apply".to_string()));
    }

    #[test]
    fn layer_normalizes_depends_from_compose() {
        let mut layer = LayerMeta {
            compose: vec!["base".into(), "git".into()],
            ..LayerMeta::default()
        };
        layer.normalize();
        assert_eq!(layer.depends, vec!["base".to_string(), "git".to_string()]);
    }

    #[test]
    fn layer_keeps_explicit_depends() {
        let mut layer = LayerMeta {
            depends: vec!["explicit".into()],
            compose: vec!["base".into()],
            ..LayerMeta::default()
        };
        layer.normalize();
        assert_eq!(layer.depends, vec!["explicit".to_string()]);
    }

    #[test]
    fn deserializes_catalog_with_camel_case_and_aliases() {
        let json = serde_json::json!({
            "layers": {
                "git": {
                    "name": "git",
                    "description": "git layer",
                    "compose": ["base"],
                    "dir": "/ws/layers/git",
                    "skills": [{ "name": "s", "repo": "o/r", "rev": "abc", "hash": "sha256-x", "skill": null, "path": null }],
                    "mcp": { "srv": { "command": "srv", "args": ["a"], "description": "d", "secretsScope": "s", "env": { "K": "V" } } },
                    "secrets": { "TOKEN": { "description": "tok", "required": true, "default": null, "secret": true } },
                    "sandbox": { "networkAllow": [{ "domain": "example.com" }], "networkDeny": [], "fsWriteAllow": ["/tmp"], "fsWriteDeny": [] },
                    "files": [{ "path": "AGENTS.md", "source": "/nix/store/x", "mergeable": true }],
                    "hooks": [{ "id": "session.start", "command": "echo" }]
                }
            },
            "agents": {
                "a": { "name": "a", "description": "agent", "avatar": null, "composeDeclared": ["git"], "compose": ["base", "git"], "harnesses": ["claude"], "layers": {} }
            }
        });
        let mut catalog: Catalog = serde_json::from_value(json).unwrap();
        let layer = catalog.layers.get_mut("git").unwrap();
        layer.normalize();
        assert_eq!(layer.depends, vec!["base".to_string()]);
        assert_eq!(layer.mcp["srv"].args, vec!["a".to_string()]);
        assert_eq!(
            layer.sandbox.network_allow[0].domain.as_deref(),
            Some("example.com")
        );
        assert_eq!(layer.files[0].path, "AGENTS.md");
        assert!(layer.files[0].mergeable);
        assert!(layer.secrets["TOKEN"].required);
        let agent = catalog.agents.get("a").unwrap();
        assert_eq!(agent.compose, vec!["base".to_string(), "git".to_string()]);
        assert_eq!(agent.harnesses, vec!["claude".to_string()]);
        assert!(agent.avatar.is_none());
    }

    #[test]
    fn missing_layer_message_matches_ts() {
        assert_eq!(
            layer_missing("nope").message,
            "layer 'nope' is not in this workspace\nor create it locally: rig new layer nope"
        );
    }

    #[test]
    fn missing_agent_message_matches_ts() {
        assert_eq!(
            agent_missing("nope").message,
            "agent 'nope' not found (agents/nope). Create it: rig new agent nope"
        );
    }

    #[test]
    fn nix_string_quotes_like_json_stringify() {
        assert_eq!(nix_string("git"), "\"git\"");
        assert_eq!(nix_string("weird.name"), "\"weird.name\"");
    }

    #[test]
    fn maps_failure_with_command_and_target() {
        let message = map_nix_failure("boom", &ctx());
        assert_eq!(message, "while rig inspect workspace catalog:\nboom");
    }

    #[test]
    fn local_inspect_apply_matches_ts_template() {
        assert_eq!(
            local_inspect_apply("/ws/layers/git/default.nix", ImageKind::Layer, "git"),
            "inspect: inspect { path = builtins.toPath \"/ws/layers/git/default.nix\"; kind = \"layer\"; name = \"git\"; }"
        );
        assert_eq!(
            local_inspect_apply("/ws/agents/a/default.nix", ImageKind::Agent, "a"),
            "inspect: inspect { path = builtins.toPath \"/ws/agents/a/default.nix\"; kind = \"agent\"; name = \"a\"; }"
        );
    }

    #[test]
    fn invalid_json_message_prefix() {
        let err = parse_eval_stdout("not json").unwrap_err();
        assert!(err.message.starts_with("nix eval returned invalid JSON: "));
        assert!(err.message.contains("not json"));
    }

    #[test]
    fn model_provider_reads_engine_base_url_key() {
        let json = serde_json::json!({
            "default": "deepseek/deepseek-chat",
            "providers": {
                "deepseek": {
                    "name": "DeepSeek",
                    "kind": "openai-compatible",
                    "baseURL": "https://api.deepseek.com/v1",
                    "apiKeyEnv": "DEEPSEEK_API_KEY",
                    "models": { "deepseek-chat": { "name": "DeepSeek Chat" } }
                }
            }
        });
        let models: Models = serde_json::from_value(json).unwrap();
        assert_eq!(
            models.providers["deepseek"].base_url.as_deref(),
            Some("https://api.deepseek.com/v1")
        );
        assert_eq!(
            models.providers["deepseek"].api_key_env.as_deref(),
            Some("DEEPSEEK_API_KEY")
        );
    }
}
