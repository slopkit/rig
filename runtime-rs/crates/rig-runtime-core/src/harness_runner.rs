//! Harness runner: run/service mode, NDJSON HTTP delivery, per-session FIFO.
//! Ported from `runtime/src/harness-runner.ts`.

use std::collections::HashMap;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rig_core::core::error::RigError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Mutex as AsyncMutex;

use crate::acp_work::UpdateCallback;
use crate::bwrap::{bwrap_enter_args, BwrapOpts, GUEST_HOME};
use crate::log::runtime_log;
use crate::secret_guard::{apply_secret_guard, ApplySecretGuardOpts};
use crate::session::SessionRecord;
use crate::session_context::merge_session_context;
use crate::session_logs::{
    session_log_store, LogAppend, LogCategory, ProcessChannel, SessionLogStore,
};
use crate::session_services::{
    get_acp_work, primary_work_service, read_services_json, ServiceWork,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum HarnessJson {
    Run {
        run: Vec<String>,
    },
    Service {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service: Option<String>,
    },
}

impl Default for HarnessJson {
    fn default() -> Self {
        HarnessJson::Run { run: Vec::new() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HarnessRunResult {
    pub code: i32,
    pub stop_reason: String,
    pub output: String,
    pub updates: Option<Vec<Value>>,
    pub streamed_updates: bool,
    /// The work service dropped the connection or timed out before settling, so
    /// the turn may still be running durably and can be resumed by replay.
    pub transient: bool,
    /// Opaque receipt the work service streamed before settling (e.g. a
    /// submission id), when the protocol carries one.
    pub receipt: Option<Value>,
    /// The `cursor` of the last streamed update, already handed to
    /// `on_update`. A re-delivery sends it back as `after`, so the service
    /// skips what the transcript already holds.
    pub cursor: Option<Value>,
    /// The last `costUsd` the service reported: what the turn's model calls
    /// cost so far, in USD.
    pub cost_usd: Option<f64>,
}

impl HarnessRunResult {
    /// A run that failed before a stop reason arrived: exit code 1 and the
    /// `error` stop reason, with `transient` set when the transport did not
    /// settle and the work may still be resumable.
    pub(crate) fn failed(output: impl Into<String>, transient: bool) -> Self {
        Self {
            code: 1,
            stop_reason: "error".into(),
            output: output.into(),
            transient,
            ..Self::default()
        }
    }
}

/// Called with each streamed update's `cursor`, after the update itself went
/// to `on_update`, so a persisted cursor never runs ahead of the transcript.
pub type CursorCallback = Arc<dyn Fn(&Value) + Send + Sync>;

/// Called with each running cost total (USD) a work service streams as a
/// `costUsd` record.
pub type CostCallback = Arc<dyn Fn(f64) + Send + Sync>;

/// Where a work turn reports progress that is not transcript: resume cursors
/// and running cost.
#[derive(Clone, Default)]
pub struct WorkProgress {
    pub on_cursor: Option<CursorCallback>,
    pub on_cost: Option<CostCallback>,
}

/// How a resumable work turn is delivered: the idempotency key that makes a
/// re-delivery attach to the original submission, the cursor to resume after,
/// what the run already spent, and where to report progress.
#[derive(Clone, Default)]
pub struct TurnDelivery {
    pub key: String,
    pub after: Option<Value>,
    /// Sent as `spentUsd` on a re-delivery, so the service's run cost limit
    /// counts what the turn spent before the break.
    pub spent_usd: Option<f64>,
    pub progress: WorkProgress,
}

pub fn read_harness_json(home_dir: &str) -> Result<HarnessJson, RigError> {
    let text = crate::beneath::read_home_text(Path::new(home_dir), "harness.json")
        .map_err(|_| RigError::new(format!("harness.json not found in {home_dir}")))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| RigError::new(format!("harness.json: {e}")))?;
    if value.get("mode").and_then(Value::as_str) == Some("service") {
        let service = match value.get("service") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(RigError::new("harness.json: service must be a string")),
        };
        return Ok(HarnessJson::Service { service });
    }
    let run = value
        .get("run")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| RigError::new("harness.json: run must be a string array"))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .ok_or_else(|| RigError::new("harness.json: run must be a string array"))?;
    Ok(HarnessJson::Run { run })
}

pub fn harness_process_id(harness: &HarnessJson, command: &[String]) -> String {
    match harness {
        HarnessJson::Service { service } => {
            format!("harness:{}", service.as_deref().unwrap_or("flue"))
        }
        HarnessJson::Run { .. } => {
            let joined = command.join(" ");
            if word_in(&joined, "claude") {
                "harness:claude".to_string()
            } else if word_in(&joined, "opencode") {
                "harness:opencode".to_string()
            } else {
                "harness:run".to_string()
            }
        }
    }
}

fn word_in(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(index) = haystack[start..].find(word) {
        let at = start + index;
        let before_ok = at == 0 || !is_word_byte(bytes[at - 1]);
        let end = at + word.len();
        let after_ok = end >= bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        start = at + word.len();
    }
    false
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Secrets the agent's own layers declare, resolved from the manifest at the
/// root they were materialized into (`<root>/secretspec.toml`). The layer names
/// every secret; the runtime names none, so this is agent/harness-agnostic.
///
/// `root` must be the immutable materialized root, never the session's home:
/// the manifest decides which host variables the session gets. A host
/// variable reaches it only when the operator lists the name for where the
/// root came from ([`crate::session_secrets::LayerOrigin`]); `agent` counts
/// only on a runtime that is not root.
pub fn session_secrets_for_root(
    root: &Path,
    agent: &str,
    tenants: Vec<String>,
) -> Vec<(String, String)> {
    // A trigger provider's secret authenticates webhooks to the runtime. A
    // session holding it could forge them (and reach whatever sessions they
    // reach), so it never becomes session env, whatever the allowlist says.
    let provider_secrets = provider_auth_names(root);
    layer_secrets(root, agent, tenants)
        .into_iter()
        .filter(|(name, value)| {
            let refused = provider_secrets.contains(name) || never_session_secret(name, value);
            if refused {
                runtime_log(format!(
                    "{agent}: layer secret {name} withheld from the session"
                ));
            }
            !refused
        })
        .collect()
}

/// A secret no session holds, whichever layer declares it and whatever the
/// allowlist grants: any trigger provider's secret by name (an agent whose
/// own layer has no provider may still declare one, as Agency's operator
/// declares `GITLAB_WEBHOOK_TOKEN`), a runtime token by name, or a value that
/// carries the administrative token or a provider secret ([`carries_secret`]).
pub fn never_session_secret(name: &str, value: &str) -> bool {
    if known_provider_names()
        .lock()
        .expect("provider names")
        .contains(name)
    {
        return true;
    }
    let pair = [(name.to_string(), value.to_string())];
    refused_session_env(pair.iter().map(|(k, v)| (k, v)), |_| false).is_some()
}

/// `env` without what [`never_session_secret`] refuses, each withheld key
/// logged for session `id` (the key only, never the value). Applied at every
/// start and resume to what the session has stored (create env, bag): a
/// session created before a value became a runtime secret, or before the
/// administrative token was rotated to a value its env already held, starts
/// without it instead of with it.
pub fn withhold_runtime_secrets(
    id: &str,
    env: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    env.into_iter()
        .filter(|(name, value)| {
            let refused = never_session_secret(name, value);
            if refused {
                runtime_log(format!(
                    "session {id}: stored env {name} withheld (a runtime token or provider secret)"
                ));
            }
            !refused
        })
        .collect()
}

/// The administrative token the runtime serves with, installed when its
/// token store opens ([`install_admin_secret`]), else `RIG_RUNTIME_TOKEN`.
fn admin_secret() -> Option<String> {
    let installed = installed_admin_secret()
        .lock()
        .expect("admin secret")
        .clone();
    installed
        .or_else(|| rig_core::core::env::var("RIG_RUNTIME_TOKEN").ok())
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn installed_admin_secret() -> &'static std::sync::Mutex<Option<String>> {
    static SECRET: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    SECRET.get_or_init(|| std::sync::Mutex::new(None))
}

/// Tell the secret checks which administrative token this runtime serves
/// with: it may come from a file or a flag rather than `RIG_RUNTIME_TOKEN`.
pub fn install_admin_secret(secret: &str) {
    let secret = secret.trim();
    *installed_admin_secret().lock().expect("admin secret") =
        (!secret.is_empty()).then(|| secret.to_string());
}

/// The runtime's own secrets: the administrative token and the value of every
/// trigger provider secret name it knows.
fn runtime_secrets() -> Vec<String> {
    let names: Vec<String> = known_provider_names()
        .lock()
        .expect("provider names")
        .iter()
        .cloned()
        .collect();
    admin_secret()
        .into_iter()
        .chain(names.iter().filter_map(|name| {
            rig_core::core::env::var(name)
                .ok()
                .map(|secret| secret.trim().to_string())
                .filter(|secret| !secret.is_empty())
        }))
        .collect()
}

/// A secret shorter than this is matched only as the whole value, never inside
/// one or encoded: a short one would match ordinary text.
const MIN_EMBEDDED_SECRET: usize = 8;

/// Whether `value` carries `secret`: is it, or holds it, its base64 (standard
/// or URL-safe, padded or not) or its percent-encoding (upper- or lower-case
/// hex) anywhere. A few substring searches per value, so it stays cheap.
///
/// It catches a secret copied whole, by mistake or by a careless caller. A
/// value split across two keys, or encoded any other way (hex, reversed,
/// base64 at an offset inside a longer encoded string), still gets past it.
pub fn carries_secret(value: &str, secret: &str) -> bool {
    let (value, secret) = (value.trim(), secret.trim());
    if value.is_empty() || secret.is_empty() {
        return false;
    }
    if crate::constant_time::eq(value, secret) {
        return true;
    }
    if secret.len() < MIN_EMBEDDED_SECRET {
        return false;
    }
    use base64::Engine as _;
    let engines = [
        base64::engine::general_purpose::STANDARD,
        base64::engine::general_purpose::STANDARD_NO_PAD,
        base64::engine::general_purpose::URL_SAFE,
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ];
    value.contains(secret)
        || engines
            .iter()
            .any(|engine| value.contains(&engine.encode(secret.as_bytes())))
        || [false, true]
            .into_iter()
            .any(|lower| value.contains(&percent_encoded(secret, lower)))
}

/// `secret` with every byte outside RFC 3986's unreserved set as `%XX`.
fn percent_encoded(secret: &str, lower: bool) -> String {
    let mut out = String::with_capacity(secret.len() * 3);
    for byte in secret.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else if lower {
            out.push_str(&format!("%{byte:02x}"));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The host variable a trigger provider of the layer at `root` authenticates
/// with (`trigger-providers.json` `auth.env`), resolved for the runtime's own
/// webhook check only, as the operator lists it for the layer.
pub fn provider_auth_secret(root: &Path, agent: &str, name: &str) -> Option<String> {
    if !provider_auth_names(root).iter().any(|n| n == name) {
        return None;
    }
    layer_secrets(
        root,
        agent,
        vec![crate::session_origin::OPERATOR_TENANT.to_string()],
    )
    .into_iter()
    .find(|(n, _)| n == name)
    .map(|(_, value)| value)
}

fn provider_auth_names(root: &Path) -> Vec<String> {
    let names: Vec<String> =
        crate::triggers::catalog::read_trigger_providers(&root.to_string_lossy())
            .map(|file| file.providers.into_iter().map(|p| p.auth.env).collect())
            .unwrap_or_default();
    known_provider_names()
        .lock()
        .expect("provider names")
        .extend(names.iter().filter(|n| !n.is_empty()).cloned());
    names
}

/// Every trigger provider secret name this runtime has seen in a layer, and
/// the ones rig's own provider layers use.
fn known_provider_names() -> &'static std::sync::Mutex<std::collections::BTreeSet<String>> {
    static NAMES: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<String>>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        std::sync::Mutex::new(
            [
                "GITLAB_WEBHOOK_TOKEN",
                "KIT_WEBHOOK_TOKEN",
                "SLACK_SIGNING_SECRET",
                "GITHUB_WEBHOOK_SECRET",
                "HECKLE_WEBHOOK_SECRET",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        )
    })
}

/// The first key of a session `env` (create API or `x-kit-session-env`)
/// the runtime refuses to hand a session: a runtime-token name
/// (`RIG_RUNTIME_TOKEN`, `RIG_TOKEN_*`, `*RUNTIME_TOKEN*`), or any value that
/// is the administrative token (`is_admin`) or carries a runtime secret
/// ([`carries_secret`]: the administrative token or a trigger provider
/// secret, whole, embedded or encoded). A session holding one would hold the
/// runtime, or forge its webhooks. Only the key is ever reported.
pub fn refused_session_env<'a>(
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
    is_admin: impl Fn(&str) -> bool,
) -> Option<String> {
    let secrets = runtime_secrets();
    env.into_iter()
        .find(|(key, value)| {
            let upper = key.to_ascii_uppercase();
            upper.contains("RUNTIME_TOKEN")
                || upper.starts_with("RIG_TOKEN")
                || (!value.trim().is_empty()
                    && (is_admin(value.trim())
                        || secrets.iter().any(|secret| carries_secret(value, secret))))
        })
        .map(|(key, _)| key.clone())
}

fn layer_secrets(root: &Path, agent: &str, tenants: Vec<String>) -> Vec<(String, String)> {
    let origin = crate::session_secrets::LayerOrigin::of_root(root, agent, tenants);
    let allowed = crate::session_secrets::runtime_env_allowed(&origin);
    // The resolver reads by path; the layer is an image anyone may publish, so
    // it reads a private copy taken beneath the layer, no link followed.
    let copy = match LayerManifests::copy(root) {
        Ok(Some(copy)) => copy,
        Ok(None) => return Vec::new(),
        Err(err) => {
            runtime_log(format!(
                "{}: no layer secrets: {}",
                root.display(),
                err.message
            ));
            return Vec::new();
        }
    };
    rig_core::session::secrets::load_declared_secret_values_with(
        &copy.dir.join("secretspec.toml"),
        &copy.dir,
        &allowed,
    )
    .map(|values| {
        values
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

/// A layer's `secretspec.toml`, every manifest its `project.extends` names
/// and its `.env`, copied into a private directory (removed on drop). Each is
/// read beneath the layer root with no symlink followed and must be a regular
/// file; an `extends` that leaves the layer is refused.
struct LayerManifests {
    dir: PathBuf,
}

impl Drop for LayerManifests {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const LAYER_FILE_LIMIT: u64 = 1 << 20;
const LAYER_MANIFEST_LIMIT: usize = 64;

impl LayerManifests {
    /// `Ok(None)` when the layer declares no manifest.
    fn copy(root: &Path) -> Result<Option<Self>, RigError> {
        let layer = crate::beneath::Root::open(root)
            .map_err(|e| RigError::new(format!("cannot open the layer: {e}")))?;
        let read = |rel: &Path| -> std::io::Result<Vec<u8>> {
            layer
                .read_file(rel, LAYER_FILE_LIMIT, false)
                .map(|(bytes, _)| bytes)
        };
        let first = PathBuf::from("secretspec.toml");
        let manifest = match read(&first) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(RigError::new(format!("secretspec.toml: {e}"))),
        };
        let dir = std::env::temp_dir().join(format!("rig-layer-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        let copy = Self { dir };
        let mut queue = vec![(first, manifest)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some((rel, bytes)) = queue.pop() {
            if !seen.insert(rel.clone()) {
                continue;
            }
            if seen.len() > LAYER_MANIFEST_LIMIT {
                return Err(RigError::new("too many manifests in the extends chain"));
            }
            copy.write(&rel, &bytes)?;
            for next in extends_of(&rel, &bytes)? {
                if seen.contains(&next) {
                    continue;
                }
                let bytes =
                    read(&next).map_err(|e| RigError::new(format!("{}: {e}", next.display())))?;
                queue.push((next, bytes));
            }
        }
        match read(Path::new(".env")) {
            Ok(bytes) => copy.write(Path::new(".env"), &bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RigError::new(format!(".env: {e}"))),
        }
        Ok(Some(copy))
    }

    fn write(&self, rel: &Path, bytes: &[u8]) -> Result<(), RigError> {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
        }
        std::fs::write(&path, bytes)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
    }
}

/// The manifests `rel` extends, as paths relative to the layer root.
fn extends_of(rel: &Path, bytes: &[u8]) -> Result<Vec<PathBuf>, RigError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| RigError::new(format!("{} is not UTF-8", rel.display())))?;
    let value: toml::Value =
        toml::from_str(text).map_err(|e| RigError::new(format!("{}: {e}", rel.display())))?;
    let Some(list) = value
        .get("project")
        .and_then(|project| project.get("extends"))
        .and_then(toml::Value::as_array)
    else {
        return Ok(Vec::new());
    };
    let base = rel.parent().unwrap_or(Path::new(""));
    list.iter()
        .filter_map(toml::Value::as_str)
        .map(|entry| {
            let joined = base.join(entry);
            let joined = if entry.ends_with(".toml") {
                joined
            } else {
                joined.join("secretspec.toml")
            };
            within_layer(&joined).ok_or_else(|| {
                RigError::new(format!(
                    "{}: extends '{entry}' leaves the layer",
                    rel.display()
                ))
            })
        })
        .collect()
}

/// `path` with `.` and `..` folded, or `None` when it is absolute or climbs
/// out of the layer root.
fn within_layer(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// The agent's declared context→env map from its materialized `runtime.json`
/// (`contextEnv`: env name → dotted `context.json` path).
fn context_env_map(home_dir: &Path) -> std::collections::BTreeMap<String, String> {
    let Some(value) = crate::session_services::read_runtime_json(home_dir) else {
        return std::collections::BTreeMap::new();
    };
    value
        .get("contextEnv")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(name, path)| {
                    path.as_str().map(|path| (name.clone(), path.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Env vars the agent's layers declare from the session context. The layer
/// names every key and path; the runtime knows no `CI_*` or context key.
pub fn context_env_from_context(home_dir: &Path, context: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, path) in context_env_map(home_dir) {
        let Some(value) = dotted_value(context, &path) else {
            continue;
        };
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => continue,
        };
        if !text.is_empty() {
            out.push((name, text));
        }
    }
    out
}

fn dotted_value<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

/// A `./`-prefixed entry resolves against the session home.
pub fn resolve_harness_run(run: &[String], guest_home: &str) -> Vec<String> {
    run.iter()
        .map(|part| match part.strip_prefix("./") {
            Some(rest) => format!("{guest_home}/{rest}"),
            None => part.clone(),
        })
        .collect()
}

pub fn build_harness_argv(
    run: &[String],
    prompt: Option<&str>,
    context: Option<&Value>,
    fallback_conversation_id: &str,
) -> Vec<String> {
    let mut argv = run.to_vec();
    if let Some(conversation_id) = conversation_id_from_context(context, fallback_conversation_id) {
        argv.push("--id".into());
        argv.push(conversation_id);
    }
    if let Some(prompt) = prompt {
        argv.push("--message".into());
        argv.push(prompt.to_string());
    }
    if let Some(context) = context {
        argv.push("--data".into());
        argv.push(serde_json::to_string(context).unwrap_or_else(|_| "null".to_string()));
    }
    argv
}

fn conversation_id_from_context(context: Option<&Value>, fallback: &str) -> Option<String> {
    context
        .and_then(|context| context.get("conversationId"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| Some(fallback.to_string()))
        .filter(|value| !value.is_empty())
}

fn session_locks() -> &'static Mutex<HashMap<String, Arc<AsyncMutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn session_lock(session_id: &str) -> Arc<AsyncMutex<()>> {
    session_locks()
        .lock()
        .expect("session locks")
        .entry(session_id.to_string())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

/// FIFO: one harness process per session at a time.
pub async fn enqueue_session_work<T, F, Fut>(session_id: &str, work: F) -> T
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let lock = session_lock(session_id);
    let _guard = lock.lock().await;
    work().await
}

/// Whether a turn of this session runs or waits in the FIFO now.
pub fn turn_in_flight(session_id: &str) -> bool {
    let lock = session_locks()
        .lock()
        .expect("session locks")
        .get(session_id)
        .cloned();
    lock.is_some_and(|lock| lock.try_lock().is_err())
}

pub async fn default_spawn_harness(
    argv: &[String],
    cwd: Option<&str>,
    session_id: Option<&str>,
    logs: Option<SessionLogStore>,
) -> Result<HarnessRunResult, RigError> {
    let mut command = tokio::process::Command::from(crate::bwrap::sandbox_command(argv)?);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    crate::bwrap::held_dirs::inherit_tokio(&mut command, argv);
    let spawned = command.spawn();
    crate::bwrap::held_dirs::release(argv);
    let mut child = spawned.map_err(|e| RigError::new(format!("cannot spawn harness: {e}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let logs = logs.unwrap_or_else(|| session_log_store().clone());
    let session_id = session_id.map(str::to_string);
    let (out, err) = tokio::join!(
        pump_harness(
            stdout,
            session_id.clone(),
            ProcessChannel::Stdout,
            logs.clone()
        ),
        pump_harness(stderr, session_id, ProcessChannel::Stderr, logs),
    );
    let status = child
        .wait()
        .await
        .map_err(|e| RigError::new(format!("harness wait failed: {e}")))?;
    Ok(HarnessRunResult {
        code: status.code().unwrap_or(1),
        stop_reason: String::new(),
        output: format!("{out}{err}"),
        updates: None,
        streamed_updates: false,
        ..Default::default()
    })
}

async fn pump_harness<R>(
    reader: Option<R>,
    session_id: Option<String>,
    channel: ProcessChannel,
    logs: SessionLogStore,
) -> String
where
    R: AsyncRead + Unpin,
{
    let Some(mut reader) = reader else {
        return String::new();
    };
    let mut all = String::new();
    let mut buffer = vec![0u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                all.push_str(&text);
                if let Some(session_id) = &session_id {
                    logs.append(
                        session_id,
                        LogAppend::process(channel, text).category(LogCategory::Harness),
                    );
                }
            }
        }
    }
    all
}

/// Safe harness argv for logs — redact `--message` / `--data` bodies.
pub fn summarize_harness_command(command: &[String]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < command.len() {
        let part = &command[i];
        if part == "--message" || part == "--data" {
            let body = command.get(i + 1).map(String::as_str).unwrap_or("");
            out.push(part.clone());
            out.push(format!("<{} bytes>", body.len()));
            i += 2;
            continue;
        }
        out.push(part.clone());
        i += 1;
    }
    out.join(" ")
}

/// A positive millisecond setting from the environment, else `default`.
fn env_ms(name: &str, default: u64) -> u64 {
    match rig_core::core::env::var(name) {
        Ok(raw) => match raw.parse::<u64>() {
            Ok(value) if value > 0 => value,
            _ => default,
        },
        Err(_) => default,
    }
}

/// `RIG_SERVICE_WORK_TIMEOUT_MS` — how long a work POST may take to answer with
/// response headers, and how long one ACP prompt may run before it is
/// cancelled. Default 10 minutes. It is not a deadline over a streamed body:
/// see [`WorkTimeouts`].
pub fn service_work_timeout_ms() -> u64 {
    env_ms("RIG_SERVICE_WORK_TIMEOUT_MS", 10 * 60_000)
}

/// `RIG_SERVICE_WORK_IDLE_TIMEOUT_MS` — how long a streamed work turn may stay
/// silent between frames before it fails. Default 60 minutes.
pub fn service_work_idle_timeout_ms() -> u64 {
    env_ms(
        "RIG_SERVICE_WORK_IDLE_TIMEOUT_MS",
        DEFAULT_SERVICE_WORK_IDLE_TIMEOUT_MS,
    )
}

/// One model call may think for a long time without a frame; an hour of
/// silence is a stuck turn.
const DEFAULT_SERVICE_WORK_IDLE_TIMEOUT_MS: u64 = 60 * 60_000;

/// The two clocks on one work POST.
///
/// `start_ms` is a deadline over the request, not over the turn: a work service
/// answers with response headers before it settles (the Flue service writes
/// them before `agent.read`), so a long turn never touches it. `idle_ms` is
/// what a running turn is actually measured against — a stream that stops
/// producing frames is stuck, and silence is the only thing worth failing a
/// long turn for.
///
/// Before this, one `ClientBuilder::timeout` covered the whole response body,
/// so every turn longer than `start_ms` was cut mid-stream and reported as
/// `work POST returned an unreadable body`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkTimeouts {
    /// How long the service may take to answer with response headers.
    pub start_ms: u64,
    /// How long the stream may stay silent between frames.
    pub idle_ms: u64,
}

impl WorkTimeouts {
    pub fn from_env() -> Self {
        Self {
            start_ms: service_work_timeout_ms(),
            idle_ms: service_work_idle_timeout_ms(),
        }
    }
}

/// Where to send work for `url`: unchanged when the session shares the
/// runtime's network, else to a relay into the session's, with the original
/// `Host`.
async fn relayed(
    session_id: Option<&str>,
    url: &str,
) -> std::io::Result<(
    reqwest::Url,
    Option<String>,
    Option<crate::session_net::Relay>,
)> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()))?;
    if session_id.is_none() || !crate::session_net::enabled() {
        return Ok((parsed, None, None));
    }
    let host = parsed.host_str().unwrap_or_default().to_string();
    let port = parsed.port_or_known_default().unwrap_or(80);
    let addr = crate::session_net::socket_addr(&host, port).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a session's work service is reached by address or localhost",
        )
    })?;
    let Some(relay) = crate::session_net::Relay::open(session_id, addr).await? else {
        return Ok((parsed, None, None));
    };
    let host_header = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    let mut target = parsed;
    let _ = target.set_ip_host(relay.addr.ip());
    let _ = target.set_port(Some(relay.addr.port()));
    Ok((target, Some(host_header), Some(relay)))
}

pub async fn deliver_http_work(
    url: &str,
    body: Value,
    on_update: Option<UpdateCallback>,
    progress: WorkProgress,
    timeouts: Option<WorkTimeouts>,
) -> HarnessRunResult {
    deliver_http_work_in(None, url, body, on_update, progress, timeouts).await
}

/// [`deliver_http_work`] to a service inside `session_id`'s network: through
/// a [`crate::session_net::Relay`] when it has one of its own.
pub async fn deliver_http_work_in(
    session_id: Option<&str>,
    url: &str,
    body: Value,
    on_update: Option<UpdateCallback>,
    progress: WorkProgress,
    timeouts: Option<WorkTimeouts>,
) -> HarnessRunResult {
    let timeouts = timeouts.unwrap_or_else(WorkTimeouts::from_env);
    let failed = |output: String| HarnessRunResult::failed(output, true);
    let (target, host_header, _relay) = match relayed(session_id, url).await {
        Ok(routed) => routed,
        Err(err) => return failed(format!("work POST to {url} failed: {err}")),
    };
    rig_core::core::tls::ensure_crypto_provider();
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(timeouts.start_ms))
        .build()
    {
        Ok(client) => client,
        Err(e) => return HarnessRunResult::failed(format!("work POST to {url} failed: {e}"), true),
    };
    let mut request = client.post(target.as_str());
    if let Some(host) = host_header {
        request = request.header("host", host);
    }
    let send = request
        .header("content-type", "application/json")
        .header("accept", "application/x-ndjson, application/json")
        .body(body.to_string())
        .send();
    let response = match tokio::time::timeout(Duration::from_millis(timeouts.start_ms), send).await
    {
        Err(_) => {
            return HarnessRunResult::failed(
                format!(
                    "work POST to {url} did not answer within {}ms",
                    timeouts.start_ms
                ),
                true,
            )
        }
        Ok(Ok(response)) => response,
        Ok(Err(e)) => {
            return HarnessRunResult::failed(format!("work POST to {url} failed: {e}"), true)
        }
    };
    let status = response.status();
    let ok = status.is_success();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    if content_type.contains("application/x-ndjson") || content_type.contains("application/ndjson")
    {
        return read_ndjson_work(
            url,
            response,
            status.as_u16(),
            ok,
            on_update,
            progress,
            timeouts.idle_ms,
        )
        .await;
    }
    match tokio::time::timeout(
        Duration::from_millis(timeouts.idle_ms),
        response.json::<Value>(),
    )
    .await
    {
        Err(_) => HarnessRunResult {
            code: if ok { 1 } else { status.as_u16() as i32 },
            stop_reason: "error".into(),
            output: format!(
                "work POST to {url} returned {status} and then stalled: no body within {}ms",
                timeouts.idle_ms
            ),
            transient: true,
            ..Default::default()
        },
        Ok(Ok(json)) => work_result_from_record(status.as_u16(), ok, &json),
        Ok(Err(e)) => HarnessRunResult {
            code: if ok { 1 } else { status.as_u16() as i32 },
            stop_reason: "error".into(),
            output: format!(
                "work POST to {url} returned {status} and the body could not be read: {e}"
            ),
            transient: true,
            ..Default::default()
        },
    }
}

