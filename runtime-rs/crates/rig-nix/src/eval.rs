//! The single place that runs `nix eval` for module data.
//!
//! Catalog / layer / agent metadata come from the umbrella flake
//! (`.#rig.catalog`, `.#rig.catalog.layers.<name>`, `.#rig.catalog.agents.<name>`)
//! as JSON — never by parsing `default.nix`. This module only shells out.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::bin::resolve_nix;
use crate::command;
use crate::process::failure_detail;
use crate::Error;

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
#[derive(Debug, Clone, Deserialize)]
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
    /// `agent.layers.<name>.publish`: false keeps the layer out of
    /// `rig publish --all`, and takes every agent that composes it with it.
    #[serde(default = "default_true")]
    pub publish: bool,
}

fn default_true() -> bool {
    true
}

// Not derived: `publish` defaults to true, so a catalog written before the
// field existed still publishes.
impl Default for LayerMeta {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            image: None,
            dir: String::new(),
            depends: Vec::new(),
            compose: Vec::new(),
            skills: Vec::new(),
            mcp: BTreeMap::new(),
            secrets: BTreeMap::new(),
            sandbox: Sandbox::default(),
            files: Vec::new(),
            hooks: Vec::new(),
            packages: Vec::new(),
            scripts: BTreeMap::new(),
            models: Models::default(),
            triggers: BTreeMap::new(),
            trigger_provider: None,
            publish: true,
        }
    }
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
#[derive(Debug, Clone, Deserialize)]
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
    /// `agent.publish`: false keeps the agent out of `rig publish --all`.
    #[serde(default = "default_true")]
    pub publish: bool,
}

// Not derived: `publish` defaults to true, so a catalog written before the
// field existed still publishes.
impl Default for AgentMeta {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            avatar: None,
            compose_declared: Vec::new(),
            compose: Vec::new(),
            skills: Vec::new(),
            harnesses: Vec::new(),
            layers: BTreeMap::new(),
            publish: true,
        }
    }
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
/// TypeScript `ErrorContext` fields; `layer`/`available_layers` back the
/// missing-layer hint.
#[derive(Debug, Clone, Default)]
pub struct EvalContext {
    pub command: String,
    pub target: String,
    pub apply: Option<String>,
    pub impure: bool,
    pub layer: Option<String>,
    pub available_layers: Vec<String>,
}

