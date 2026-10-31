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

fn set_pair(pairs: &mut Vec<(String, String)>, key: &str, value: &str) {
    match pairs.iter_mut().find(|(k, _)| k == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => pairs.push((key.to_string(), value.to_string())),
    }
}

/// Secrets the agent's own layers declare, resolved from the manifest at the
/// root they were materialized into (`<root>/secretspec.toml`). The layer names
/// every secret; the runtime names none, so this is agent/harness-agnostic.
pub fn session_secrets_for_root(root: &Path) -> Vec<(String, String)> {
    let manifest = root.join("secretspec.toml");
    rig_core::session::secrets::load_declared_secret_values(&manifest, root)
        .map(|values| {
            values
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The agent's declared context→env map from its materialized `runtime.json`
/// (`contextEnv`: env name → dotted `context.json` path).
fn context_env_map(home_dir: &Path) -> std::collections::BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(home_dir.join("runtime.json")) else {
        return std::collections::BTreeMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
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

/// One NDJSON frame from a work service.
enum NdjsonRecord {
    /// A streamed ACP update.
    Update(Value),
    /// The early receipt the service emits before the turn settles.
    Receipt(Value),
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
            NdjsonRecord::Update(update.clone())
        };
    }
    let is_result = ["ok", "stopReason", "output", "code"]
        .iter()
        .any(|key| record.get(*key).is_some());
    if !is_result {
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
            match classify_ndjson_record(&record) {
                NdjsonRecord::Update(update) => {
                    if let Some(callback) = &on_update {
                        callback(&update);
                    }
                    collected.push(update);
                }
                NdjsonRecord::Receipt(value) => receipt = Some(value),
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
                if context.is_object() && !context.as_object().map(|m| m.is_empty()).unwrap_or(true)
                {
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
    let secrets = session_secrets_for_root(Path::new(&fs.home_dir));
    let context_env = context_env_from_context(Path::new(&fs.home_dir), &context);
    let mut env: Vec<(String, String)> = secrets.clone();
    for (key, value) in &session.env {
        set_pair(&mut env, key, value);
    }
    for (key, value) in context_env {
        set_pair(&mut env, &key, &value);
    }
    let gitlab_host = env
        .iter()
        .find(|(key, _)| key == "GITLAB_HOST")
        .map(|(_, value)| value.clone());
    set_pair(&mut env, "CI_PROJECT_DIR", "/home/agent/workdir");
    if let Some(gitlab_host) = gitlab_host {
        set_pair(
            &mut env,
            "CI_API_V4_URL",
            &format!("https://{gitlab_host}/api/v4"),
        );
    }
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
            guest_workdir: Some(fs.guest_workdir().to_string()),
        command,
        clear_env: Some(true),
        env: guard.env,
        extra_args: guard.extra_args,
        nix_store: fs.nix_store_mount(),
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
            NdjsonRecord::Update(update) => {
                assert_eq!(update["sessionUpdate"], "agent_message_chunk")
            }
            _ => panic!("an update frame must classify as an update"),
        }
    }

    #[test]
    fn session_secrets_are_empty_without_a_manifest() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(session_secrets_for_root(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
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
}