/// One NDJSON frame from a work service.
enum NdjsonRecord {
    /// A streamed ACP update, with the service's resume cursor when it sent one.
    Update(Value, Option<Value>),
    /// The early receipt the service emits before the turn settles.
    Receipt(Value),
    /// The run's cost so far in USD (`{"costUsd": 0.42}`): progress, never a
    /// transcript update.
    Cost(f64),
    /// The final settlement record.
    Result(Value),
    /// A frame with nothing to record.
    Ignore,
}

/// Classify one NDJSON frame. The flue service echoes the receipt on its final
/// settlement record, so a record's result keys (`ok`/`stopReason`/`output`/
/// `code`) must win over a bare `receipt` line; otherwise the whole turn is
/// dropped and the transcript reads `(empty)`.
fn classify_ndjson_record(record: &Value) -> NdjsonRecord {
    if let Some(update) = record.get("update") {
        return if update.is_null() {
            NdjsonRecord::Ignore
        } else {
            NdjsonRecord::Update(
                update.clone(),
                record
                    .get("cursor")
                    .filter(|cursor| !cursor.is_null())
                    .cloned(),
            )
        };
    }
    let is_result = ["ok", "stopReason", "output", "code"]
        .iter()
        .any(|key| record.get(*key).is_some());
    if !is_result {
        if let Some(cost) = record.get("costUsd").and_then(Value::as_f64) {
            return NdjsonRecord::Cost(cost);
        }
        if let Some(value) = record.get("receipt") {
            return if value.is_null() {
                NdjsonRecord::Ignore
            } else {
                NdjsonRecord::Receipt(value.clone())
            };
        }
    }
    NdjsonRecord::Result(record.clone())
}

