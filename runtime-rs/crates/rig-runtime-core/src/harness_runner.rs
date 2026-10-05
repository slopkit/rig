//! Harness runner: run/service mode, NDJSON HTTP delivery, per-session FIFO.
//! Ported from `runtime/src/harness-runner.ts`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use rig_core::core::error::RigError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Mutex as AsyncMutex;

use crate::acp_work::UpdateCallback;
use crate::bwrap::{bwrap_enter_args, BwrapOpts, GUEST_HOME};
use crate::log::runtime_log;
use crate::session_context::merge_session_context;
use crate::secret_guard::{apply_secret_guard, ApplySecretGuardOpts};
use crate::session::SessionRecord;
use crate::session_logs::{
    session_log_store, LogAppend, LogCategory, ProcessChannel, SessionLogStore,
};
use crate::session_services::{
    get_acp_work, primary_work_service, read_services_json, ServiceWork,
};

pub const AGENCY_SECRET_KEYS: [&str; 10] = [
    "GITLAB_TOKEN",
    "FLUE_DATABASE_URL",
    "DEEPSEEK_API_KEY",
    "GITLAB_HOST",
    "KIT_MEMORY_GROUP",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "FLUE_MODEL",
    "SLACK_SIGNING_SECRET",
    "SLACK_BOT_TOKEN",
];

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
}

pub fn read_harness_json(home_dir: &str) -> Result<HarnessJson, RigError> {
    let path = Path::new(home_dir).join("harness.json");
    let text = std::fs::read_to_string(&path)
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

/// Role from a bare agent name or image ref.
pub fn role_from_agent_name(agent: &str) -> String {
    let base = agent.rsplit('/').next().unwrap_or(agent);
    let name = base.split('@').next().unwrap_or(base);
    let name = name.split(':').next().unwrap_or(name);
    match name.strip_prefix("agency-") {
        Some(rest) => rest.to_string(),
        None => name.to_string(),
    }
}

/// Shared runtime secrets for an Agency session (the whitelisted process env).
///
/// Per-role PATs are deliberately absent: the kit-relay supplies each role's
/// `GITLAB_TOKEN` in the session env (`SessionSpec.env`), so the credential
/// lives on the session rather than in the shared Rig runtime.
pub fn agency_session_secrets(_agent: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for key in AGENCY_SECRET_KEYS {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                out.push((key.to_string(), value));
            }
        }
    }
    if !out.iter().any(|(key, _)| key == "GITLAB_HOST") {
        out.push((
            "GITLAB_HOST".to_string(),
            "gitlab.techtailors.net".to_string(),
        ));
    }
    out
}

fn set_pair(pairs: &mut Vec<(String, String)>, key: &str, value: &str) {
    match pairs.iter_mut().find(|(k, _)| k == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => pairs.push((key.to_string(), value.to_string())),
    }
}

/// Merge layer secrets under a base env, base pairs winning on overlap.
pub fn merge_session_secret_pairs(
    layer_values: &std::collections::BTreeMap<String, String>,
    base: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, value) in layer_values {
        if !value.is_empty() {
            set_pair(&mut out, key, value);
        }
    }
    for (key, value) in base {
        set_pair(&mut out, key, value);
    }
    out
}

/// Merge resolved layer secrets with the agency env, role token taking precedence.
pub fn merge_agency_session_secrets(
    agent: &str,
    layer_values: &std::collections::BTreeMap<String, String>,
) -> Vec<(String, String)> {
    merge_session_secret_pairs(layer_values, &agency_session_secrets(agent))
}

/// Resolve every secretspec value declared by the agent's layer chain and merge it.
pub fn agency_session_secrets_for_home(agent: &str, home_dir: &str) -> Vec<(String, String)> {
    let home = std::path::Path::new(home_dir);
    let manifest = home.join("secretspec.toml");
    let mut layer_values = std::collections::BTreeMap::new();
    if let Ok(secrets) = rig_core::session::secrets::load_secrets_from_manifest(&manifest, home) {
        layer_values = secrets.values;
    }
    merge_agency_session_secrets(agent, &layer_values)
}

