//! WebSocket endpoints: logs, attach (agent stdio), and shell (PTY).
//!
//! Auth accepts the bearer header, the `rig-runtime-token` cookie, or
//! `?access_token=`/`?token=` (browsers cannot set headers on WebSocket).
//!
//! Wire contract (`runtime/src/attach*.ts`): raw bytes both directions; resize
//! is a 5-byte frame `0x1E, cols>>8, cols, rows>>8, rows`. Shell sends
//! `[rig-runtime] pty ready` after spawn and `[rig-runtime] shell exited` on
//! teardown; attach sends `[rig-runtime] attach ready`.

use std::collections::HashMap;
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

use crate::AppState;

const RESIZE_KIND: u8 = 0x1E;
const PTY_READY: &str = "[rig-runtime] pty ready\n";
const SHELL_EXITED: &str = "[rig-runtime] shell exited\n";
const ATTACH_READY: &str = "[rig-runtime] attach ready\n";

fn query_token(query: &HashMap<String, String>) -> Option<&str> {
    query
        .get("access_token")
        .or_else(|| query.get("token"))
        .map(String::as_str)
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
    crate::authorized_admin(state, headers)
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
        return (axum::http::StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    let Ok(Some(session)) = state.registry.resolve(&id) else {
        return (axum::http::StatusCode::NOT_FOUND, "session not found\n").into_response();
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
        return (axum::http::StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    let Ok(Some(session)) = state.registry.resolve(&id) else {
        return (axum::http::StatusCode::NOT_FOUND, "session not found\n").into_response();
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

pub async fn shell_ws(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !ws_authorized(&state, &headers, &query) {
        return (axum::http::StatusCode::UNAUTHORIZED, "unauthorized\n").into_response();
    }
    let Ok(Some(session)) = state.registry.resolve(&id) else {
        return (axum::http::StatusCode::NOT_FOUND, "session not found\n").into_response();
    };
    if matches!(
        session.status,
        SessionStatus::Stopped | SessionStatus::Failed | SessionStatus::Suspended
    ) {
        return (
            axum::http::StatusCode::CONFLICT,
            format!("session {} is {}\n", session.id, session.status.as_str()),
        )
            .into_response();
    }
    let raw_secrets = query
        .get("raw_secrets")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    ws.on_upgrade(move |socket| shell_loop(socket, session, raw_secrets))
}

async fn shell_loop(socket: WebSocket, session: SessionRecord, _raw_secrets: bool) {
    let Some(fs) = session.fs.clone() else {
        return;
    };
    let shell = std::env::var("RIG_ATTACH_SHELL")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/bin/bash".to_string());
    let responder_name = session.name.clone().unwrap_or_else(|| session.id.clone());
    let env: Vec<(String, String)> = vec![
        ("SHELL".into(), shell.clone()),
        ("PS1".into(), "rig> ".into()),
        ("RIG_SESSION_ID".into(), session.id.clone()),
        ("RIG_SESSION_NAME".into(), responder_name),
        ("RIG_SESSION_AGENT".into(), session.agent.clone()),
        ("PAGER".into(), "cat".into()),
        ("GIT_PAGER".into(), "cat".into()),
    ];
    let guest_workdir = fs.guest_workdir().to_string();
    let argv = match bwrap_enter_args(&BwrapOpts {
        root_store_path: fs.root_store_path.clone(),
        home_dir: fs.home_dir.clone(),
        workdir_host_path: fs.workdir_host_path.clone(),
        guest_workdir: Some(guest_workdir.clone()),
        command: vec![shell, "--noprofile".into(), "--norc".into(), "-i".into()],
        clear_env: Some(true),
        env,
        ..Default::default()
    }) {
        Ok(argv) => argv,
        Err(_) => return,
    };
    let pty = match portable_pty::native_pty_system().openpty(portable_pty::PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    }) {
        Ok(pty) => pty,
        Err(_) => return,
    };
    let mut command = portable_pty::CommandBuilder::new(&argv[0]);
    command.args(&argv[1..]);
    command.cwd(&guest_workdir);
    let child = match pty.slave.spawn_command(command) {
        Ok(child) => child,
        Err(_) => return,
    };
    drop(pty.slave);
    let mut reader = match pty.master.try_clone_reader() {
        Ok(reader) => reader,
        Err(_) => return,
    };
    let mut writer = match pty.master.take_writer() {
        Ok(writer) => writer,
        Err(_) => return,
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let read_task = tokio::task::spawn_blocking(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buffer[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let (mut sink, mut stream) = socket.split();
    let _ = sink.send(Message::Text(PTY_READY.into())).await;
    loop {
        tokio::select! {
            res = rx.recv() => match res {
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
            message = stream.next() => match message {
                Some(Ok(Message::Binary(data))) => {
                    if let Some((cols, rows)) = resize_frame(&data) {
                        let _ = pty.master.resize(portable_pty::PtySize {
                            rows,
                            cols,
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                    } else {
                        let _ = writer.write_all(&data);
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(value) if value.get("type").and_then(|t| t.as_str()) == Some("resize") => {
                            let cols = value.get("cols").and_then(|c| c.as_u64()).unwrap_or(80) as u16;
                            let rows = value.get("rows").and_then(|r| r.as_u64()).unwrap_or(24) as u16;
                            let _ = pty.master.resize(portable_pty::PtySize {
                                rows,
                                cols,
                                pixel_width: 0,
                                pixel_height: 0,
                            });
                        }
                        _ => {
                            let _ = writer.write_all(text.as_bytes());
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            }
        }
    }
    let mut child = child;
    let _ = child.kill();
    read_task.abort();
}
