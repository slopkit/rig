//! WebSocket endpoints: logs, attach (agent stdio), shell (PTY), and exec
//! (a command with pipes, no terminal).
//!
//! Auth accepts the bearer header, the `rig-runtime-token` cookie, or
//! `?access_token=`/`?token=` (browsers cannot set headers on WebSocket).
//!
//! Exec carries a command instead of a terminal: the first client text frame is
//! `{"command":[…]}` (optionally `env`), the server answers `{"ready":true}`,
//! binary frames are stdin (client to server) and stdout or stderr tagged with a
//! leading `0x01`/`0x02` (server to client), `{"eof":true}` from the client
//! closes the command's stdin, and `{"exit":N}` ends the stream.
//!
//! Wire contract (`runtime/src/attach*.ts`): raw bytes both directions; resize
//! is a 5-byte frame `0x1E, cols>>8, cols, rows>>8, rows`. Shell sends
//! `[rig-runtime] pty ready` after spawn and `[rig-runtime] shell exited` on
//! teardown; attach sends `[rig-runtime] attach ready`.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use rig_runtime_core::bwrap::{bwrap_enter_args, BwrapOpts};
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::session_logs::{session_log_store, LogStream};
use rig_runtime_core::tokens::{scope, Token};

use crate::AppState;

const RESIZE_KIND: u8 = 0x1E;
const PTY_READY: &str = "[rig-runtime] pty ready\n";
const SHELL_EXITED: &str = "[rig-runtime] shell exited\n";
const ATTACH_READY: &str = "[rig-runtime] attach ready\n";

fn query_token(query: &HashMap<String, String>) -> Option<&str> {
    crate::auth::CREDENTIAL_QUERY_KEYS
        .iter()
        .find_map(|key| query.get(*key).map(String::as_str))
}