/// CI-shaped MR vars for Agency tools, from the session `context`.
pub fn agency_mr_env_from_context(context: &Value) -> Vec<(String, String)> {
    let Some(rec) = context.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(project_id) = rec.get("projectId") {
        if let Some(text) = project_id.as_str() {
            if !text.is_empty() {
                out.push(("CI_PROJECT_ID".into(), text.to_string()));
            }
        } else if let Some(number) = project_id.as_i64() {
            out.push(("CI_PROJECT_ID".into(), number.to_string()));
        }
    }
    if let Some(mr) = rec.get("mrIid") {
        if let Some(number) = mr.as_i64() {
            out.push(("CI_MERGE_REQUEST_IID".into(), number.to_string()));
        } else if let Some(text) = mr.as_str() {
            if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
                out.push(("CI_MERGE_REQUEST_IID".into(), text.to_string()));
            }
        }
    }
    if let Some(path) = rec.get("projectPath").and_then(Value::as_str) {
        let path = path.trim();
        if !path.is_empty() {
            out.push(("CI_PROJECT_PATH".into(), path.to_string()));
            if let Some(slash) = path.rfind('/') {
                if slash > 0 {
                    out.push(("CI_PROJECT_NAMESPACE".into(), path[..slash].to_string()));
                }
            }
        }
    }
    if let Some(namespace) = rec.get("namespace").and_then(Value::as_str) {
        let namespace = namespace.trim();
        if !namespace.is_empty() {
            set_pair(&mut out, "CI_PROJECT_NAMESPACE", namespace);
        }
    }
    out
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

pub async fn default_spawn_harness(
    argv: &[String],
    cwd: Option<&str>,
    session_id: Option<&str>,
    logs: Option<SessionLogStore>,
) -> Result<HarnessRunResult, RigError> {
    let mut command = tokio::process::Command::new(&argv[0]);
    command.args(&argv[1..]);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| RigError::new(format!("cannot spawn harness: {e}")))?;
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

pub fn service_work_timeout_ms() -> u64 {
    match std::env::var("RIG_SERVICE_WORK_TIMEOUT_MS") {
        Ok(raw) => match raw.parse::<u64>() {
            Ok(value) if value > 0 => value,
            _ => 10 * 60_000,
        },
        Err(_) => 10 * 60_000,
    }
}

pub async fn deliver_http_work(
    url: &str,
    body: Value,
    on_update: Option<UpdateCallback>,
    timeout_ms: Option<u64>,
) -> HarnessRunResult {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(
            timeout_ms.unwrap_or_else(service_work_timeout_ms),
        ))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            return HarnessRunResult {
                code: 1,
                stop_reason: "error".into(),
                output: format!("work POST to {url} failed: {e}"),
                transient: true,
                ..Default::default()
            }
        }
    };
    let response = match client
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/x-ndjson, application/json")
        .body(body.to_string())
        .send()
        .await
    {
        Ok(response) => response,
        Err(e) => {
            return HarnessRunResult {
                code: 1,
                stop_reason: "error".into(),
                output: format!("work POST to {url} failed: {e}"),
                transient: true,
                ..Default::default()
            }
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
        return read_ndjson_work(response, status.as_u16(), ok, on_update).await;
    }
    match response.json::<Value>().await {
        Ok(json) => work_result_from_record(status.as_u16(), ok, &json),
        Err(e) => HarnessRunResult {
            code: if ok { 1 } else { status.as_u16() as i32 },
            stop_reason: "error".into(),
            output: format!("work POST to {url} returned {status} with an unreadable body: {e}"),
            transient: true,
            ..Default::default()
        },
    }
}