/// Build the exact `nix eval` argv. Pure so tests never spawn a process.
pub fn eval_argv(nix: &Path, installable: &str, ctx: &EvalContext) -> Vec<String> {
    let mut argv = command::prefix(nix);
    argv.push("eval".to_string());
    argv.push("--json".to_string());
    argv.push("--no-update-lock-file".to_string());
    argv.push("--no-write-lock-file".to_string());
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

/// Process-global `nix eval` memo, mirroring the TS module-level `cache` in
/// `nix-eval.ts`. Keyed by root path, installable, apply, and impurity.
static NIX_EVAL_CACHE: OnceLock<Mutex<HashMap<String, serde_json::Value>>> = OnceLock::new();

fn nix_eval_cache() -> &'static Mutex<HashMap<String, serde_json::Value>> {
    NIX_EVAL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn nix_eval_key(root: &Path, installable: &str, ctx: &EvalContext) -> String {
    format!(
        "{}::{}::{}::{}",
        root.display(),
        installable,
        ctx.apply.as_deref().unwrap_or(""),
        ctx.impure
    )
}

/// Drop every memoized `nix eval` result. Exposed for tests and long-lived
/// callers that know the workspace changed.
pub fn clear_nix_eval_cache() {
    if let Ok(mut cache) = nix_eval_cache().lock() {
        cache.clear();
    }
}

/// Run `nix eval --json <installable>` in `root` and return the parsed JSON.
///
/// A hit on the process-global cache returns without spawning `nix`.
/// Why `nix eval` produced no usable JSON.
enum EvalFailure {
    /// `nix` itself failed (spawn error or non-zero exit). The attribute may be
    /// absent, so callers may map this to a "missing layer/agent" message.
    Nix(Error),
    /// `nix` exited 0 but its stdout was not a JSON value. Never a "missing"
    /// case: surfacing it avoids hiding a corrupt evaluator output.
    InvalidJson(Error),
}

impl From<EvalFailure> for Error {
    fn from(failure: EvalFailure) -> Self {
        match failure {
            EvalFailure::Nix(err) | EvalFailure::InvalidJson(err) => err,
        }
    }
}

fn nix_eval_json_classified(
    root: &Path,
    installable: &str,
    ctx: EvalContext,
) -> Result<serde_json::Value, EvalFailure> {
    let key = nix_eval_key(root, installable, &ctx);
    if let Ok(cache) = nix_eval_cache().lock() {
        if let Some(cached) = cache.get(&key) {
            return Ok(cached.clone());
        }
    }
    let nix = resolve_nix().map_err(EvalFailure::Nix)?;
    let argv = eval_argv(&nix, installable, &ctx);
    let output =
        command::run(&argv, &command::cache_dir(), Some(root)).map_err(EvalFailure::Nix)?;
    if !output.status.success() {
        let detail = failure_detail(&output);
        return Err(EvalFailure::Nix(Error::new(map_nix_failure(&detail, &ctx))));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value = parse_eval_stdout(&stdout).map_err(EvalFailure::InvalidJson)?;
    if let Ok(mut cache) = nix_eval_cache().lock() {
        cache.insert(key, value.clone());
    }
    Ok(value)
}

pub fn nix_eval_json(
    root: &Path,
    installable: &str,
    ctx: EvalContext,
) -> Result<serde_json::Value, Error> {
    nix_eval_json_classified(root, installable, ctx).map_err(Error::from)
}

/// Parse `nix eval --json` stdout, matching the TS invalid-JSON message.
fn parse_eval_stdout(stdout: &str) -> Result<serde_json::Value, Error> {
    serde_json::from_str(stdout).map_err(|e| {
        let snippet: String = stdout.chars().take(500).collect();
        Error::new(format!("nix eval returned invalid JSON: {e}\n{snippet}"))
    })
}

/// Evaluate and deserialize one installable into typed catalog data.
fn eval_typed<T: DeserializeOwned>(
    root: &Path,
    installable: &str,
    ctx: EvalContext,
) -> Result<T, Error> {
    let value = nix_eval_json(root, installable, ctx)?;
    serde_json::from_value(value)
        .map_err(|e| Error::new(format!("nix eval returned unexpected JSON: {e}")))
}

/// What a listing prints of each layer. The rest of a layer (skills, services,
/// files) is most of the work of evaluating it, and Nix does only what is asked.
/// `or`: the workspace may lock an engine older than the field.
const LAYER_SUMMARY: &str = "builtins.mapAttrs (_: l: { description = l.description or \"\"; \
    compose = l.compose or [ ]; publish = l.publish or true; })";
const AGENT_SUMMARY: &str = "builtins.mapAttrs (_: a: { compose = a.compose or [ ]; \
    publish = a.publish or true; })";
const AGENT_NAMES: &str = "builtins.mapAttrs (_: a: a.name or \"\")";

/// `.#rig.catalog.<kind>` through `apply`.
fn eval_catalog_part<T: DeserializeOwned>(
    root: &Path,
    kind: &str,
    apply: &str,
) -> Result<BTreeMap<String, T>, Error> {
    eval_typed(
        root,
        &format!(".#rig.catalog.{kind}"),
        EvalContext {
            command: "rig inspect".to_string(),
            target: "workspace catalog".to_string(),
            apply: Some(apply.to_string()),
            ..Default::default()
        },
    )
}

/// Every layer by name, with only its description, compose and publish read.
pub fn eval_layer_summaries(root: &Path) -> Result<BTreeMap<String, LayerMeta>, Error> {
    eval_catalog_part(root, "layers", LAYER_SUMMARY)
}

/// Every agent by its directory name, with only its compose and publish read.
pub fn eval_agent_summaries(root: &Path) -> Result<BTreeMap<String, AgentMeta>, Error> {
    eval_catalog_part(root, "agents", AGENT_SUMMARY)
}

/// The name each agent exports, by its directory name.
pub fn eval_agent_names(root: &Path) -> Result<BTreeMap<String, String>, Error> {
    eval_catalog_part(root, "agents", AGENT_NAMES)
}

/// The agent in directory `name`, whole, so a broken one fails here, and
/// without evaluating any other. Only for a plain name: in the attribute path
/// Nix gives quotes, `%` and `^` a meaning, and would answer with something
/// else.
pub fn eval_one_agent(root: &Path, name: &str) -> Result<AgentMeta, Error> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    if name.is_empty() || !name.bytes().all(plain) {
        return Err(Error::new(format!("'{name}' is not a plain agent name")));
    }
    eval_typed(
        root,
        &format!(".#rig.catalog.agents.{}", nix_string(name)),
        EvalContext {
            command: "rig inspect".to_string(),
            target: format!("agent '{name}'"),
            ..Default::default()
        },
    )
}

/// `.#rig.catalog` as a typed [`Catalog`].
pub fn eval_catalog(root: &Path) -> Result<Catalog, Error> {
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
///
/// A failed eval maps to the missing-layer message; a successful eval whose
/// JSON does not match [`LayerMeta`] is a distinct error naming the attribute.
pub fn eval_layer(root: &Path, name: &str) -> Result<LayerMeta, Error> {
    let installable = format!(".#rig.catalog.layers.{}", nix_string(name));
    let ctx = EvalContext {
        command: "rig inspect".to_string(),
        target: format!("layer '{name}'"),
        layer: Some(name.to_string()),
        ..Default::default()
    };
    layer_from_eval(
        name,
        &installable,
        nix_eval_json_classified(root, &installable, ctx),
    )
}

/// Map an eval outcome to a [`LayerMeta`]. A `nix` failure means the layer is
/// absent; invalid JSON is surfaced (never hidden as "missing"); a JSON shape
/// mismatch names the attribute.
fn layer_from_eval(
    name: &str,
    installable: &str,
    result: Result<serde_json::Value, EvalFailure>,
) -> Result<LayerMeta, Error> {
    let value = match result {
        Ok(value) => value,
        Err(EvalFailure::Nix(_)) => return Err(layer_missing(name)),
        Err(EvalFailure::InvalidJson(err)) => return Err(err),
    };
    let mut layer: LayerMeta = serde_json::from_value(value).map_err(|e| {
        Error::new(format!(
            "nix eval of {installable} returned unexpected JSON: {e}"
        ))
    })?;
    layer.normalize();
    Ok(layer)
}

/// `.#rig.catalog.agents.<name>` as a typed [`AgentMeta`].
///
/// A failed eval maps to the missing-agent message; a successful eval whose
/// JSON does not match [`AgentMeta`] is a distinct error naming the attribute.
pub fn eval_agent(root: &Path, name: &str) -> Result<AgentMeta, Error> {
    let installable = format!(".#rig.catalog.agents.{}", nix_string(name));
    let ctx = EvalContext {
        command: "rig inspect".to_string(),
        target: format!("agent '{name}'"),
        ..Default::default()
    };
    agent_from_eval(
        name,
        &installable,
        nix_eval_json_classified(root, &installable, ctx),
    )
}

/// Map an eval outcome to an [`AgentMeta`]. Same rules as [`layer_from_eval`].
fn agent_from_eval(
    name: &str,
    installable: &str,
    result: Result<serde_json::Value, EvalFailure>,
) -> Result<AgentMeta, Error> {
    let value = match result {
        Ok(value) => value,
        Err(EvalFailure::Nix(_)) => return Err(agent_missing(name)),
        Err(EvalFailure::InvalidJson(err)) => return Err(err),
    };
    serde_json::from_value(value).map_err(|e| {
        Error::new(format!(
            "nix eval of {installable} returned unexpected JSON: {e}"
        ))
    })
}

/// Evaluate one local `default.nix` (layer or agent) via the impure
/// `.#rig.inspect` output. Port of `evalLocalPath` in `rig/src/lib/nix-eval.ts`.
///
/// The `--apply` string is byte-for-byte the TypeScript template: the module
/// path goes through `builtins.toPath`, and `kind`/`name` are JSON-quoted.
pub fn eval_local_path(
    root: &Path,
    module_path: &str,
    kind: &str,
    name: &str,
) -> Result<LocalInspect, Error> {
    let apply = local_inspect_apply(module_path, kind, name);
    let ctx = || EvalContext {
        command: "rig inspect".to_string(),
        target: module_path.to_string(),
        apply: Some(apply.clone()),
        impure: true,
        ..Default::default()
    };
    match kind {
        "layer" => {
            let mut layer: LayerMeta = eval_typed(root, ".#rig.inspect", ctx())?;
            layer.normalize();
            Ok(LocalInspect::Layer(Box::new(layer)))
        }
        "agent" => {
            let agent: AgentMeta = eval_typed(root, ".#rig.inspect", ctx())?;
            Ok(LocalInspect::Agent(Box::new(agent)))
        }
        other => Err(unknown_kind(other)),
    }
}

/// The `--apply` template for `.#rig.inspect`, matching `evalLocalPath`.
///
/// `kind` arrives as the name the caller already holds (`"layer"`, `"agent"`)
/// rather than as a rig type: this crate knows what a flake declares, not what
/// rig does with it. An unrecognised name is refused by the caller that has to
/// branch on it, not silently quoted into a nix expression.
pub fn local_inspect_apply(module_path: &str, kind: &str, name: &str) -> String {
    format!(
        "inspect: inspect {{ path = builtins.toPath {}; kind = {}; name = {}; }}",
        nix_string(module_path),
        nix_string(kind),
        nix_string(name)
    )
}

/// A kind no `.#rig.inspect` call can answer. Worded here so the value the caller
/// passed is in the message instead of a silently defaulted one.
fn unknown_kind(kind: &str) -> Error {
    Error::new(format!(
        "unknown flake output kind '{kind}' (expected agent or layer)"
    ))
}

pub fn layer_missing(name: &str) -> Error {
    Error::new(format!(
        "layer '{name}' is not in this workspace\nor create it locally: rig layer new {name}"
    ))
}

pub fn agent_missing(name: &str) -> Error {
    Error::new(format!(
        "agent '{name}' not found (agents/{name}). Create it: rig agent new {name}"
    ))
}

/// Quote a name as a Nix attribute selector, matching `JSON.stringify(name)`.
pub(crate) fn nix_string(name: &str) -> String {
    serde_json::to_string(name).unwrap_or_else(|_| format!("\"{name}\""))
}

macro_rules! static_re {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| Regex::new($pat).expect("static nix-failure regex"))
        }
    };
}