pub(crate) fn ws_authorized(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> bool {
    if let Some(presented) = query_token(query) {
        if let Some(token) = state.tokens.validate(presented) {
            return token.is_administrative();
        }
    }
    crate::auth::authorized_admin(state, headers)
}

fn resize_frame(bytes: &[u8]) -> Option<(u16, u16)> {
    if bytes.len() == 5 && bytes[0] == RESIZE_KIND {
        let cols = ((bytes[1] as u16) << 8) | bytes[2] as u16;
        let rows = ((bytes[3] as u16) << 8) | bytes[4] as u16;
        Some((cols, rows))
    } else {
        None
    }
}

pub async fn logs_ws(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !ws_authorized(&state, &headers, &query) {
        return crate::reject::unauthorized();
    }
    let Ok(Some(session)) = state.registry.resolve(&id) else {
        return crate::reject::session_not_found();
    };
    ws.on_upgrade(move |socket| logs_loop(socket, session.id))
}

async fn logs_loop(mut socket: WebSocket, session_id: String) {
    let store = session_log_store().clone();
    // Envelope protocol the page expects: `{type:"backlog",frames}` once, then
    // `{type:"frame",...}` per live frame, plus application ping/pong.
    let backlog = store.backlog(&session_id, None);
    let envelope = serde_json::json!({ "type": "backlog", "frames": backlog });
    if socket
        .send(Message::Text(envelope.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    let mut rx = store.subscribe(&session_id);
    loop {
        tokio::select! {
            frame = rx.recv() => match frame {
                Ok(frame) => {
                    if let Ok(mut value) = serde_json::to_value(&frame) {
                        if let Some(map) = value.as_object_mut() {
                            map.insert("type".to_string(), serde_json::Value::String("frame".to_string()));
                        }
                        if socket.send(Message::Text(value.to_string().into())).await.is_err() {
                            return;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    if text.contains("\"ping\"") {
                        let _ = socket.send(Message::Text("{\"type\":\"pong\"}".into())).await;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            }
        }
    }
}

pub async fn attach_ws(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !ws_authorized(&state, &headers, &query) {
        return crate::reject::unauthorized();
    }
    let Ok(Some(session)) = state.registry.resolve(&id) else {
        return crate::reject::session_not_found();
    };
    if !session.status.is_live() || session.status == SessionStatus::Suspended {
        return (
            axum::http::StatusCode::CONFLICT,
            format!("session {} is {}\n", session.id, session.status.as_str()),
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| attach_loop(socket, session))
}

async fn attach_loop(mut socket: WebSocket, session: SessionRecord) {
    let store = session_log_store().clone();
    for frame in store.backlog(&session.id, Some(LogStream::Process)) {
        if let Ok(text) = serde_json::to_string(&frame) {
            if socket.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
    }
    let _ = socket.send(Message::Text(ATTACH_READY.into())).await;
    let mut rx = store.subscribe(&session.id);
    loop {
        tokio::select! {
            frame = rx.recv() => match frame {
                Ok(frame) if frame.stream == LogStream::Process => {
                    if let Ok(text) = serde_json::to_string(&frame) {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            return;
                        }
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Binary(data))) => {
                    if resize_frame(&data).is_none() {
                        let _ = rig_runtime_core::session_services::write_agent_stdin(&session.id, &data).await;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    let _ = rig_runtime_core::session_services::write_agent_stdin(&session.id, text.as_bytes()).await;
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            }
        }
    }
}

/// `GET /v1/sessions/{id}/shell/ws` — `rig shell`'s bash under a PTY. The
/// same authority as exec ([`may_enter`]).
pub async fn shell_ws(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let session = match enterable(&state, &id, &query, &headers) {
        Ok(session) => session,
        Err(response) => return *response,
    };
    let raw_secrets = query
        .get("raw_secrets")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    ws.on_upgrade(move |socket| shell_loop(socket, state, session, raw_secrets))
}

/// Whether `token` may run commands in `session`: a shell, an exec, or (over
/// SSH) a forward to the loopback those commands reach.
///
/// The administrative token may. Any other needs `acp` and must reach the
/// session ([`Token::reaches_session`]: its own session, or one it created):
/// prompting an agent already runs arbitrary commands, so a shell is the same
/// authority.
///
pub(crate) fn may_enter(token: &Token, session: &SessionRecord) -> bool {
    token.is_administrative() || (token.reaches_session(session) && token.allows(scope::ACP))
}

#[cfg(test)]
pub(crate) fn enterable_for_test(
    state: &AppState,
    id: &str,
    query: &HashMap<String, String>,
) -> Result<SessionRecord, ()> {
    enterable(state, id, query, &HeaderMap::new()).map_err(|_| ())
}

/// The session a shell or exec WebSocket enters, or the answer that refuses
/// it. One that the caller may not enter reads as unauthorized.
fn enterable(
    state: &AppState,
    id: &str,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Result<SessionRecord, Box<Response>> {
    let Some(token) = query_token(query)
        .and_then(|presented| state.tokens.validate(presented))
        .or_else(|| crate::auth::authenticate(state, headers))
    else {
        return Err(Box::new(crate::reject::unauthorized()));
    };
    let Ok(Some(session)) = state.registry.resolve(id) else {
        return Err(Box::new(crate::reject::session_not_found()));
    };
    if !may_enter(&token, &session) {
        return Err(Box::new(crate::reject::unauthorized()));
    }
    if matches!(
        session.status,
        SessionStatus::Stopped
            | SessionStatus::Failed
            | SessionStatus::Suspended
            | SessionStatus::Recycled
            | SessionStatus::Unbound
    ) {
        return Err(Box::new(
            (
                axum::http::StatusCode::CONFLICT,
                format!("session {} is {}\n", session.id, session.status.as_str()),
            )
                .into_response(),
        ));
    }
    Ok(session)
}

/// A command to run inside the session root over the exec channel.
#[derive(Debug, Clone, serde::Deserialize)]
struct ExecRequest {
    command: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

const EXEC_STDOUT: u8 = 0x01;
const EXEC_STDERR: u8 = 0x02;

/// The client's `{"eof":true}`: its input ended.
fn is_eof_frame(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("eof").and_then(|e| e.as_bool()))
        == Some(true)
}

/// `GET /v1/sessions/{id}/exec/ws` — run one command in the session root with
/// pipes, no terminal. Who passes is [`may_enter`]'s call; the ACP proxy needs
/// exec as a transport.
pub async fn exec_ws(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    match enterable(&state, &id, &query, &headers) {
        Ok(session) => ws.on_upgrade(move |socket| exec_loop(socket, state, session)),
        Err(response) => *response,
    }
}

/// Spawn `command` inside the session root with pipes.
fn spawn_exec(
    state: &AppState,
    session: &SessionRecord,
    request: &ExecRequest,
) -> Result<tokio::process::Child, rig_core::core::error::RigError> {
    if request.command.is_empty() {
        return Err(rig_core::core::error::RigError::new("exec needs a command"));
    }
    // `--clearenv`: exec sees the layout variables and the caller's env only.
    // Layer secrets are for the harness and the services, not for whatever the
    // ACP proxy decides to run.
    let mut env: Vec<(String, String)> = request
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.extend(crate::homes::runtime_env(state, session));
    let (argv, _) = enter_session(
        session,
        request.command.clone(),
        env,
        false,
        crate::homes::entry_binds(state, session),
    )?;
    spawn_piped(&argv)
}

/// The bwrap argv that runs `command` inside the session root with a cleared
/// environment plus `env`, and the guest workdir it starts in. Every way into
/// a session (the shell and exec WebSockets, the SSH server) enters here, as
/// the session's user and in the session's PID namespace, so a process one
/// entry leaves running is there for the next. `tty` keeps the PTY as the
/// controlling terminal; without one the command gets a session of its own.
/// `binds` are what a personal home gets on top
/// ([`crate::homes::entry_binds`]).
pub(crate) fn enter_session(
    session: &SessionRecord,
    command: Vec<String>,
    env: Vec<(String, String)>,
    tty: bool,
    binds: crate::homes::EntryBinds,
) -> Result<(Vec<String>, String), rig_core::core::error::RigError> {
    let fs = session
        .fs
        .as_ref()
        .ok_or_else(|| rig_core::core::error::RigError::new("session has no filesystem"))?;
    let guest_workdir = fs.guest_workdir().to_string();
    let argv = bwrap_enter_args(&BwrapOpts {
        clear_env: Some(true),
        env,
        session_id: Some(session.id.clone()),
        new_session: !tty,
        // The session's own store, as its services see it: what it (or the
        // fork it came from) installed lives in its overlay only.
        nix_store: fs.nix_store_mount(),
        ro_binds: binds.read_only,
        live_binds: binds.live,
        ..BwrapOpts::for_session(fs, command)
    })?;
    Ok((argv, guest_workdir))
}

/// Run `argv` with stdin, stdout and stderr piped.
pub(crate) fn spawn_piped(
    argv: &[String],
) -> Result<tokio::process::Child, rig_core::core::error::RigError> {
    let mut command =
        tokio::process::Command::from(rig_runtime_core::bwrap::sandbox_command(argv)?);
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    rig_runtime_core::bwrap::held_dirs::inherit_tokio(&mut command, argv);
    let spawned = command.spawn();
    rig_runtime_core::bwrap::held_dirs::release(argv);
    spawned.map_err(|e| rig_core::core::error::RigError::new(format!("cannot spawn exec: {e}")))
}

/// The shell `rig shell` runs in a session: `RIG_ATTACH_SHELL`, else
/// `/bin/bash` inside the session root.
pub(crate) fn session_shell() -> String {
    rig_core::core::env::var("RIG_ATTACH_SHELL")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/bin/bash".to_string())
}

/// What a session shell sees beside the layout variables.
pub(crate) fn shell_env(session: &SessionRecord, shell: &str) -> Vec<(String, String)> {
    let responder_name = session.name.clone().unwrap_or_else(|| session.id.clone());
    vec![
        ("SHELL".into(), shell.to_string()),
        ("PS1".into(), "rig> ".into()),
        ("RIG_SESSION_ID".into(), session.id.clone()),
        ("RIG_SESSION_NAME".into(), responder_name),
        ("RIG_SESSION_AGENT".into(), session.agent.clone()),
        ("PAGER".into(), "cat".into()),
        ("GIT_PAGER".into(), "cat".into()),
    ]
}

/// Read a child pipe into the outgoing channel, tagged with its stream.
async fn pump_exec<R>(
    mut reader: R,
    tag: u8,
    tx: tokio::sync::mpsc::Sender<Vec<u8>>,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buf).await?;
        if read == 0 {
            return Ok(());
        }
        let mut frame = Vec::with_capacity(read + 1);
        frame.push(tag);
        frame.extend_from_slice(&buf[..read]);
        if tx.send(frame).await.is_err() {
            return Ok(());
        }
    }
}

async fn exec_loop(mut socket: WebSocket, state: AppState, session: SessionRecord) {
    // First frame: the command.
    let request = loop {
        match socket.recv().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<ExecRequest>(&text) {
                Ok(request) => break request,
                Err(err) => {
                    let _ = socket
                        .send(Message::Text(
                            serde_json::json!({"error": format!("invalid exec request: {err}")})
                                .to_string()
                                .into(),
                        ))
                        .await;
                    return;
                }
            },
            Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => continue,
            _ => return,
        }
    };

    let mut child = match spawn_exec(&state, &session, &request) {
        Ok(child) => child,
        Err(err) => {
            let _ = socket
                .send(Message::Text(
                    serde_json::json!({"error": err.message}).to_string().into(),
                ))
                .await;
            return;
        }
    };
    let Some(stdin) = child.stdin.take() else {
        return;
    };
    // `None` once the client said its input ended: the child reads EOF.
    let mut stdin = Some(stdin);
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => return,
    };
    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => return,
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let stdout_task = tokio::spawn(pump_exec(stdout, EXEC_STDOUT, tx.clone()));
    let stderr_task = tokio::spawn(pump_exec(stderr, EXEC_STDERR, tx.clone()));
    drop(tx);

    let (mut sink, mut stream) = socket.split();
    if sink
        .send(Message::Text(
            serde_json::json!({"ready": true, "pid": child.id()})
                .to_string()
                .into(),
        ))
        .await
        .is_err()
    {
        let _ = child.kill().await;
        return;
    }

    let mut exit: Option<i32> = None;
    // Both output pumps closed: stop polling the channel, or `recv` answers
    // `None` at once and the loop spins.
    let mut output_open = true;
    loop {
        tokio::select! {
            chunk = rx.recv(), if output_open => {
                let Some(chunk) = chunk else {
                    output_open = false;
                    continue;
                };
                if sink.send(Message::Binary(chunk.into())).await.is_err() {
                    let _ = child.kill().await;
                    return;
                }
            }
            message = stream.next() => {
                match message {
                    Some(Ok(Message::Binary(data))) => {
                        use tokio::io::AsyncWriteExt;
                        if let Some(pipe) = stdin.as_mut() {
                            if pipe.write_all(&data).await.is_err() {
                                stdin = None;
                            }
                        }
                    }
                    Some(Ok(Message::Text(text))) if is_eof_frame(&text) => {
                        stdin = None;
                    }
                    Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    _ => {
                        // Client went away: stop the command.
                        let _ = child.kill().await;
                        return;
                    }
                }
            }
            status = child.wait(), if exit.is_none() => {
                exit = status.ok().and_then(|status| status.code());
                // Give the pumps a moment to deliver what is already buffered,
                // then report the code.
                let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
                    let _ = stdout_task.await;
                    let _ = stderr_task.await;
                })
                .await;
                while let Ok(chunk) = rx.try_recv() {
                    let _ = sink.send(Message::Binary(chunk.into())).await;
                }
                break;
            }
        }
    }
    // Dropping stdin closes the child's end.
    drop(stdin);
    let _ = sink
        .send(Message::Text(
            serde_json::json!({"exit": exit.unwrap_or(-1)})
                .to_string()
                .into(),
        ))
        .await;
}

async fn shell_loop(
    socket: WebSocket,
    state: AppState,
    session: SessionRecord,
    _raw_secrets: bool,
) {
    let shell = session_shell();
    let mut env = shell_env(&session, &shell);
    env.extend(crate::homes::runtime_env(&state, &session));
    let command = vec![shell, "--noprofile".into(), "--norc".into(), "-i".into()];
    let binds = crate::homes::entry_binds(&state, &session);
    let Ok((argv, guest_workdir)) = enter_session(&session, command, env, true, binds) else {
        return;
    };
    pty_loop(socket, argv, guest_workdir).await;
}

/// `GET /v1/sessions/{id}/tty/ws` — the harness's own terminal (`runtime.json`
/// `tty`) under a PTY. Same authority as the shell: it is the harness.
pub async fn tty_ws(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !ws_authorized(&state, &headers, &query) {
        return crate::reject::unauthorized();
    }
    let Ok(Some(session)) = state.registry.resolve(&id) else {
        return crate::reject::session_not_found();
    };
    if !session.status.is_live() {
        return (
            axum::http::StatusCode::CONFLICT,
            format!("session {} is {}\n", session.id, session.status.as_str()),
        )
            .into_response();
    }
    let surface = session
        .fs
        .as_ref()
        .and_then(|fs| rig_runtime_core::tty::read_tty(std::path::Path::new(&fs.home_dir)));
    let Some(surface) = surface else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            format!("agent {} declares no terminal (tty)\n", session.agent),
        )
            .into_response();
    };
    let argv = match rig_runtime_core::tty::tty_argv(&session, &surface) {
        Ok(argv) => argv,
        Err(err) => return crate::reject::internal(err),
    };
    let guest_workdir = session
        .fs
        .as_ref()
        .map(|fs| fs.guest_workdir().to_string())
        .unwrap_or_default();
    ws.on_upgrade(move |socket| pty_loop(socket, argv, guest_workdir))
}

/// How much output waits for a client, in reads of [`PTY_READ`] bytes at most.
/// When it is full the program waits, as it would for a slow terminal: a client
/// on a slow link otherwise watches megabytes it interrupted long ago.
const PTY_OUTPUT_READS: usize = 64;
const PTY_READ: usize = 4096;

/// A command running under a PTY: its output arrives on `output` until the
/// terminal closes, and what is sent on `input` is typed into it.
///
/// Keep receiving `output` while `input` has no room: a program that waits for
/// its output to be taken reads no input.
pub(crate) struct PtyProcess {
    master: Box<dyn portable_pty::MasterPty + Send>,
    pub(crate) input: tokio::sync::mpsc::Sender<Vec<u8>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    pub(crate) output: tokio::sync::mpsc::Receiver<Vec<u8>>,
    reader: tokio::task::JoinHandle<()>,
}

impl PtyProcess {
    /// Spawn `argv` under a new `cols`×`rows` terminal, from `cwd` when it
    /// exists on this host.
    pub(crate) fn spawn(argv: &[String], cwd: &str, cols: u16, rows: u16) -> Result<Self, String> {
        // Terminals do not enter a home-mapped workdir, which is bound by
        // descriptor.
        if !rig_runtime_core::bwrap::held_dirs::in_argv(argv).is_empty() {
            rig_runtime_core::bwrap::held_dirs::release(argv);
            return Err(
                "a terminal cannot enter a session whose workdir is a home mapping; \
                 use exec or the home session"
                    .to_string(),
            );
        }
        let pty = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())?;
        // Not `slave.spawn_command`: it closes inherited descriptors, and the
        // sandbox's environment comes in one.
        let mut command =
            rig_runtime_core::bwrap::sandbox_command(argv).map_err(|e| e.message.clone())?;
        if std::path::Path::new(cwd).is_dir() {
            command.current_dir(cwd);
        }
        let master = pty
            .master
            .as_raw_fd()
            .ok_or("the terminal has no descriptor")?;
        rig_runtime_core::bwrap::on_terminal(&mut command, master).map_err(|e| e.to_string())?;
        let child = Box::new(command.spawn().map_err(|e| e.to_string())?);
        // Its copies of the terminal: the reader sees the end only once every
        // one is closed.
        drop(command);
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pty.master.take_writer().map_err(|e| e.to_string())?;
        // A thread of its own: a write waits for as long as the program reads
        // nothing. It ends with the terminal or when `input` is dropped.
        let (input, mut typed) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
        std::thread::Builder::new()
            .name("pty-input".into())
            .spawn(move || {
                while let Some(data) = typed.blocking_recv() {
                    if writer
                        .write_all(&data)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let (tx, output) = tokio::sync::mpsc::channel::<Vec<u8>>(PTY_OUTPUT_READS);
        let reader = tokio::task::spawn_blocking(move || {
            let mut buffer = [0u8; PTY_READ];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.blocking_send(buffer[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(Self {
            master: pty.master,
            input,
            child,
            output,
            reader,
        })
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        let _ = self.master.resize(portable_pty::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// The command's exit code once its terminal closed. bwrap is the direct
    /// child and reports a signalled command as `128 + n`, as a shell does.
    pub(crate) async fn wait(self) -> u32 {
        let reader = self.reader;
        let mut child = self.child;
        let status = tokio::task::spawn_blocking(move || child.wait()).await;
        reader.abort();
        match status {
            Ok(Ok(status)) => status.exit_code(),
            _ => 255,
        }
    }

    pub(crate) fn kill(mut self) {
        let _ = self.child.kill();
        self.reader.abort();
    }
}

/// Run `argv` under a PTY and relay it over `socket` (binary frames both ways,
/// resize frames from the client) until either side ends.
async fn pty_loop(socket: WebSocket, argv: Vec<String>, guest_workdir: String) {
    let Ok(mut pty) = PtyProcess::spawn(&argv, &guest_workdir, 80, 24) else {
        return;
    };
    let (mut sink, mut stream) = socket.split();
    let _ = sink.send(Message::Text(PTY_READY.into())).await;
    // Input the program has no room for yet; nothing more is read until it has.
    let mut typed: Option<Vec<u8>> = None;
    loop {
        tokio::select! {
            room = pty.input.clone().reserve_owned(), if typed.is_some() => {
                if let (Ok(room), Some(data)) = (room, typed.take()) {
                    room.send(data);
                }
            }
            res = pty.output.recv() => match res {
                Some(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => {
                    let _ = sink.send(Message::Text(SHELL_EXITED.into())).await;
                    break;
                }
            },
            message = stream.next(), if typed.is_none() => match message {
                Some(Ok(Message::Binary(data))) => {
                    if let Some((cols, rows)) = resize_frame(&data) {
                        pty.resize(cols, rows);
                    } else {
                        typed = Some(data.into());
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(value) if value.get("type").and_then(|t| t.as_str()) == Some("resize") => {
                            let cols = value.get("cols").and_then(|c| c.as_u64()).unwrap_or(80) as u16;
                            let rows = value.get("rows").and_then(|r| r.as_u64()).unwrap_or(24) as u16;
                            pty.resize(cols, rows);
                        }
                        _ => typed = Some(text.as_bytes().to_vec()),
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            }
        }
    }
    pty.kill();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig_runtime_core::session_fs::SessionFs;

    fn store_path(marker: &str, relative: &str) -> Option<String> {
        let entries = std::fs::read_dir("/nix/store").ok()?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains(marker) {
                continue;
            }
            let candidate = entry.path().join(relative);
            if candidate.is_file() || candidate.is_dir() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
        None
    }

    fn bwrap_works() -> bool {
        let Ok(bwrap) = rig_runtime_core::bwrap::resolve_bwrap() else {
            return false;
        };
        std::process::Command::new(bwrap)
            .args(["--ro-bind", "/", "/", "/bin/true"])
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// A session whose root has the directories bwrap expects, as a real session
    /// root does, with `home/agent` bound from a temp dir.
    fn test_session(dir: &std::path::Path) -> SessionRecord {
        let root = dir.join("root");
        for path in ["home/agent", "nix/store", "tmp", "dev", "proc", "etc"] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for path in ["etc/resolv.conf", "etc/hosts"] {
            std::fs::write(root.join(path), "").unwrap();
        }
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.join("workdir");
        std::fs::create_dir_all(&workdir).unwrap();
        let mut record = SessionRecord::new(
            "s1".to_string(),
            None,
            "echo".to_string(),
            "nix".to_string(),
            "2026-10-31T00:00:00.000Z".to_string(),
        );
        record.fs = Some(SessionFs {
            home_dir: home.to_string_lossy().into_owned(),
            workdir_host_path: workdir.to_string_lossy().into_owned(),
            guest_workdir: "/home/dev/project".to_string(),
            root_store_path: root.to_string_lossy().into_owned(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        record
    }

    /// The exec channel runs its command inside the session root, at the guest
    /// workdir, and separates stdout from stderr.
    #[test]
    fn exec_runs_the_command_at_the_guest_workdir() {
        let Some(bash) = store_path("-bash-", "bin/bash") else {
            return;
        };
        let Some(coreutils) = store_path("-coreutils-", "bin") else {
            return;
        };
        if !bwrap_works() {
            return;
        }
        let dir = crate::test_support::tempdir().unwrap();
        let session = test_session(dir.path());
        let state = crate::test_support::test_state(dir.path());

        let request = ExecRequest {
            command: vec![
                bash,
                "-c".to_string(),
                "pwd; printf out; printf err >&2; exit 7".to_string(),
            ],
            env: [("PATH".to_string(), format!("{coreutils}:/bin:/usr/bin"))]
                .into_iter()
                .collect(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let (code, out, err) = runtime.block_on(async move {
            let mut child = spawn_exec(&state, &session, &request).expect("spawn");
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
            let a = tokio::spawn(pump_exec(stdout, EXEC_STDOUT, tx.clone()));
            let b = tokio::spawn(pump_exec(stderr, EXEC_STDERR, tx.clone()));
            drop(tx);
            let status = child.wait().await.expect("wait");
            let _ = a.await;
            let _ = b.await;
            let mut out = Vec::new();
            let mut err = Vec::new();
            while let Ok(frame) = rx.try_recv() {
                let (tag, rest) = frame.split_first().unwrap();
                if *tag == EXEC_STDOUT {
                    out.extend_from_slice(rest);
                } else {
                    err.extend_from_slice(rest);
                }
            }
            (status.code(), out, err)
        });
        assert_eq!(code, Some(7));
        assert_eq!(String::from_utf8_lossy(&out), "/home/dev/project\nout");
        assert_eq!(String::from_utf8_lossy(&err), "err");
    }

    #[tokio::test]
    async fn a_terminal_gets_its_environment_from_memory_and_is_a_real_terminal() {
        // `sh` stands in for bwrap: it prints its arguments, what the
        // descriptor after `--args` holds, its terminal and that size.
        let script = r#"printf '%s\n' "$@"; cat "/proc/self/fd/$2" | tr '\0' '\n'
            tty; stty size < /dev/tty; exit 7"#;
        let path = std::env::var("PATH").unwrap();
        let script = format!("PATH='{path}'; {script}");
        let shell = std::env::split_paths(&path)
            .map(|dir| dir.join("sh"))
            .find(|sh| sh.is_file())
            .unwrap();
        let argv = [
            &shell.to_string_lossy(),
            "-c",
            &script,
            "bwrap",
            "--setenv",
            "API_KEY",
            "s3cret",
            "agent",
        ]
        .map(String::from);
        let mut pty = PtyProcess::spawn(&argv, "/no/such/dir", 93, 31).unwrap();
        let mut printed = Vec::new();
        while let Some(bytes) = pty.output.recv().await {
            printed.extend(bytes);
        }
        let printed = String::from_utf8(printed).unwrap().replace('\r', "");
        let lines: Vec<&str> = printed.lines().collect();
        assert_eq!(lines[0], "--args", "{printed}");
        lines[1].parse::<i32>().unwrap();
        assert_eq!(lines[2..6], ["agent", "--setenv", "API_KEY", "s3cret"]);
        assert!(lines[6].starts_with("/dev/pts/"), "{printed}");
        assert_eq!(lines[7], "31 93");
        assert_eq!(pty.wait().await, 7);
    }

    /// `script` under a PTY, with `$1` = `arg` and this process's `PATH`.
    fn pty_script(script: &str, arg: &std::path::Path) -> PtyProcess {
        let path = std::env::var("PATH").unwrap();
        let shell = std::env::split_paths(&path)
            .map(|dir| dir.join("sh"))
            .find(|sh| sh.is_file())
            .unwrap();
        // Without a `--setenv` the arguments reach `sh` as they are.
        let argv = [
            &*shell.to_string_lossy(),
            "-c",
            &format!("PATH='{path}'; {script}"),
            "sh",
            &arg.to_string_lossy(),
        ]
        .map(String::from);
        PtyProcess::spawn(&argv, "/no/such/dir", 80, 24).unwrap()
    }

    #[tokio::test]
    async fn a_program_waits_for_a_client_that_takes_no_output() {
        let dir = crate::test_support::tempdir().unwrap();
        let done = dir.path().join("done");
        let mut pty = pty_script(r#"head -c 5000000 /dev/zero; : > "$1""#, &done);
        assert!(pty.output.recv().await.is_some());
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!done.exists(), "5 MB were queued for the client");
        let mut left = 0;
        while let Some(bytes) = pty.output.recv().await {
            left += bytes.len();
        }
        assert!(left > 4_900_000, "{left}");
        assert!(done.exists());
    }

    #[tokio::test]
    async fn a_large_paste_into_a_program_that_prints_it_does_not_stop() {
        const PASTE: usize = 2_000_000;
        let dir = crate::test_support::tempdir().unwrap();
        let script = format!("stty raw -echo; printf ready; head -c {PASTE}");
        let mut pty = pty_script(&script, dir.path());
        let mut printed = Vec::new();
        while !printed.ends_with(b"ready") {
            printed.extend(pty.output.recv().await.unwrap());
        }
        let mut paste = Some(vec![b'x'; PASTE]);
        let mut back = 0;
        let echo = async {
            loop {
                tokio::select! {
                    room = pty.input.reserve(), if paste.is_some() => {
                        room.unwrap().send(paste.take().unwrap());
                    }
                    bytes = pty.output.recv() => match bytes {
                        Some(bytes) => back += bytes.len(),
                        None => break,
                    },
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), echo)
            .await
            .expect("the terminal stopped");
        assert_eq!(back, PASTE);
    }

    #[test]
    fn exec_refuses_an_empty_command() {
        let dir = crate::test_support::tempdir().unwrap();
        let session = test_session(dir.path());
        let state = crate::test_support::test_state(dir.path());
        let request = ExecRequest {
            command: Vec::new(),
            env: BTreeMap::new(),
        };
        assert!(spawn_exec(&state, &session, &request).is_err());
    }
}