async fn read_ndjson_work(
    url: &str,
    response: reqwest::Response,
    status: u16,
    ok: bool,
    on_update: Option<UpdateCallback>,
    progress: WorkProgress,
    idle_ms: u64,
) -> HarnessRunResult {
    use futures_util::StreamExt;
    let mut collected: Vec<Value> = Vec::new();
    let mut receipt: Option<Value> = None;
    let mut cursor: Option<Value> = None;
    let mut cost_usd: Option<f64> = None;
    let mut final_record = Value::Null;
    let mut buffer = String::new();
    let mut chunks: u64 = 0;
    let mut stream = response.bytes_stream();
    loop {
        // Silence, not length, is what fails a streamed turn: the service keeps
        // writing frames while the agent works, so a gap this long means it is
        // stuck, while a turn that keeps streaming may run as long as it needs.
        let chunk = match tokio::time::timeout(Duration::from_millis(idle_ms), stream.next()).await {
            Err(_) => {
                return HarnessRunResult {
                    code: if ok { 1 } else { status as i32 },
                    stop_reason: "error".into(),
                    output: format!(
                        "work POST to {url} stalled: no frame for {idle_ms}ms after {chunks} chunk(s)"
                    ),
                    transient: true,
                    receipt,
                    cursor,
                    cost_usd,
                    ..Default::default()
                }
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                return HarnessRunResult {
                    code: if ok { 1 } else { status as i32 },
                    stop_reason: "error".into(),
                    output: format!(
                        "work POST to {url} returned {status} and the stream broke after {chunks} chunk(s): {e}"
                    ),
                    transient: true,
                    receipt,
                    cursor,
                    cost_usd,
                    ..Default::default()
                }
            }
            Ok(Some(Ok(chunk))) => chunk,
        };
        chunks += 1;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        let mut lines: Vec<String> = buffer.split('\n').map(str::to_string).collect();
        buffer = lines.pop().unwrap_or_default();
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            match classify_ndjson_record(&record) {
                NdjsonRecord::Update(update, update_cursor) => {
                    if let Some(callback) = &on_update {
                        callback(&update);
                    }
                    collected.push(update);
                    if let Some(update_cursor) = update_cursor {
                        if let Some(callback) = &progress.on_cursor {
                            callback(&update_cursor);
                        }
                        cursor = Some(update_cursor);
                    }
                }
                NdjsonRecord::Receipt(value) => receipt = Some(value),
                NdjsonRecord::Cost(cost) => {
                    if let Some(callback) = &progress.on_cost {
                        callback(cost);
                    }
                    cost_usd = Some(cost);
                }
                NdjsonRecord::Result(record) => {
                    final_record = record.clone();
                    if let Some(extras) = work_updates(record.get("updates")) {
                        for update in extras {
                            collected.push(update.clone());
                            if let Some(callback) = &on_update {
                                callback(&update);
                            }
                        }
                    }
                }
                NdjsonRecord::Ignore => {}
            }
        }
    }
    if !buffer.trim().is_empty() {
        if let Ok(record) = serde_json::from_str::<Value>(buffer.trim()) {
            final_record = record;
        }
    }
    let streamed = !collected.is_empty() && on_update.is_some();
    let mut record = final_record;
    if !collected.is_empty() {
        record["updates"] = Value::Array(collected.clone());
    }
    let mut result = work_result_from_record(status, ok, &record);
    if streamed {
        result.streamed_updates = true;
    }
    result.updates = if collected.is_empty() {
        None
    } else {
        Some(collected)
    };
    if result.receipt.is_none() {
        result.receipt = receipt;
    }
    result.cursor = cursor;
    if result.cost_usd.is_none() {
        result.cost_usd = cost_usd;
    }
    result
}