static_re!(
    re_undefined_variable,
    r#"(?i)undefined variable ['"]([^'"]+)['"]"#
);
static_re!(
    re_missing_attribute,
    r#"(?i)attribute ['"]([^'"]+)['"] (?:missing|不存在)|attribute ['"]([^'"]+)['"] not found"#
);
static_re!(
    re_unsupported_system,
    r#"(?i)attribute ['"]?(?:x86_64|aarch64|arm|i686)[^'"]*['"]? missing|system.*(?:unsupported|not found)"#
);
static_re!(re_cycle, r"(?i)cycle detected|cycle in layer|layer cycle");
static_re!(
    re_cycle_capture,
    r"(?i)(?:layer )?cycle(?: detected)?[: ]+(.+)"
);
static_re!(
    re_defined_twice,
    r"(?i)defined twice|duplicate.*(?:layer|name)|already declared"
);
static_re!(
    re_no_layer_output,
    r#"(?i)has no ['"]layer['"] output|does not provide.*['"]layer['"]"#
);
static_re!(
    re_no_layer_input,
    r#"(?i)(?:input|flake input) ['"]([^'"]+)['"]"#
);
static_re!(
    re_narhash,
    r"(?i)narhash|nar hash|hash mismatch|does not match.*lock"
);
static_re!(
    re_no_flake,
    r"(?i)no flake\.nix|flake\.nix.*not found|not a flake"
);
static_re!(
    re_input_missing,
    r#"(?i)input ['"]?([^'"\s]+)['"]?.*(?:does not exist|not found|missing)"#
);
static_re!(re_input_capture, r#"(?i)input ['"]?([^'"\s]+)['"]?"#);
static_re!(re_unfree, r"(?i)is unfree|unfree package|allowUnfree");
static_re!(
    re_unfree_pkg,
    r#"(?i)(?:package|derivation)\s+[‘'"]?([^’'"\s]+)[’'"]?"#
);

/// `missingLayer` in `errors.ts`: the same lines and `available:` suffix.
fn missing_layer_message(name: &str, ctx: &EvalContext) -> String {
    let mut lines = vec![
        format!("layer '{name}' is not in this workspace"),
        format!("add it from a registry: rig layer add {name}:latest"),
        format!("or create it locally: rig layer new {name}"),
    ];
    if !ctx.available_layers.is_empty() {
        lines.push(format!("available: {}", ctx.available_layers.join(", ")));
    }
    lines.join("\n")
}

fn names_layer_re(name: &str) -> Option<Regex> {
    Regex::new(&format!(
        r#"(?i)(?:layers?|layer)\s*[.:'"]\s*{}\b"#,
        regex::escape(name)
    ))
    .ok()
}

/// `knownNixMessage` in `errors.ts`: classify raw `nix` stderr into a friendly
/// message, or `None` to fall back to the generic wrapper.
fn known_nix_message(stderr: &str, ctx: &EvalContext) -> Option<String> {
    let variable = re_undefined_variable()
        .captures(stderr)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string());
    let missing_attribute = re_missing_attribute().captures(stderr);
    let attribute = missing_attribute
        .as_ref()
        .and_then(|caps| caps.get(1).or_else(|| caps.get(2)))
        .map(|m| m.as_str().to_string());
    let name = variable.or(attribute);

    if re_unsupported_system().is_match(stderr) {
        let target = if ctx.target.is_empty() {
            "this build"
        } else {
            ctx.target.as_str()
        };
        return Some(format!(
            "unsupported system for {target}; use the host system or build with an explicit supported `--system`"
        ));
    }

    if let Some(name) = name {
        let names_layer = ctx.layer.as_deref() == Some(name.as_str())
            || names_layer_re(&name).is_some_and(|re| re.is_match(stderr));
        if names_layer {
            let label = ctx.layer.as_deref().unwrap_or(name.as_str());
            return Some(missing_layer_message(label, ctx));
        }
    }

    if re_cycle().is_match(stderr) {
        let cycle = re_cycle_capture()
            .captures(stderr)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().trim().to_string());
        return Some(match cycle {
            Some(cycle) if !cycle.is_empty() => format!("layer cycle: {cycle}"),
            _ => "layer dependency cycle detected".to_string(),
        });
    }
    if re_defined_twice().is_match(stderr) {
        return Some(stderr.trim().to_string());
    }
    if re_no_layer_output().is_match(stderr) {
        let input = re_no_layer_input()
            .captures(stderr)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_string())
            .or_else(|| ctx.layer.clone());
        return Some(match input {
            Some(input) => format!("flake input '{input}' has no 'layer' output"),
            None => "flake input has no 'layer' output".to_string(),
        });
    }
    if re_narhash().is_match(stderr) {
        return Some(
            "archive does not match the card lock; run `rig layer add` again to refresh the lock"
                .to_string(),
        );
    }
    if re_no_flake().is_match(stderr) {
        return Some("not a workspace; create one with `rig workspace new`".to_string());
    }
    if re_input_missing().is_match(stderr) {
        let input = re_input_capture()
            .captures(stderr)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_string());
        return Some(match input {
            Some(input) => {
                format!("missing flake input '{input}'; add it with `rig layer add {input}:latest`")
            }
            None => {
                "missing flake input; add the layer with `rig layer add <layer>:latest`".to_string()
            }
        });
    }
    if re_unfree().is_match(stderr) {
        let pkg = re_unfree_pkg()
            .captures(stderr)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_string());
        return Some(match pkg {
            Some(pkg) => {
                format!(
                    "unfree package '{pkg}' is not allowed; remove it or enable it in the layer"
                )
            }
            None => {
                "an unfree package is not allowed; remove it or enable it in the layer".to_string()
            }
        });
    }
    None
}