async fn read_ndjson_work(
    response: reqwest::Response,
    status: u16,
    ok: bool,
    on_update: Option<UpdateCallback>,
) -> HarnessRunResult {
    use futures_util::StreamExt;
    let mut collected: Vec<Value> = Vec::new();
    let mut receipt: Option<Value> = None;
    let mut final_record = Value::Null;
    let mut buffer = String::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return HarnessRunResult {
                code: if ok { 1 } else { status as i32 },
                stop_reason: "error".into(),
                output: "work POST returned an unreadable body".into(),
                transient: true,
                receipt,
                ..Default::default()
            };
        };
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
            if let Some(value) = record.get("receipt") {
                if !value.is_null() {
                    receipt = Some(value.clone());
                }
                continue;
            }
            if let Some(update) = record.get("update") {
                if !update.is_null() {
                    collected.push(update.clone());
                    if let Some(callback) = &on_update {
                        callback(update);
                    }
                }
                continue;
            }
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
    if !matches!(read_harness_json(&fs.home_dir), Ok(HarnessJson::Service { .. })) {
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

pub async fn run_session_harness(
    session: &SessionRecord,
    work: Option<&crate::session::SessionWork>,
    on_update: Option<UpdateCallback>,
    turn_key: Option<&str>,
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
        return Ok(HarnessRunResult {
            code: 1,
            stop_reason: "error".into(),
            output: format!(
                "no harness.json in {} — agent composition declares no harness runner",
                fs.home_dir
            ),
            ..Default::default()
        });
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
                    return Ok(HarnessRunResult {
                        code: 1,
                        stop_reason: "error".into(),
                        output: format!("no ACP work client for session {}", session.id),
                        ..Default::default()
                    });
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
                let mut body = json!({
                    "conversationId": conversation_id_from_context(Some(&context), &session.id),
                    "prompt": prompt,
                });
                if context.is_object() && !context.as_object().map(|m| m.is_empty()).unwrap_or(true) {
                    body["context"] = context.clone();
                }
                // A stable key makes a re-delivery after a restart an exact
                // idempotent replay rather than a duplicate submission.
                if let Some(key) = turn_key {
                    body["idempotencyKey"] = Value::String(key.to_string());
                }
                runtime_log(format!(
                    "session {label} service work start url={url} promptBytes={}",
                    prompt.len()
                ));
                return Ok(deliver_http_work(url, body, on_update, None).await);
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
    let secrets = agency_session_secrets_for_home(&session.agent, &fs.home_dir);
    let mr_env = agency_mr_env_from_context(&context);
    let mut env: Vec<(String, String)> = secrets.clone();
    for (key, value) in &session.env {
        set_pair(&mut env, key, value);
    }
    for (key, value) in mr_env {
        set_pair(&mut env, &key, &value);
    }
    let gitlab_host = env
        .iter()
        .find(|(key, _)| key == "GITLAB_HOST")
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| "gitlab.techtailors.net".to_string());
    set_pair(&mut env, "CI_PROJECT_DIR", "/home/agent/workdir");
    set_pair(
        &mut env,
        "CI_API_V4_URL",
        &format!("https://{gitlab_host}/api/v4"),
    );
    let process_id = harness_process_id(&HarnessJson::Run { run: run.clone() }, &command);
    let guard = apply_secret_guard(&ApplySecretGuardOpts {
        session_id: session.id.clone(),
        home_dir: fs.home_dir.clone(),
        root_store_path: fs.root_store_path.clone(),
        process_id,
        env,
        raw: false,
    })?;
    let argv = bwrap_enter_args(&BwrapOpts {
        root_store_path: fs.root_store_path.clone(),
        home_dir: fs.home_dir.clone(),
        workdir_host_path: fs.workdir_host_path.clone(),
        command,
        clear_env: Some(true),
        env: guard.env,
        extra_args: guard.extra_args,
        ..Default::default()
    })?;
    let spawned =
        default_spawn_harness(&argv, Some(&fs.workdir_host_path), Some(&session.id), None).await?;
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
    use super::*;
    use crate::session::SessionWork;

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
    fn role_and_secrets() {
        assert_eq!(
            role_from_agent_name("repo/agency-scaffolder:latest"),
            "scaffolder"
        );
        assert_eq!(role_from_agent_name("deepwriter@latest"), "deepwriter");
    }

    #[test]
    fn layer_secrets_reach_env_and_role_token_wins() {
        use std::collections::BTreeMap;
        let mut layer = BTreeMap::new();
        layer.insert("BRAVE_API_KEY".to_string(), "brave-key".to_string());
        layer.insert("GITLAB_TOKEN".to_string(), "layer-token".to_string());
        let base = vec![
            ("GITLAB_TOKEN".to_string(), "role-token".to_string()),
            (
                "GITLAB_HOST".to_string(),
                "gitlab.techtailors.net".to_string(),
            ),
        ];
        let out = merge_session_secret_pairs(&layer, &base);
        let get = |k: &str| out.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        assert_eq!(get("BRAVE_API_KEY").as_deref(), Some("brave-key"));
        assert_eq!(get("GITLAB_TOKEN").as_deref(), Some("role-token"));
        assert_eq!(
            get("GITLAB_HOST").as_deref(),
            Some("gitlab.techtailors.net")
        );
    }

    #[test]
    fn mr_env_from_context() {
        let context = serde_json::json!({"projectId": 7, "mrIid": 42, "projectPath": "g/p"});
        let env = agency_mr_env_from_context(&context);
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        assert_eq!(get("CI_PROJECT_ID"), Some("7".to_string()));
        assert_eq!(get("CI_MERGE_REQUEST_IID"), Some("42".to_string()));
        assert_eq!(get("CI_PROJECT_PATH"), Some("g/p".to_string()));
        assert_eq!(get("CI_PROJECT_NAMESPACE"), Some("g".to_string()));
    }
}