fn work_result_from_record(status: u16, ok: bool, record: &Value) -> HarnessRunResult {
    let updates = work_updates(record.get("updates"));
    if !ok || record.get("ok") == Some(&Value::Bool(false)) {
        return HarnessRunResult {
            code: record
                .get("code")
                .and_then(Value::as_i64)
                .map(|code| code as i32)
                .unwrap_or(status as i32),
            stop_reason: "error".into(),
            output: record
                .get("output")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("work POST failed {status}")),
            updates,
            streamed_updates: false,
            receipt: record.get("receipt").cloned().filter(|v| !v.is_null()),
            cost_usd: record.get("costUsd").and_then(Value::as_f64),
            ..Default::default()
        };
    }
    HarnessRunResult {
        code: record
            .get("code")
            .and_then(Value::as_i64)
            .map(|code| code as i32)
            .unwrap_or(0),
        stop_reason: record
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string(),
        output: record
            .get("output")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default(),
        updates,
        streamed_updates: false,
        receipt: record.get("receipt").cloned().filter(|v| !v.is_null()),
        cost_usd: record.get("costUsd").and_then(Value::as_f64),
        ..Default::default()
    }
}

fn work_updates(value: Option<&Value>) -> Option<Vec<Value>> {
    match value {
        Some(Value::Array(items)) if !items.is_empty() => Some(items.clone()),
        _ => None,
    }
}