/// `mapNixFailure` in `errors.ts`: a known message, else `while <context>:`.
fn map_nix_failure(detail: &str, ctx: &EvalContext) -> String {
    if let Some(known) = known_nix_message(detail, ctx) {
        return known;
    }
    let mut parts: Vec<String> = Vec::new();
    if !ctx.command.is_empty() {
        parts.push(ctx.command.clone());
    }
    if !ctx.target.is_empty() {
        parts.push(ctx.target.clone());
    }
    if let Some(layer) = ctx.layer.as_deref().filter(|layer| !layer.is_empty()) {
        parts.push(format!("(layer '{layer}')"));
    }
    let prefix = parts.join(" ");
    if prefix.is_empty() {
        detail.trim().to_string()
    } else {
        format!("while {prefix}:\n{}", detail.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes the two tests that mutate the process-global eval cache.
    static CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn ctx() -> EvalContext {
        EvalContext {
            command: "rig inspect".into(),
            target: "workspace catalog".into(),
            ..Default::default()
        }
    }

    #[test]
    fn builds_ts_equivalent_argv() {
        let nix = Path::new("/nix/bin/nix");
        let mut expected = command::prefix(nix);
        expected.extend(
            [
                "eval",
                "--json",
                "--no-update-lock-file",
                "--no-write-lock-file",
                ".#rig.catalog",
            ]
            .into_iter()
            .map(String::from),
        );
        assert_eq!(eval_argv(nix, ".#rig.catalog", &ctx()), expected);
    }

    #[test]
    fn one_agent_is_asked_for_by_a_plain_name_only() {
        for name in ["", "a%62", "a\"b", "a^out", "a b", "a${b}", "../a"] {
            let err = eval_one_agent(Path::new("/nowhere"), name).unwrap_err();
            assert!(err.message.contains("not a plain agent name"), "{name}");
        }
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
                ..Default::default()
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
            "layer 'nope' is not in this workspace\nor create it locally: rig layer new nope"
        );
    }

    #[test]
    fn missing_agent_message_matches_ts() {
        assert_eq!(
            agent_missing("nope").message,
            "agent 'nope' not found (agents/nope). Create it: rig agent new nope"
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
    fn maps_unsupported_system() {
        let message = map_nix_failure("error: attribute 'x86_64-linux' missing", &ctx());
        assert_eq!(
            message,
            "unsupported system for workspace catalog; use the host system or build with an explicit supported `--system`"
        );
    }

    #[test]
    fn maps_missing_layer_when_context_names_it() {
        let ctx = EvalContext {
            command: "rig inspect".into(),
            target: "layer 'gitlab'".into(),
            layer: Some("gitlab".into()),
            ..Default::default()
        };
        let message = map_nix_failure("error: undefined variable 'gitlab'", &ctx);
        assert_eq!(
            message,
            "layer 'gitlab' is not in this workspace\nadd it from a registry: rig layer add gitlab:latest\nor create it locally: rig layer new gitlab"
        );
    }

    #[test]
    fn maps_missing_layer_with_available_list() {
        let ctx = EvalContext {
            available_layers: vec!["base".into(), "git".into()],
            ..Default::default()
        };
        let message = map_nix_failure(
            "error: undefined variable 'missing'\nlayers.missing: not found",
            &ctx,
        );
        assert!(message.contains("add it from a registry: rig layer add missing:latest"));
        assert!(message.ends_with("available: base, git"));
    }

    #[test]
    fn maps_layer_cycle() {
        let message = map_nix_failure("error: cycle detected: base -> git -> base", &ctx());
        assert_eq!(message, "layer cycle: base -> git -> base");
    }

    #[test]
    fn maps_defined_twice_verbatim() {
        let stderr = "error: option 'x' is defined twice";
        assert_eq!(map_nix_failure(stderr, &ctx()), stderr);
    }

    #[test]
    fn maps_missing_layer_output() {
        let message = map_nix_failure("error: flake input 'foo' has no 'layer' output", &ctx());
        assert_eq!(message, "flake input 'foo' has no 'layer' output");
    }

    #[test]
    fn maps_nar_hash_mismatch() {
        let message = map_nix_failure("error: hash mismatch in fixed-output derivation", &ctx());
        assert_eq!(
            message,
            "archive does not match the card lock; run `rig layer add` again to refresh the lock"
        );
    }

    #[test]
    fn maps_missing_flake() {
        let message = map_nix_failure("error: no flake.nix found in /tmp/x", &ctx());
        assert_eq!(
            message,
            "not a workspace; create one with `rig workspace new`"
        );
    }

    #[test]
    fn maps_missing_flake_input() {
        let message = map_nix_failure("error: input 'nixpkgs' does not exist", &ctx());
        assert_eq!(
            message,
            "missing flake input 'nixpkgs'; add it with `rig layer add nixpkgs:latest`"
        );
    }

    #[test]
    fn maps_unfree_package() {
        let message = map_nix_failure("error: Package 'foo' is unfree", &ctx());
        assert_eq!(
            message,
            "unfree package 'foo' is not allowed; remove it or enable it in the layer"
        );
    }

    #[test]
    fn maps_unknown_failure_to_wrapper() {
        assert_eq!(
            map_nix_failure("some new nix error", &ctx()),
            "while rig inspect workspace catalog:\nsome new nix error"
        );
    }

    #[test]
    fn identical_calls_hit_the_cache() {
        let _guard = CACHE_TEST_LOCK.lock().unwrap();
        clear_nix_eval_cache();
        let root = std::env::temp_dir().join(format!(
            "rig-eval-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let installable = ".#rig.catalog";
        let ctx = ctx();
        let key = nix_eval_key(&root, installable, &ctx);
        assert!(!nix_eval_cache().lock().unwrap().contains_key(&key));

        nix_eval_cache()
            .lock()
            .unwrap()
            .insert(key.clone(), serde_json::json!({"cached": true}));

        // A hit returns without resolving or spawning `nix`.
        let value = nix_eval_json(&root, installable, ctx).unwrap();
        assert_eq!(value["cached"], true);
        assert!(nix_eval_cache().lock().unwrap().contains_key(&key));
        clear_nix_eval_cache();
    }

    #[test]
    fn eval_layer_reports_a_deserialization_failure_distinctly() {
        let _guard = CACHE_TEST_LOCK.lock().unwrap();
        clear_nix_eval_cache();
        let root = std::env::temp_dir().join(format!(
            "rig-eval-deser-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let installable = ".#rig.catalog.layers.\"bad\"";
        let ctx = EvalContext {
            command: "rig inspect".into(),
            target: "layer 'bad'".into(),
            layer: Some("bad".into()),
            ..Default::default()
        };
        nix_eval_cache().lock().unwrap().insert(
            nix_eval_key(&root, installable, &ctx),
            serde_json::json!(42),
        );

        let err = eval_layer(&root, "bad").unwrap_err();
        assert!(
            err.message.contains("returned unexpected JSON"),
            "got: {}",
            err.message
        );
        assert!(err.message.contains(installable), "got: {}", err.message);
        assert!(!err.message.contains("is not in this workspace"));
        clear_nix_eval_cache();
    }

    #[test]
    fn invalid_json_is_surfaced_not_reported_missing() {
        let err = layer_from_eval(
            "bad",
            ".#rig.catalog.layers.\"bad\"",
            Err(EvalFailure::InvalidJson(Error::new(
                "nix eval returned invalid JSON: expected value at line 1",
            ))),
        )
        .unwrap_err();
        assert!(err.message.contains("invalid JSON"), "got: {}", err.message);
        assert!(!err.message.contains("is not in this workspace"));

        let err = agent_from_eval(
            "bad",
            ".#rig.catalog.agents.\"bad\"",
            Err(EvalFailure::InvalidJson(Error::new(
                "nix eval returned invalid JSON: expected value at line 1",
            ))),
        )
        .unwrap_err();
        assert!(err.message.contains("invalid JSON"), "got: {}", err.message);
        assert!(!err.message.contains("not found"));
    }

    #[test]
    fn nix_failure_maps_to_missing_messages() {
        let err = layer_from_eval(
            "nope",
            ".#rig.catalog.layers.\"nope\"",
            Err(EvalFailure::Nix(Error::new("attribute 'nope' missing"))),
        )
        .unwrap_err();
        assert!(err.message.contains("is not in this workspace"));

        let err = agent_from_eval(
            "nope",
            ".#rig.catalog.agents.\"nope\"",
            Err(EvalFailure::Nix(Error::new("attribute 'nope' missing"))),
        )
        .unwrap_err();
        assert!(err.message.contains("agent 'nope' not found (agents/nope)"));
    }

    #[test]
    fn local_inspect_apply_matches_ts_template() {
        assert_eq!(
            local_inspect_apply("/ws/layers/git/default.nix", "layer", "git"),
            "inspect: inspect { path = builtins.toPath \"/ws/layers/git/default.nix\"; kind = \"layer\"; name = \"git\"; }"
        );
        assert_eq!(
            local_inspect_apply("/ws/agents/a/default.nix", "agent", "a"),
            "inspect: inspect { path = builtins.toPath \"/ws/agents/a/default.nix\"; kind = \"agent\"; name = \"a\"; }"
        );
    }

    #[test]
    fn an_unknown_kind_is_refused_by_name() {
        let root = std::env::temp_dir().join(format!("rig-eval-kind-{}", std::process::id()));
        // Refused before any eval: the kind is what picks the schema.
        let err =
            eval_local_path(&root, "/ws/layers/git/default.nix", "layerr", "git").unwrap_err();
        assert_eq!(
            err.message,
            "unknown flake output kind 'layerr' (expected agent or layer)"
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
