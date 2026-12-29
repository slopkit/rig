//! Session services: long-lived agent processes in the session root.
//!
//! Ported from `runtime/src/session-services.ts`. Each session rebinds the
//! layer's default loopback port, spawns the service under bwrap, waits for
//! `ready.tcp`, and — for `work.kind = "acp"` — connects the ACP work client.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use rig_core::core::error::RigError;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::Mutex as AsyncMutex;

use crate::acp_work::{connect_acp_work, AcpWorkClient};
use crate::bwrap::{bwrap_enter_args, format_bwrap_spawn_hint, sandbox_command, BwrapOpts};
use crate::log::runtime_log;
use crate::secret_guard::{apply_secret_guard, ApplySecretGuardOpts};
use crate::session::SessionRecord;
use crate::session_logs::{
    session_log_store, LogAppend, LogCategory, ProcessChannel, SessionLogStore,
};
use crate::tty::session_identity_env;
use crate::turn_watch::TurnWatch;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ServiceWork {
    Http {
        url: String,
        /// The service accepts a caller `idempotencyKey` and re-attaches to an
        /// already-admitted submission (`read`), so the runtime may persist and
        /// replay an interrupted turn. Absent in older images: no replay.
        #[serde(default)]
        replay: bool,
    },
    Acp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyTcp {
    pub tcp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionService {
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<ReadyTcp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<ServiceWork>,
    /// The service is told about the session's turns ([`crate::turn_watch`]).
    /// It helps the agent's process and is none itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<TurnWatch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServicesFile {
    pub services: BTreeMap<String, SessionService>,
}

/// The processes of a session's services.
#[derive(Default)]
struct ServicePids {
    agent: HashSet<u32>,
    /// Services that only watch turns.
    watching: HashSet<u32>,
    /// The session has no other services.
    only_watching: bool,
}

impl ServicePids {
    fn all(&self) -> impl Iterator<Item = u32> + '_ {
        self.agent.iter().chain(&self.watching).copied()
    }
}

fn pids() -> &'static Mutex<HashMap<String, ServicePids>> {
    static PIDS: OnceLock<Mutex<HashMap<String, ServicePids>>> = OnceLock::new();
    PIDS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The process ended, and `child` is reaped.
fn forget_pid_when_done(session_id: &str, pid: u32, mut child: tokio::process::Child) {
    let session_id = session_id.to_string();
    tokio::spawn(async move {
        let _ = child.wait().await;
        if let Some(set) = pids().lock().expect("service pids").get_mut(&session_id) {
            set.agent.remove(&pid);
            set.watching.remove(&pid);
        }
    });
}

/// Every tracked service pid across sessions, for a graceful shutdown drain.
pub fn tracked_pids() -> Vec<u32> {
    pids()
        .lock()
        .expect("service pids")
        .values()
        .flat_map(ServicePids::all)
        .collect()
}

fn stdins() -> &'static Mutex<HashMap<String, Arc<AsyncMutex<ChildStdin>>>> {
    static STDINS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<ChildStdin>>>>> = OnceLock::new();
    STDINS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn acp_works() -> &'static Mutex<HashMap<String, AcpWorkClient>> {
    static ACP: OnceLock<Mutex<HashMap<String, AcpWorkClient>>> = OnceLock::new();
    ACP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn get_acp_work(session_id: &str) -> Option<AcpWorkClient> {
    acp_works()
        .lock()
        .expect("acp work")
        .get(session_id)
        .cloned()
}

pub fn register_acp_work(session_id: &str, client: AcpWorkClient) {
    acp_works()
        .lock()
        .expect("acp work")
        .insert(session_id.to_string(), client);
}

pub fn unregister_acp_work(session_id: &str) {
    acp_works().lock().expect("acp work").remove(session_id);
}

/// Ask the session's ACP harness to stop its active turn, when one is
/// connected. No-op otherwise.
pub fn cancel_acp_work(session_id: &str) {
    if let Some(client) = get_acp_work(session_id) {
        client.cancel();
    }
}

/// Whether the session's agent runs. A service that only watches turns does not
/// count beside others: when the harness died, the next prompt has to start it
/// again.
pub fn session_has_agent_process(session_id: &str) -> bool {
    pids()
        .lock()
        .expect("service pids")
        .get(session_id)
        .is_some_and(|set| !set.agent.is_empty() || (set.only_watching && !set.watching.is_empty()))
}

pub async fn write_agent_stdin(session_id: &str, data: &[u8]) -> bool {
    let stdin = stdins()
        .lock()
        .expect("service stdins")
        .get(session_id)
        .cloned();
    let Some(stdin) = stdin else {
        return false;
    };
    let mut guard = stdin.lock().await;
    guard.write_all(data).await.is_ok()
}

pub fn read_services_json(home_dir: &str) -> Result<Option<ServicesFile>, RigError> {
    let Ok(text) = crate::beneath::read_home_text(Path::new(home_dir), "services.json") else {
        return Ok(None);
    };
    let parsed: ServicesFile =
        serde_json::from_str(&text).map_err(|e| RigError::new(format!("services.json: {e}")))?;
    Ok(Some(parsed))
}

/// The agent's materialized `runtime.json`, or `None` when the session has
/// none or it is not valid JSON.
pub(crate) fn read_runtime_json(home_dir: &Path) -> Option<serde_json::Value> {
    let text = crate::beneath::read_home_text(home_dir, "runtime.json").ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_services_json(home_dir: &str, file: &ServicesFile) -> Result<(), RigError> {
    write_home_json(home_dir, "services.json", file)
}

/// File the runtime keeps in the session home with the ACP conversation its
/// work service created.
pub const ACP_SESSION_FILE: &str = "acp-session.json";

/// The ACP conversation a session's work service created.
///
/// Persisted in the session *home*, not the process: the home outlives a stop,
/// a crash and a redeploy, so a restarted harness can `session/load` this id and
/// continue the agent's conversation instead of starting a new one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpSessionFile {
    /// Work service that created the conversation.
    pub service: String,
    /// ACP session id the harness answered with.
    pub session_id: String,
}

pub fn read_acp_session(home_dir: &str) -> Option<AcpSessionFile> {
    let text = crate::beneath::read_home_text(Path::new(home_dir), ACP_SESSION_FILE).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_acp_session(home_dir: &str, file: &AcpSessionFile) -> Result<(), RigError> {
    write_home_json(home_dir, ACP_SESSION_FILE, file)
}

/// Write `value` as pretty JSON plus a newline to `name` in the session home.
fn write_home_json<T: Serialize>(home_dir: &str, name: &str, value: &T) -> Result<(), RigError> {
    let json =
        serde_json::to_string_pretty(value).map_err(|e| RigError::new(format!("{name}: {e}")))?;
    write_home_file(home_dir, name, format!("{json}\n").as_bytes())
}

/// Replace `name` in the session home by descriptor: never through a link the
/// session planted there.
fn write_home_file(home_dir: &str, name: &str, bytes: &[u8]) -> Result<(), RigError> {
    crate::beneath::Root::open(Path::new(home_dir))
        .and_then(|home| home.write_file(Path::new(name), bytes, 0o644))
        .map_err(|e| RigError::new(format!("{name}: {e}")))
}

pub fn primary_work_service(services: &ServicesFile) -> Option<&SessionService> {
    services
        .services
        .values()
        .find(|service| service.work.is_some())
}

/// Listen address a service declares, as `host:port`.
pub fn service_address(service: &SessionService) -> Option<String> {
    if let Some(ready) = &service.ready {
        return Some(ready.tcp.clone());
    }
    if let Some(ServiceWork::Http { url, .. }) = &service.work {
        if let Ok(parsed) = url::Url::parse(url) {
            let port = parsed.port().map(|p| p.to_string()).unwrap_or_else(|| {
                (if parsed.scheme() == "https" {
                    "443"
                } else {
                    "80"
                })
                .to_string()
            });
            let host = parsed.host_str().unwrap_or("127.0.0.1");
            return Some(format!("{host}:{port}"));
        }
    }
    None
}

/// Bind a free loopback TCP port.
pub fn allocate_ephemeral_port(host: &str) -> Result<u16, RigError> {
    let listener = std::net::TcpListener::bind((host, 0))
        .map_err(|e| RigError::new(format!("cannot allocate a port on {host}: {e}")))?;
    Ok(listener
        .local_addr()
        .map_err(|e| RigError::new(format!("cannot read bound port: {e}")))?
        .port())
}

/// Move the service's `ready` and `work` to `port`. Env is `rebind_services`'s:
/// it rewrites every service's references in one pass.
fn rebind_service(service: &SessionService, port: u16) -> SessionService {
    let Some(declared) = service_address(service) else {
        return service.clone();
    };
    let host = declared
        .rsplit_once(':')
        .map(|(host, _)| host.to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let bound = format!("{host}:{port}");
    if bound == declared {
        return service.clone();
    }
    let mut out = service.clone();
    if let Some(ready) = &service.ready {
        out.ready = Some(ReadyTcp {
            tcp: bound.clone(),
            timeout_ms: ready.timeout_ms,
        });
    }
    if let Some(ServiceWork::Http { url, replay }) = &service.work {
        out.work = Some(ServiceWork::Http {
            url: with_port(url, port),
            replay: *replay,
        });
    }
    out
}

/// Rebind every service in `ports` to its port, and point every service's env
/// at the bound address of every rebound service it names by declared
/// address: layers wire services to each other through env
/// (`MEM_MCP_URL=http://127.0.0.1:7341/mcp`), and the declared port is not
/// the one a session gets. One pass, so swapped ports are not replaced twice.
pub fn rebind_services(
    declared: &ServicesFile,
    ports: &BTreeMap<String, u16>,
) -> Result<ServicesFile, RigError> {
    let mut owners: BTreeMap<String, &str> = BTreeMap::new();
    let mut addresses: Vec<(String, String)> = Vec::new();
    for (name, service) in &declared.services {
        let (Some(address), Some(port)) = (service_address(service), ports.get(name)) else {
            continue;
        };
        if !is_host_port(&address) {
            return Err(RigError::new(format!(
                "services.json: {name} listens on {address:?}, which is not host:port"
            )));
        }
        if let Some(other) = owners.insert(address.clone(), name) {
            return Err(RigError::new(format!(
                "services.json: {other} and {name} both listen on {address}"
            )));
        }
        let host = address
            .rsplit_once(':')
            .map(|(host, _)| host.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        addresses.push((address, format!("{host}:{port}")));
    }
    // Longest first, so `127.0.0.1:7341` never wins over `127.0.0.1:73410`.
    addresses.sort_by_key(|(declared, _)| std::cmp::Reverse(declared.len()));
    let mut bound = ServicesFile {
        services: BTreeMap::new(),
    };
    for (name, service) in &declared.services {
        let mut next = match ports.get(name) {
            Some(port) => rebind_service(service, *port),
            None => service.clone(),
        };
        if let Some(env) = &service.env {
            next.env = Some(
                env.iter()
                    .map(|(key, value)| (key.clone(), replace_addresses(value, &addresses)))
                    .collect(),
            );
        }
        bound.services.insert(name.clone(), next);
    }
    Ok(bound)
}

/// `host:port` with a non-empty host and a numeric port.
fn is_host_port(address: &str) -> bool {
    address
        .rsplit_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok())
}

/// Replace each declared address in `value` with its bound address, left to
/// right in one pass. A match must not continue a number or a host
/// (`10.127.0.0.1:7341`, `notlocalhost:7341`) and must not be followed by a digit
/// (`127.0.0.1:73410`). `addresses` is sorted longest first.
fn replace_addresses(value: &str, addresses: &[(String, String)]) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    'scan: while i < value.len() {
        let before = i.checked_sub(1).map(|at| bytes[at]);
        let continues_number = before.is_some_and(|b| b.is_ascii_digit() || b == b'.');
        let continues_name = before.is_some_and(|b| b.is_ascii_alphabetic() || b == b'-');
        if !continues_number {
            for (from, to) in addresses {
                let end = i + from.len();
                let hostname = from.starts_with(|c: char| c.is_ascii_alphabetic());
                if from.is_empty() || (hostname && continues_name) {
                    continue;
                }
                if value[i..].starts_with(from.as_str())
                    && !bytes.get(end).is_some_and(u8::is_ascii_digit)
                {
                    out.push_str(to);
                    i = end;
                    continue 'scan;
                }
            }
        }
        let ch = value[i..].chars().next().expect("i is a char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn with_port(raw_url: &str, port: u16) -> String {
    match url::Url::parse(raw_url) {
        Ok(mut url) => {
            let _ = url.set_port(Some(port));
            url.to_string()
        }
        Err(_) => raw_url.to_string(),
    }
}

pub async fn wait_tcp_ready(host_port: &str, timeout_ms: u64) -> Result<(), RigError> {
    wait_tcp_ready_in(None, host_port, timeout_ms).await
}

/// [`wait_tcp_ready`] inside `session_id`'s network, where its services
/// listen.
pub async fn wait_tcp_ready_in(
    session_id: Option<&str>,
    host_port: &str,
    timeout_ms: u64,
) -> Result<(), RigError> {
    let Some((host, port)) = host_port.rsplit_once(':') else {
        return Err(RigError::new(format!("invalid ready.tcp: {host_port}")));
    };
    let Ok(port) = port.parse::<u16>() else {
        return Err(RigError::new(format!("invalid ready.tcp: {host_port}")));
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let connected = match crate::session_net::socket_addr(host, port) {
            Some(addr) => crate::session_net::connect(session_id, addr, remaining)
                .await
                .is_ok(),
            // A name: resolved here, so only outside a session's network.
            None if session_id.is_none() || !crate::session_net::enabled() => {
                tokio::time::timeout(remaining, tokio::net::TcpStream::connect((host, port)))
                    .await
                    .map(|result| result.is_ok())
                    .unwrap_or(false)
            }
            None => {
                return Err(RigError::new(format!(
                    "ready.tcp must name an address or localhost: {host_port}"
                )))
            }
        };
        if connected {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err(RigError::new(format!(
        "service ready timeout waiting for {host_port}"
    )))
}

pub struct StartServicesOpts {
    pub env: BTreeMap<String, String>,
    pub acp_handshake_timeout_ms: Option<u64>,
    pub logs: Option<SessionLogStore>,
}

/// Start the session's services, rebind them to free ports and record the
/// ports in `services.json`.
///
/// The start runs to the end even when the caller goes away. A caller is often
/// a request: an editor's ACP `session/load` resumes the session and may hang
/// up halfway. Cancelled there, the services already spawned keep running on
/// ports `services.json` never learns, and every later turn posts its prompt to
/// the old port and fails.
pub async fn start_session_services(
    session: &SessionRecord,
    opts: StartServicesOpts,
) -> Result<(), RigError> {
    let session = session.clone();
    run_to_completion(async move { start_services_now(&session, opts).await }).await
}

/// Run `work` in its own task and wait for it. Dropping the returned future
/// does not cancel `work`.
async fn run_to_completion<T, F>(work: F) -> Result<T, RigError>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, RigError>> + Send + 'static,
{
    tokio::spawn(work)
        .await
        .map_err(|e| RigError::new(format!("service start task failed: {e}")))?
}

async fn start_services_now(
    session: &SessionRecord,
    opts: StartServicesOpts,
) -> Result<(), RigError> {
    let Some(fs) = session.fs.as_ref() else {
        return Err(RigError::new(format!(
            "session {} has no filesystem",
            session.id
        )));
    };
    let Some(declared) = read_services_json(&fs.home_dir)? else {
        return Ok(());
    };
    let logs = opts
        .logs
        .clone()
        .unwrap_or_else(|| session_log_store().clone());

    let mut ports: BTreeMap<String, u16> = BTreeMap::new();
    for (name, service) in &declared.services {
        if service.command.is_empty() {
            return Err(RigError::new(format!(
                "services.json: {name}.command must be a non-empty string array"
            )));
        }
        if let Some(address) = service_address(service) {
            let host = address
                .rsplit_once(':')
                .map(|(host, _)| host.to_string())
                .unwrap_or_else(|| "127.0.0.1".to_string());
            ports.insert(name.clone(), allocate_ephemeral_port(&host)?);
        }
    }
    let bound = rebind_services(&declared, &ports)?;
    // A watcher that outlived the agent's process would hear every turn twice.
    crate::turn_watch::unregister(&session.id);
    let only_watching = bound
        .services
        .values()
        .all(|service| service.turns.is_some());
    let left = {
        let mut pids = pids().lock().expect("service pids");
        let entry = pids.entry(session.id.clone()).or_default();
        entry.only_watching = only_watching;
        std::mem::take(&mut entry.watching)
    };
    stop_pids(&left.into_iter().collect::<Vec<_>>());

    let mut started: Vec<u32> = Vec::new();
    let result = start_each(session, &bound, opts, &logs, &mut started).await;
    if let Err(err) = result {
        rollback_services(&session.id, &started);
        return Err(err);
    }
    // Publish the rebound ports only once every service is listening, so a
    // concurrent reader never resolves a port before something binds it.
    if let Err(err) = write_services_json(&fs.home_dir, &bound) {
        rollback_services(&session.id, &started);
        return Err(err);
    }
    Ok(())
}

/// Tear down services started by a failed `start_session_services`, so a retry
/// begins from a clean slate instead of leaving orphan processes registered.
fn rollback_services(session_id: &str, started: &[u32]) {
    if let Some(client) = get_acp_work(session_id) {
        client.close();
    }
    unregister_acp_work(session_id);
    crate::turn_watch::unregister(session_id);
    stop_pids(started);
    pids().lock().expect("service pids").remove(session_id);
    stdins().lock().expect("service stdins").remove(session_id);
}

/// The environment a service starts with: the runtime's, then the session's
/// identity, then the service's own (which wins).
fn service_env(
    session: &SessionRecord,
    base: &BTreeMap<String, String>,
    service: &SessionService,
) -> BTreeMap<String, String> {
    let mut env = base.clone();
    env.extend(session_identity_env(session));
    if let Some(own) = &service.env {
        env.extend(own.clone());
    }
    env
}

async fn start_each(
    session: &SessionRecord,
    bound: &ServicesFile,
    opts: StartServicesOpts,
    logs: &SessionLogStore,
    started: &mut Vec<u32>,
) -> Result<(), RigError> {
    let fs = session.fs.as_ref().expect("fs checked");
    let guest_workdir = fs.guest_workdir().to_string();
    let label = session.name.clone().unwrap_or_else(|| session.id.clone());
    for (name, service) in &bound.services {
        let env = service_env(session, &opts.env, service);
        let is_acp = matches!(service.work, Some(ServiceWork::Acp));
        let guard = apply_secret_guard(&ApplySecretGuardOpts {
            session_id: session.id.clone(),
            home_dir: fs.home_dir.clone(),
            layer_root: fs.materialize_path.clone(),
            root_store_path: fs.root_store_path.clone(),
            process_id: format!("service:{name}"),
            env: env.into_iter().collect(),
            raw: false,
        })?;
        let mcp_servers = if is_acp {
            let harness_env = guard.env.iter().cloned().collect();
            crate::session_mcp::acp_mcp_servers(&fs.home_dir, &harness_env)
        } else {
            Vec::new()
        };
        let session_ns = guard.session_ns(&session.id);
        let net_session = guard.net_session(&session.id);
        let no_workspace_env = guard.privileged;
        let argv = bwrap_enter_args(&BwrapOpts {
            clear_env: Some(true),
            env: guard.env,
            session_id: session_ns,
            no_workspace_env,
            net_session,
            unshare_pid: true,
            unshare_ipc: false,
            new_session: true,
            die_with_parent: true,
            extra_args: guard.extra_args,
            nix_store: fs.nix_store_mount(),
            ..BwrapOpts::for_session(fs, service.command.clone())
        })?;
        let ready_note = service
            .ready
            .as_ref()
            .map(|ready| format!(" listen={}", ready.tcp))
            .unwrap_or_default();
        runtime_log(format!(
            "session {label} service start name={name}{ready_note}"
        ));
        logs.append(
            &session.id,
            LogAppend::process(
                ProcessChannel::Stdout,
                format!("service start name={name}{ready_note}\n"),
            )
            .category(LogCategory::Service),
        );

        let mut command = Command::from(sandbox_command(&argv)?);
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        crate::bwrap::held_dirs::inherit_tokio(&mut command, &argv);
        let spawned = command.spawn();
        crate::bwrap::held_dirs::release(&argv);
        let mut child =
            spawned.map_err(|e| RigError::new(format!("service '{name}' failed to start: {e}")))?;
        let pid = child.id().unwrap_or(0);
        started.push(pid);
        if let Some(set) = pids().lock().expect("service pids").get_mut(&session.id) {
            if service.turns.is_some() {
                set.watching.insert(pid);
            } else {
                set.agent.insert(pid);
            }
        }

        let mut stdin = child.stdin.take();
        let mut stdout = child.stdout.take();
        let stderr = child.stderr.take();

        if let Some(turns) = service.turns.as_ref().filter(|_| !is_acp) {
            if let (Some(stdin), Some(stdout)) = (stdin.take(), stdout.take()) {
                crate::turn_watch::register(&session.id, name, turns, stdin, stdout, logs.clone());
            }
        }
        // Non-ACP: stdout is a plain process stream.
        if !is_acp {
            if let Some(stdout) = stdout.take() {
                spawn_pump(
                    stdout,
                    session.id.clone(),
                    ProcessChannel::Stdout,
                    logs.clone(),
                    None,
                );
            }
        }
        // Stash stdin as the attach sink when the service has no work.
        if service.work.is_none() {
            if let Some(stdin) = stdin.take() {
                stdins()
                    .lock()
                    .expect("service stdins")
                    .entry(session.id.clone())
                    .or_insert_with(|| Arc::new(AsyncMutex::new(stdin)));
            }
        }
        let stderr_text = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = stderr {
            spawn_pump(
                stderr,
                session.id.clone(),
                ProcessChannel::Stderr,
                logs.clone(),
                Some(stderr_text.clone()),
            );
        }

        if let Some(ready) = &service.ready {
            let timeout_ms = ready.timeout_ms.unwrap_or(60_000);
            let tcp = ready.tcp.clone();
            let outcome = tokio::select! {
                status = child.wait() => Ok(Some(status.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1))),
                result = wait_tcp_ready_in(Some(&session.id), &tcp, timeout_ms) => result.map(|_| None),
            };
            match outcome {
                Err(err) => return Err(err),
                Ok(Some(code)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    let hint =
                        format_bwrap_spawn_hint(&stderr_text.lock().expect("stderr").clone());
                    let tail: String = stderr_text
                        .lock()
                        .expect("stderr")
                        .chars()
                        .rev()
                        .take(800)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    let detail = if tail.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", tail.trim())
                    };
                    return Err(RigError::new(format!(
                        "service '{name}' exited with code {code}{hint}{detail}"
                    )));
                }
                Ok(None) => {
                    // ready; reap in the background and clean up the pid.
                    forget_pid_when_done(&session.id, pid, child);
                }
            }
        } else {
            forget_pid_when_done(&session.id, pid, child);
        }

        if is_acp {
            let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
                return Err(RigError::new(format!(
                    "ACP service '{name}' requires piped stdin and stdout"
                )));
            };
            // Resume the conversation this service created in a previous
            // process, when the harness can load one. Without this a redeploy
            // or crash makes the agent start over with no memory of the turn it
            // was in the middle of.
            let resume = read_acp_session(&fs.home_dir)
                .filter(|saved| saved.service == *name)
                .map(|saved| saved.session_id);
            let client = connect_acp_work(
                stdin,
                stdout,
                opts.acp_handshake_timeout_ms,
                &guest_workdir,
                &mcp_servers,
                resume.as_deref(),
            )
            .await?;
            let session_id = client.session_id();
            if !session_id.is_empty() {
                let record = AcpSessionFile {
                    service: name.clone(),
                    session_id,
                };
                if let Err(err) = write_acp_session(&fs.home_dir, &record) {
                    runtime_log(format!(
                        "session {label} cannot record the ACP session: {}",
                        err.message
                    ));
                }
            }
            register_acp_work(&session.id, client);
        }
    }
    Ok(())
}

fn spawn_pump<R>(
    mut reader: R,
    session_id: String,
    channel: ProcessChannel,
    logs: SessionLogStore,
    tee: Option<Arc<Mutex<String>>>,
) where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 8192];
        loop {
            match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                    if let Some(tee) = &tee {
                        tee.lock().expect("stderr tee").push_str(&text);
                    }
                    // `append` persists the frame through the store's one
                    // SQLite connection mutex. Every service of every session
                    // pumps here, so run it on the blocking pool: a slow
                    // commit must not park the async workers (and /healthz).
                    // Awaiting it keeps this pump's frames in order.
                    let logs = logs.clone();
                    let id = session_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        logs.append(
                            &id,
                            LogAppend::process(channel, text).category(LogCategory::Service),
                        );
                    })
                    .await;
                }
            }
        }
    });
}