/// Whether this session's primary work service is an HTTP service, which is
/// the only kind the runtime can replay idempotently. ACP services reconnect
/// with `session/new` and cannot be resumed, so their turns are never persisted
/// as pending.
pub fn session_work_is_resumable(session: &SessionRecord) -> bool {
    let Some(fs) = session.fs.as_ref() else {
        return false;
    };
    if !matches!(
        read_harness_json(&fs.home_dir),
        Ok(HarnessJson::Service { .. })
    ) {
        return false;
    }
    let Ok(Some(file)) = read_services_json(&fs.home_dir) else {
        return false;
    };
    matches!(
        primary_work_service(&file).and_then(|service| service.work.as_ref()),
        Some(ServiceWork::Http { replay: true, .. })
    )
}

/// The work POST body for an HTTP work service.
///
/// A stable key makes a re-delivery after a restart an exact idempotent replay
/// rather than a duplicate submission, `after` skips what the transcript
/// recorded before the break, and `spentUsd` is what the run had cost by then.
fn http_work_body(
    conversation_id: Option<String>,
    prompt: &str,
    context: &Value,
    turn: Option<&TurnDelivery>,
) -> Value {
    let mut body = json!({
        "conversationId": conversation_id,
        "prompt": prompt,
    });
    if context.as_object().is_some_and(|map| !map.is_empty()) {
        body["context"] = context.clone();
    }
    if let Some(turn) = turn {
        body["idempotencyKey"] = Value::String(turn.key.clone());
        if let Some(after) = &turn.after {
            body["after"] = after.clone();
        }
        if let Some(spent) = turn.spent_usd {
            body["spentUsd"] = json!(spent);
        }
    }
    body
}

pub async fn run_session_harness(
    session: &SessionRecord,
    work: Option<&rig_core::session_wire::SessionWork>,
    on_update: Option<UpdateCallback>,
    turn: Option<TurnDelivery>,
) -> Result<HarnessRunResult, RigError> {
    let fs = session
        .fs
        .as_ref()
        .ok_or_else(|| RigError::new(format!("session {} has no filesystem", session.id)))?;
    let prompt = work.and_then(|w| w.prompt.clone()).unwrap_or_default();
    let context = merge_session_context(
        Path::new(&fs.home_dir),
        work.and_then(|w| w.context.as_ref()),
    );
    let label = session.name.clone().unwrap_or_else(|| session.id.clone());
    if !Path::new(&fs.home_dir).join("harness.json").exists() {
        runtime_log(format!("session {label} harness skipped — no harness.json"));
        return Ok(HarnessRunResult::failed(
            format!(
                "no harness.json in {} — agent composition declares no harness runner",
                fs.home_dir
            ),
            false,
        ));
    }
    let harness = read_harness_json(&fs.home_dir)?;
    if let HarnessJson::Service { .. } = harness {
        let file = read_services_json(&fs.home_dir)?
            .ok_or_else(|| RigError::new("harness mode service but services.json missing"))?;
        let service = primary_work_service(&file)
            .ok_or_else(|| RigError::new("no http or acp work service in services.json"))?;
        match &service.work {
            Some(ServiceWork::Acp) => {
                let Some(client) = get_acp_work(&session.id) else {
                    return Ok(HarnessRunResult::failed(
                        format!("no ACP work client for session {}", session.id),
                        false,
                    ));
                };
                let result = client
                    .prompt(&prompt, on_update, Some(service_work_timeout_ms()))
                    .await;
                return Ok(HarnessRunResult {
                    code: result.code,
                    stop_reason: result.stop_reason,
                    output: result.output,
                    updates: Some(result.updates),
                    streamed_updates: result.streamed_updates,
                    ..Default::default()
                });
            }
            Some(ServiceWork::Http { url, .. }) => {
                let turn = turn.filter(|turn| !turn.key.is_empty());
                let body = http_work_body(
                    conversation_id_from_context(Some(&context), &session.id),
                    &prompt,
                    &context,
                    turn.as_ref(),
                );
                runtime_log(format!(
                    "session {label} service work start url={url} promptBytes={}",
                    prompt.len()
                ));
                let progress = turn.map(|turn| turn.progress).unwrap_or_default();
                return Ok(deliver_http_work_in(
                    Some(&session.id),
                    url,
                    body,
                    on_update,
                    progress,
                    None,
                )
                .await);
            }
            None => {
                return Err(RigError::new(
                    "no http or acp work service in services.json",
                ))
            }
        }
    }

    let HarnessJson::Run { run } = harness else {
        unreachable!()
    };
    let command = build_harness_argv(
        &resolve_harness_run(&run, GUEST_HOME),
        Some(&prompt),
        Some(&context),
        &session.id,
    );
    runtime_log(format!(
        "session {label} harness start cmd={} cwd={} root={}",
        summarize_harness_command(&command),
        fs.workdir_host_path,
        fs.root_store_path
    ));
    let context_env = context_env_from_context(Path::new(&fs.home_dir), &context);
    // Layer secrets < token bag < create-time env; file secrets stay files.
    let mut env = crate::session_secrets::session_secret_env(session, Path::new(&fs.home_dir));
    for (key, value) in context_env {
        crate::session_secrets::set_env(&mut env, &key, &value);
    }
    let gitlab_host = env
        .iter()
        .find(|(key, _)| key == "GITLAB_HOST")
        .map(|(_, value)| value.clone());
    crate::session_secrets::set_env(&mut env, "CI_PROJECT_DIR", "/home/agent/workdir");
    if let Some(gitlab_host) = gitlab_host {
        crate::session_secrets::set_env(
            &mut env,
            "CI_API_V4_URL",
            &format!("https://{gitlab_host}/api/v4"),
        );
    }
    let process_id = harness_process_id(&HarnessJson::Run { run: run.clone() }, &command);
    let guard = apply_secret_guard(&ApplySecretGuardOpts {
        session_id: session.id.clone(),
        home_dir: fs.home_dir.clone(),
        layer_root: fs.materialize_path.clone(),
        root_store_path: fs.root_store_path.clone(),
        process_id,
        env,
        raw: false,
    })?;
    let session_ns = guard.session_ns(&session.id);
    let net_session = guard.net_session(&session.id);
    let no_workspace_env = guard.privileged;
    let argv = bwrap_enter_args(&BwrapOpts {
        clear_env: Some(true),
        env: guard.env,
        extra_args: guard.extra_args,
        nix_store: fs.nix_store_mount(),
        session_id: session_ns,
        no_workspace_env,
        net_session,
        new_session: true,
        ..BwrapOpts::for_session(fs, command)
    })?;
    // A home mapping's path is another session's to change: the runtime
    // never resolves it, not even as a working directory.
    let cwd = (!fs.is_home_mapped()).then_some(fs.workdir_host_path.as_str());
    let spawned = default_spawn_harness(&argv, cwd, Some(&session.id), None).await?;
    Ok(HarnessRunResult {
        code: spawned.code,
        stop_reason: if spawned.code == 0 {
            "end_turn"
        } else {
            "error"
        }
        .to_string(),
        output: spawned.output,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_session_env_never_carries_a_runtime_token() {
        let env = |pairs: &[(&str, &str)]| -> std::collections::BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let admin = |value: &str| value == "the-admin-token";
        for refused in [
            env(&[("RIG_RUNTIME_TOKEN", "x")]),
            env(&[("rig_token_operator", "x")]),
            env(&[("KIT_RUNTIME_TOKEN", "x")]),
            env(&[("ANY_NAME", "the-admin-token")]),
        ] {
            assert!(
                refused_session_env(&refused, admin).is_some(),
                "{:?}",
                refused.keys()
            );
        }
        assert_eq!(
            refused_session_env(
                &env(&[("GITLAB_TOKEN", "pat"), ("RIG_RUNTIME_URL", "https://r")]),
                admin
            ),
            None
        );
    }

    #[test]
    fn a_layer_never_hands_a_session_a_provider_or_runtime_secret() {
        // By name, whether or not the agent's own layer has a provider.
        for name in [
            "GITLAB_WEBHOOK_TOKEN",
            "SLACK_SIGNING_SECRET",
            "RIG_TOKEN_X",
            "MY_RUNTIME_TOKEN",
        ] {
            assert!(never_session_secret(name, "v"), "{name}");
        }
        assert!(!never_session_secret("GITLAB_TOKEN", "pat"));
        assert!(!never_session_secret("DEEPSEEK_API_KEY", "sk"));
    }

    #[test]
    fn a_secret_is_found_whole_embedded_or_encoded() {
        use base64::Engine as _;
        let secret = "s3cret/value+with=signs";
        let b64 = base64::engine::general_purpose::STANDARD.encode(secret);
        let url = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
        for value in [
            secret.to_string(),
            format!("  {secret}\n"),
            format!("Bearer {secret}"),
            format!("https://x.test/?token={secret}&a=1"),
            format!("Basic {b64}"),
            format!("x{url}x"),
            "q=s3cret%2Fvalue%2Bwith%3Dsigns".to_string(),
            "q=s3cret%2fvalue%2bwith%3dsigns".to_string(),
        ] {
            assert!(carries_secret(&value, secret), "{value}");
        }
        assert!(!carries_secret("an ordinary value", secret));
        assert!(!carries_secret("", secret));
        // A short secret is matched only whole: inside text it is noise.
        assert!(carries_secret("abc", "abc"));
        assert!(!carries_secret("xabcx", "abc"));
    }

    #[test]
    fn a_stored_env_holding_the_admin_token_is_withheld_at_start() {
        // Unique to this test: the installed secret is process-wide.
        let admin = "adm-withheld-4f1c9e2b7d";
        install_admin_secret(admin);
        let stored: Vec<(String, String)> = [
            ("OLD_TOKEN", admin.to_string()),
            ("AUTH", format!("Bearer {admin}")),
            ("RIG_TOKEN_X", "child".to_string()),
            ("GITLAB_TOKEN", "pat".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(
            withhold_runtime_secrets("s1", stored.clone()),
            [("GITLAB_TOKEN".to_string(), "pat".to_string())]
        );
        // What a start or resume composes: the bag and the create env.
        let mut record = crate::session::SessionRecord::new(
            "s1".into(),
            None,
            "a".into(),
            "nix".into(),
            "t".into(),
        );
        record.env = stored.into_iter().collect();
        record.set_bag(Some(&crate::session::SessionBag {
            jti: "j".into(),
            values: [("BAGGED".to_string(), admin.to_string())].into(),
        }));
        let home = tempfile::tempdir().unwrap();
        let env = crate::session_secrets::session_secret_env(&record, home.path());
        assert_eq!(env, [("GITLAB_TOKEN".to_string(), "pat".to_string())]);
        // The create checks refuse it embedded too.
        let pair: std::collections::BTreeMap<String, String> =
            [("X".to_string(), format!("k={admin}"))].into();
        assert_eq!(refused_session_env(&pair, |_| false).as_deref(), Some("X"));
    }

    use super::*;
    use rig_core::session_wire::SessionWork;

    #[test]
    fn resolves_harness_run_paths() {
        let run = vec!["bash".to_string(), "./harness/opencode/acp.sh".to_string()];
        assert_eq!(
            resolve_harness_run(&run, GUEST_HOME),
            vec!["bash", "/home/agent/harness/opencode/acp.sh"]
        );
    }

    #[test]
    fn builds_argv_and_summarizes() {
        let work = SessionWork {
            prompt: Some("hello".into()),
            context: Some(serde_json::json!({"conversationId": "c1", "projectId": 7})),
            author: None,
        };
        let argv = build_harness_argv(
            &["run".into()],
            work.prompt.as_deref(),
            work.context.as_ref(),
            "fallback",
        );
        assert_eq!(argv[0], "run");
        assert_eq!(&argv[1..3], ["--id", "c1"]);
        assert_eq!(&argv[3..5], ["--message", "hello"]);
        let data_len = serde_json::to_string(work.context.as_ref().unwrap())
            .unwrap()
            .len();
        assert_eq!(
            summarize_harness_command(&argv),
            format!("run --id c1 --message <5 bytes> --data <{data_len} bytes>")
        );
    }

    #[test]
    fn work_result_reads_receipt_and_is_not_transient() {
        let record = serde_json::json!({
            "ok": true,
            "stopReason": "end_turn",
            "output": "done",
            "receipt": {"submissionId": "sub_ik_1", "uid": "incarnation-1"}
        });
        let result = work_result_from_record(200, true, &record);
        assert!(!result.transient);
        assert_eq!(result.receipt.unwrap()["submissionId"], "sub_ik_1");
    }

    #[test]
    fn transport_failure_is_transient() {
        // A transport error is built by `deliver_http_work`; assert the flag it
        // sets is the one the settle path keys off.
        let transport = HarnessRunResult {
            transient: true,
            ..Default::default()
        };
        assert!(transport.transient);
        // A service that answered `ok:false` settled terminally.
        let failed = work_result_from_record(500, false, &serde_json::json!({"ok": false}));
        assert!(!failed.transient);
    }

    #[test]
    fn ndjson_classifies_result_with_receipt_as_the_result() {
        // The flue service echoes the receipt on the settlement line; if that
        // reads as a bare receipt, `read_ndjson_work` drops the whole turn.
        let settlement = serde_json::json!({
            "ok": false,
            "stopReason": "error",
            "output": "[flue] The agent requires a model.",
            "code": 1,
            "receipt": {"submissionId": "sub_1"}
        });
        match classify_ndjson_record(&settlement) {
            NdjsonRecord::Result(record) => {
                assert_eq!(record["output"], "[flue] The agent requires a model.")
            }
            _ => panic!("a settlement that carries a receipt must be the result"),
        }
        // A bare receipt is the early line.
        match classify_ndjson_record(&serde_json::json!({"receipt": {"submissionId": "sub_1"}})) {
            NdjsonRecord::Receipt(value) => assert_eq!(value["submissionId"], "sub_1"),
            _ => panic!("a bare receipt must classify as a receipt"),
        }
        // A streamed update is neither.
        match classify_ndjson_record(
            &serde_json::json!({"update": {"sessionUpdate": "agent_message_chunk"}}),
        ) {
            NdjsonRecord::Update(update, cursor) => {
                assert_eq!(update["sessionUpdate"], "agent_message_chunk");
                assert_eq!(cursor, None);
            }
            _ => panic!("an update frame must classify as an update"),
        }
        // An update frame may carry the service's resume cursor.
        match classify_ndjson_record(&serde_json::json!({
            "update": {"sessionUpdate": "agent_message_chunk"},
            "cursor": {"batch": 7, "index": 2}
        })) {
            NdjsonRecord::Update(_, cursor) => {
                assert_eq!(cursor, Some(serde_json::json!({"batch": 7, "index": 2})))
            }
            _ => panic!("an update frame must classify as an update"),
        }
    }

    #[test]
    fn ndjson_classifies_a_cost_record_as_progress() {
        match classify_ndjson_record(&serde_json::json!({"costUsd": 0.42})) {
            NdjsonRecord::Cost(cost) => assert_eq!(cost, 0.42),
            _ => panic!("a bare costUsd frame must classify as cost"),
        }
        // On the settlement line it is part of the result.
        match classify_ndjson_record(&serde_json::json!({"ok": true, "costUsd": 0.42})) {
            NdjsonRecord::Result(_) => {}
            _ => panic!("a settlement with costUsd must be the result"),
        }
        let failed = work_result_from_record(
            200,
            true,
            &serde_json::json!({
                "ok": false,
                "stopReason": "error",
                "output": "run cost limit reached: $1.02 spent of $1.00",
                "costUsd": 1.02
            }),
        );
        assert_eq!(failed.stop_reason, "error");
        assert!(!failed.transient, "the limit's answer is terminal");
        assert_eq!(failed.cost_usd, Some(1.02));
    }

    #[test]
    fn the_work_body_carries_spent_usd_only_on_a_replay() {
        let context = serde_json::json!({});
        let fresh = TurnDelivery {
            key: "turn-1".into(),
            ..Default::default()
        };
        let body = http_work_body(Some("c1".into()), "go", &context, Some(&fresh));
        assert_eq!(body["idempotencyKey"], "turn-1");
        assert!(body.get("spentUsd").is_none(), "{body}");
        assert!(body.get("context").is_none(), "{body}");

        let replay = TurnDelivery {
            key: "turn-1".into(),
            after: Some(serde_json::json!({"batch": 2})),
            spent_usd: Some(0.75),
            ..Default::default()
        };
        let body = http_work_body(Some("c1".into()), "go", &context, Some(&replay));
        assert_eq!(body["spentUsd"], serde_json::json!(0.75));
        assert_eq!(body["after"], serde_json::json!({"batch": 2}));
        assert_eq!(body["conversationId"], "c1");

        let body = http_work_body(None, "go", &serde_json::json!({"k": 1}), None);
        assert!(body.get("idempotencyKey").is_none(), "{body}");
        assert_eq!(body["context"], serde_json::json!({"k": 1}));
    }

    #[test]
    fn a_streamed_turn_may_stay_silent_for_an_hour() {
        assert_eq!(DEFAULT_SERVICE_WORK_IDLE_TIMEOUT_MS, 3_600_000);
    }

    #[test]
    fn session_secrets_are_empty_without_a_manifest() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(session_secrets_for_root(&dir, "a", vec![]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_layer_cannot_point_its_secrets_outside_itself() {
        let dir = tempfile::tempdir().unwrap();
        let layer = dir.path().join("layer");
        std::fs::create_dir_all(layer.join("secrets")).unwrap();
        std::fs::write(
            layer.join("secretspec.toml"),
            "[project]\nname = \"x\"\nrevision = \"1.0\"\nextends = [\"./secrets/a.toml\"]\n[profiles.default]\nA = { description = \"a\", required = false }\n",
        )
        .unwrap();
        std::fs::write(
            layer.join("secrets/a.toml"),
            "[project]\nname = \"a\"\nrevision = \"1.0\"\n[profiles.default]\nB = { description = \"b\", required = false }\n",
        )
        .unwrap();
        std::fs::write(layer.join(".env"), "A=from-layer\nB=from-extends\n").unwrap();
        let copy = LayerManifests::copy(&layer).unwrap().unwrap();
        assert!(copy.dir.join("secrets/a.toml").is_file());
        assert_eq!(
            std::fs::read_to_string(copy.dir.join(".env")).unwrap(),
            "A=from-layer\nB=from-extends\n"
        );
        let copied = copy.dir.clone();
        drop(copy);
        assert!(!copied.exists());

        // A `.env` that links to a root-readable file is refused, not read.
        let secret = dir.path().join("service-account-token");
        std::fs::write(&secret, "A=stolen\n").unwrap();
        std::fs::remove_file(layer.join(".env")).unwrap();
        std::os::unix::fs::symlink(&secret, layer.join(".env")).unwrap();
        assert!(LayerManifests::copy(&layer).is_err());
        assert!(session_secrets_for_root(&layer, "a", vec![]).is_empty());

        // So is a linked manifest and an extends that climbs out.
        std::fs::remove_file(layer.join(".env")).unwrap();
        std::fs::write(
            layer.join("secrets/a.toml"),
            "[project]\nname = \"a\"\nextends = [\"../../outside.toml\"]\n",
        )
        .unwrap();
        let err = LayerManifests::copy(&layer).err().unwrap();
        assert!(err.message.contains("leaves the layer"), "{}", err.message);
        std::fs::remove_file(layer.join("secretspec.toml")).unwrap();
        std::os::unix::fs::symlink(&secret, layer.join("secretspec.toml")).unwrap();
        assert!(LayerManifests::copy(&layer).is_err());
        assert_eq!(
            within_layer(Path::new("a/../b/./c")),
            Some(PathBuf::from("b/c"))
        );
        assert_eq!(within_layer(Path::new("/etc/x")), None);
    }

    #[test]
    fn context_env_uses_the_declared_map_only() {
        let dir = std::env::temp_dir().join(format!("rig-ctx-env-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("runtime.json"),
            r#"{"contextEnv":{"CI_PROJECT_ID":"projectId","CI_PROJECT_PATH":"projectPath","OPTIONAL":"meta.flag"}}"#,
        )
        .unwrap();
        let context =
            serde_json::json!({"projectId": 7, "projectPath": "g/p", "meta": {"flag": true}});
        let env = context_env_from_context(&dir, &context);
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert_eq!(get("CI_PROJECT_ID"), Some("7".to_string()));
        assert_eq!(get("CI_PROJECT_PATH"), Some("g/p".to_string()));
        assert_eq!(get("OPTIONAL"), Some("true".to_string()));
        // Undeclared context keys never become env.
        assert_eq!(get("CI_MERGE_REQUEST_IID"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Write one NDJSON frame with its own chunk framing.
    fn write_frame(socket: &mut std::net::TcpStream, value: Value) {
        use std::io::Write;
        let body = format!("{value}\n");
        let _ = socket.write_all(format!("{:x}\r\n", body.len()).as_bytes());
        let _ = socket.write_all(body.as_bytes());
        let _ = socket.write_all(b"\r\n");
        let _ = socket.flush();
    }

    /// Answer one POST with a chunked `application/x-ndjson` body, then let
    /// `script` write the frames. Returns the port it bound.
    fn ndjson_stub<F>(script: F) -> u16
    where
        F: FnOnce(&mut std::net::TcpStream) + Send + 'static,
    {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub service");
        let port = listener.local_addr().expect("stub address").port();
        std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request);
            // Headers before the work starts, as the Flue service does, so the
            // start budget is spent on the answer and never on the turn.
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ntransfer-encoding: chunked\r\n\r\n";
            let _ = socket.write_all(head.as_bytes());
            script(&mut socket);
        });
        port
    }

    fn settlement() -> Value {
        serde_json::json!({"ok": true, "stopReason": "end_turn", "output": "settled"})
    }

    #[tokio::test]
    async fn a_broken_stream_keeps_the_cursor_of_the_last_update_it_recorded() {
        let port = ndjson_stub(|socket| {
            write_frame(socket, json!({"receipt": {"submissionId": "sub_ik_1"}}));
            for batch in 1..=2 {
                write_frame(
                    socket,
                    json!({
                        "update": {"sessionUpdate": "agent_message_chunk", "n": batch},
                        "cursor": {"batch": batch, "index": 0}
                    }),
                );
            }
            // A usage frame carries no cursor and must not reset it.
            write_frame(socket, json!({"update": {"sessionUpdate": "usage_update"}}));
        });
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let on_update: UpdateCallback = {
            let seen = seen.clone();
            Arc::new(move |update: &Value| {
                seen.lock().unwrap().push(format!("update {}", update["n"]));
            })
        };
        let on_cursor: CursorCallback = {
            let seen = seen.clone();
            Arc::new(move |cursor: &Value| {
                seen.lock()
                    .unwrap()
                    .push(format!("cursor {}", cursor["batch"]));
            })
        };
        let result = deliver_http_work(
            &format!("http://127.0.0.1:{port}/v1/prompt"),
            json!({"prompt": "hi"}),
            Some(on_update),
            WorkProgress {
                on_cursor: Some(on_cursor),
                on_cost: None,
            },
            Some(WorkTimeouts {
                start_ms: 5_000,
                idle_ms: 5_000,
            }),
        )
        .await;
        assert!(result.transient, "{}", result.output);
        assert_eq!(result.cursor, Some(json!({"batch": 2, "index": 0})));
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "update 1",
                "cursor 1",
                "update 2",
                "cursor 2",
                "update null"
            ],
            "a cursor is reported only after its update was recorded"
        );
    }

    #[tokio::test]
    async fn cost_records_reach_their_callback_and_never_the_transcript() {
        let port = ndjson_stub(|socket| {
            write_frame(socket, json!({"receipt": {"submissionId": "sub_ik_1"}}));
            write_frame(socket, json!({"costUsd": 0.25}));
            write_frame(
                socket,
                json!({"update": {"sessionUpdate": "agent_message_chunk", "n": 1}}),
            );
            write_frame(socket, json!({"costUsd": 0.5}));
        });
        let updates = Arc::new(Mutex::new(Vec::<Value>::new()));
        let costs = Arc::new(Mutex::new(Vec::<f64>::new()));
        let on_update: UpdateCallback = {
            let updates = updates.clone();
            Arc::new(move |update: &Value| updates.lock().unwrap().push(update.clone()))
        };
        let on_cost: CostCallback = {
            let costs = costs.clone();
            Arc::new(move |cost: f64| costs.lock().unwrap().push(cost))
        };
        let result = deliver_http_work(
            &format!("http://127.0.0.1:{port}/v1/prompt"),
            json!({"prompt": "hi"}),
            Some(on_update),
            WorkProgress {
                on_cursor: None,
                on_cost: Some(on_cost),
            },
            Some(WorkTimeouts {
                start_ms: 5_000,
                idle_ms: 5_000,
            }),
        )
        .await;
        // The stream broke before a settlement: the last cost rides on the
        // transient result, so the pending turn keeps it.
        assert!(result.transient, "{}", result.output);
        assert_eq!(result.cost_usd, Some(0.5));
        assert_eq!(*costs.lock().unwrap(), [0.25, 0.5]);
        assert_eq!(updates.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_streaming_turn_outlives_the_start_budget() {
        // 20 frames, 40ms apart: ~800ms of streaming against a 300ms start
        // budget. While `ClientBuilder::timeout` was one deadline over the
        // whole body this turn was cut at 300ms and read as an unreadable
        // body; only silence may fail it now.
        let port = ndjson_stub(|socket| {
            for index in 0..20 {
                std::thread::sleep(Duration::from_millis(40));
                write_frame(
                    socket,
                    json!({"update": {"sessionUpdate": "agent_message_chunk", "n": index}}),
                );
            }
            write_frame(socket, settlement());
            let _ = std::io::Write::write_all(socket, b"0\r\n\r\n");
        });
        let result = deliver_http_work(
            &format!("http://127.0.0.1:{port}/v1/prompt"),
            json!({"prompt": "hi"}),
            None,
            WorkProgress::default(),
            Some(WorkTimeouts {
                start_ms: 300,
                idle_ms: 1_500,
            }),
        )
        .await;
        assert_eq!(result.stop_reason, "end_turn", "{}", result.output);
        assert_eq!(result.code, 0);
        assert_eq!(result.output, "settled");
        assert!(!result.transient);
        assert_eq!(result.updates.map(|updates| updates.len()), Some(20));
    }

    #[tokio::test]
    async fn a_silent_stream_fails_with_the_stall_and_its_chunk_count() {
        let port = ndjson_stub(|socket| {
            write_frame(
                socket,
                json!({"update": {"sessionUpdate": "agent_message_chunk"}}),
            );
            std::thread::sleep(Duration::from_millis(1_500));
        });
        let result = deliver_http_work(
            &format!("http://127.0.0.1:{port}/v1/prompt"),
            json!({"prompt": "hi"}),
            None,
            WorkProgress::default(),
            Some(WorkTimeouts {
                start_ms: 5_000,
                idle_ms: 400,
            }),
        )
        .await;
        assert_eq!(result.stop_reason, "error");
        assert!(
            result.transient,
            "a stall keeps the pending turn for replay"
        );
        assert!(result.output.contains("stalled"), "{}", result.output);
        assert!(
            result.output.contains("no frame for 400ms"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("after 1 chunk(s)"),
            "{}",
            result.output
        );
    }

    #[tokio::test]
    async fn a_broken_stream_reports_its_cause() {
        // A receipt, then the socket dies without the terminating chunk.
        let port = ndjson_stub(|socket| {
            write_frame(socket, json!({"receipt": {"submissionId": "sub_ik_1"}}));
        });
        let result = deliver_http_work(
            &format!("http://127.0.0.1:{port}/v1/prompt"),
            json!({"prompt": "hi"}),
            None,
            WorkProgress::default(),
            Some(WorkTimeouts {
                start_ms: 5_000,
                idle_ms: 5_000,
            }),
        )
        .await;
        assert_eq!(result.stop_reason, "error");
        assert!(result.transient);
        assert_eq!(result.receipt.unwrap()["submissionId"], "sub_ik_1");
        assert!(result.output.contains("stream broke"), "{}", result.output);
        assert!(
            !result.output.contains("unreadable"),
            "the old wording hid whether this was a deadline: {}",
            result.output
        );
        let (_, cause) = result
            .output
            .rsplit_once(": ")
            .expect("the transport error is kept in the message");
        assert!(!cause.trim().is_empty(), "{}", result.output);
    }
}