pub async fn stop_session_services(session: &SessionRecord) {
    if let Some(client) = get_acp_work(&session.id) {
        client.close();
    }
    unregister_acp_work(&session.id);
    crate::turn_watch::unregister(&session.id);
    let removed = pids().lock().expect("service pids").remove(&session.id);
    stdins().lock().expect("service stdins").remove(&session.id);
    if let Some(pids) = removed {
        stop_pids(&pids.all().collect::<Vec<_>>());
    }
}

fn stop_pids(pids: &[u32]) {
    for pid in pids {
        crate::session_processes::terminate(*pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_to_completion_finishes_after_the_caller_drops_it() {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let started = run_to_completion(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        // The caller gives up long before the work is done.
        let gave_up = tokio::time::timeout(std::time::Duration::from_millis(5), started).await;
        assert!(gave_up.is_err());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn run_to_completion_returns_the_work_error() {
        let err = run_to_completion::<(), _>(async { Err(RigError::new("boom")) })
            .await
            .unwrap_err();
        assert_eq!(err.message, "boom");
    }

    #[test]
    fn acp_session_file_round_trips_in_the_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_string_lossy().into_owned();
        assert!(read_acp_session(&home).is_none());

        write_acp_session(
            &home,
            &AcpSessionFile {
                service: "opencode".into(),
                session_id: "ses_123".into(),
            },
        )
        .unwrap();
        assert_eq!(
            read_acp_session(&home),
            Some(AcpSessionFile {
                service: "opencode".into(),
                session_id: "ses_123".into(),
            })
        );
        // A corrupt file must not make a session fail to start.
        std::fs::write(dir.path().join(ACP_SESSION_FILE), "{not json").unwrap();
        assert!(read_acp_session(&home).is_none());
    }

    #[test]
    fn http_work_replay_defaults_false_and_parses_true() {
        let old: SessionService = serde_json::from_value(serde_json::json!({
            "command": ["serve"],
            "work": {"kind": "http", "url": "http://127.0.0.1:3583/v1/prompt"}
        }))
        .unwrap();
        assert!(matches!(
            old.work,
            Some(ServiceWork::Http { replay: false, .. })
        ));

        let new: SessionService = serde_json::from_value(serde_json::json!({
            "command": ["serve"],
            "work": {"kind": "http", "url": "http://127.0.0.1:3583/v1/prompt", "replay": true}
        }))
        .unwrap();
        assert!(matches!(
            new.work,
            Some(ServiceWork::Http { replay: true, .. })
        ));
    }

    #[test]
    fn rebind_preserves_replay() {
        let service: SessionService = serde_json::from_value(serde_json::json!({
            "command": ["serve"],
            "work": {"kind": "http", "url": "http://127.0.0.1:3583/v1/prompt", "replay": true}
        }))
        .unwrap();
        let rebound = rebind_service(&service, 4000);
        match rebound.work {
            Some(ServiceWork::Http { url, replay }) => {
                assert!(replay);
                assert!(url.contains(":4000"));
            }
            other => panic!("expected http work, got {other:?}"),
        }
    }

    fn services(value: serde_json::Value) -> ServicesFile {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn services_reach_each_other_at_their_rebound_ports() {
        let declared = services(serde_json::json!({ "services": {
            "flue": {
                "command": ["flue"],
                "env": { "MEM_MCP_URL": "http://127.0.0.1:7341/mcp", "FLUE_LISTEN": "127.0.0.1:3583" },
                "work": { "kind": "http", "url": "http://127.0.0.1:3583/v1/prompt" }
            },
            "mem": {
                "command": ["mem"],
                "env": { "MEM_LISTEN": "127.0.0.1:7341" },
                "ready": { "tcp": "127.0.0.1:7341" }
            },
            "watcher": {
                "command": ["watch"],
                "env": { "TARGET": "127.0.0.1:7341" }
            }
        }}));
        let ports = BTreeMap::from([("flue".to_string(), 40001), ("mem".to_string(), 40002)]);
        let bound = rebind_services(&declared, &ports).unwrap();
        let env = |name: &str| bound.services[name].env.clone().unwrap();
        assert_eq!(env("flue")["MEM_MCP_URL"], "http://127.0.0.1:40002/mcp");
        assert_eq!(env("flue")["FLUE_LISTEN"], "127.0.0.1:40001");
        assert_eq!(env("mem")["MEM_LISTEN"], "127.0.0.1:40002");
        assert_eq!(env("watcher")["TARGET"], "127.0.0.1:40002");
        assert_eq!(
            bound.services["mem"].ready.as_ref().unwrap().tcp,
            "127.0.0.1:40002"
        );
        match &bound.services["flue"].work {
            Some(ServiceWork::Http { url, .. }) => {
                assert_eq!(url, "http://127.0.0.1:40001/v1/prompt")
            }
            other => panic!("expected http work, got {other:?}"),
        }
        assert!(bound.services["watcher"].ready.is_none());
    }

    #[test]
    fn rebinding_is_one_pass_and_stops_at_digits() {
        // Swapped ports: a second pass would turn a's own address back into b's.
        let declared = services(serde_json::json!({ "services": {
            "a": {
                "command": ["a"],
                "ready": { "tcp": "127.0.0.1:1000" },
                "env": {
                    "LISTEN": "127.0.0.1:1000",
                    "PEER": "http://127.0.0.1:2000/",
                    "OTHER": "127.0.0.1:10000 10.127.0.0.1:2000 127.0.0.1:2000x"
                }
            },
            "b": { "command": ["b"], "ready": { "tcp": "127.0.0.1:2000" } }
        }}));
        let ports = BTreeMap::from([("a".to_string(), 2000), ("b".to_string(), 1000)]);
        let bound = rebind_services(&declared, &ports).unwrap();
        let env = bound.services["a"].env.clone().unwrap();
        assert_eq!(env["LISTEN"], "127.0.0.1:2000");
        assert_eq!(env["PEER"], "http://127.0.0.1:1000/");
        assert_eq!(
            env["OTHER"],
            "127.0.0.1:10000 10.127.0.0.1:2000 127.0.0.1:1000x"
        );
    }

    #[test]
    fn two_services_on_one_address_are_refused() {
        let declared = services(serde_json::json!({ "services": {
            "a": { "command": ["a"], "ready": { "tcp": "127.0.0.1:7341" } },
            "b": { "command": ["b"], "ready": { "tcp": "127.0.0.1:7341" } }
        }}));
        let ports = BTreeMap::from([("a".to_string(), 40001), ("b".to_string(), 40002)]);
        let err = rebind_services(&declared, &ports).err().unwrap();
        assert_eq!(
            err.to_string(),
            "error: services.json: a and b both listen on 127.0.0.1:7341"
        );
    }

    #[test]
    fn an_address_that_is_not_host_port_is_refused() {
        for bad in ["", ":", "127.0.0.1:", ":7341", "127.0.0.1:http", "7341"] {
            let declared = services(serde_json::json!({ "services": {
                "a": { "command": ["a"], "ready": { "tcp": bad } }
            }}));
            let ports = BTreeMap::from([("a".to_string(), 40001)]);
            let err = rebind_services(&declared, &ports).err().unwrap();
            assert_eq!(
                err.to_string(),
                format!("error: services.json: a listens on {bad:?}, which is not host:port"),
            );
        }
    }

    #[test]
    fn an_empty_address_replaces_nothing() {
        let addresses = vec![(String::new(), "127.0.0.1:1".to_string())];
        assert_eq!(replace_addresses("abc", &addresses), "abc");
    }

    #[test]
    fn a_hostname_address_stops_at_letters_and_hyphens() {
        let declared = services(serde_json::json!({ "services": {
            "mem": { "command": ["mem"], "ready": { "tcp": "localhost:7341" } },
            "app": { "command": ["app"], "env": {
                "A": "localhost:7341",
                "B": "notlocalhost:7341",
                "C": "my-localhost:7341",
                "D": "http://localhost:7341/x"
            } }
        }}));
        let ports = BTreeMap::from([("mem".to_string(), 40002)]);
        let env = rebind_services(&declared, &ports).unwrap().services["app"]
            .env
            .clone()
            .unwrap();
        assert_eq!(env["A"], "localhost:40002");
        assert_eq!(env["B"], "notlocalhost:7341");
        assert_eq!(env["C"], "my-localhost:7341");
        assert_eq!(env["D"], "http://localhost:40002/x");
    }

    #[test]
    fn rebinding_the_published_file_again_follows_the_new_ports() {
        let declared = services(serde_json::json!({ "services": {
            "flue": {
                "command": ["flue"],
                "env": { "MEM_MCP_URL": "http://127.0.0.1:7341/mcp" },
                "ready": { "tcp": "127.0.0.1:3583" }
            },
            "mem": { "command": ["mem"], "ready": { "tcp": "127.0.0.1:7341" } }
        }}));
        let first = rebind_services(
            &declared,
            &BTreeMap::from([("flue".to_string(), 40001), ("mem".to_string(), 40002)]),
        )
        .unwrap();
        let second = rebind_services(
            &first,
            &BTreeMap::from([("flue".to_string(), 50001), ("mem".to_string(), 50002)]),
        )
        .unwrap();
        let flue = &second.services["flue"];
        assert_eq!(
            flue.env.as_ref().unwrap()["MEM_MCP_URL"],
            "http://127.0.0.1:50002/mcp"
        );
        assert_eq!(flue.ready.as_ref().unwrap().tcp, "127.0.0.1:50001");
        assert_eq!(
            second.services["mem"].ready.as_ref().unwrap().tcp,
            "127.0.0.1:50002"
        );
    }

    #[test]
    fn a_service_gets_the_session_identity_and_its_own_env_wins() {
        let service: SessionService = serde_json::from_value(serde_json::json!({
            "command": ["serve"],
            "env": { "RIG_SESSION_NAME": "mine", "OWN": "1" }
        }))
        .unwrap();
        let session = SessionRecord {
            id: "s1".into(),
            agent: "coder".into(),
            ..Default::default()
        };
        // The create-time env (`session.env`, inside `base`) cannot spoof
        // the identity; only the service's own declaration may override it.
        let base = BTreeMap::from([
            ("BASE".to_string(), "b".to_string()),
            ("RIG_SESSION_ID".to_string(), "spoofed".to_string()),
            ("RIG_SESSION_AGENT".to_string(), "spoofed".to_string()),
        ]);
        let env = service_env(&session, &base, &service);
        assert_eq!(env["RIG_SESSION_ID"], "s1");
        assert_eq!(env["RIG_SESSION_NAME"], "mine");
        assert_eq!(env["RIG_SESSION_AGENT"], "coder");
        assert_eq!(env["BASE"], "b");
        assert_eq!(env["OWN"], "1");
    }
}
