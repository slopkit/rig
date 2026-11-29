//! Client for the runtime's exec channel: run one command inside a session root
//! with pipes, no terminal.
//!
//! The channel exists so a sync tool that speaks SSH can reach a session without
//! an SSH server anywhere. The wire contract is documented in
//! `runtime-rs/crates/rig-runtime/src/ws.rs`.

use std::io::{Read, Write};

use futures_util::{SinkExt, StreamExt};
use rig_core::core::error::RigError;
use tokio_tungstenite::tungstenite::Message;

use crate::core::async_rt::block_on;
use crate::runtime::attach::connect_ws_path;
use crate::runtime::endpoint::RuntimeEndpoint;

const STDOUT_TAG: u8 = 0x01;
const STDERR_TAG: u8 = 0x02;

/// Where the child's output goes. `stderr` selects the stream.
pub trait ExecSink {
    fn write_stream(&mut self, stderr: bool, bytes: &[u8]);
}

/// A sink that mirrors the child onto this process's own stdout and stderr.
pub struct ProcessSink;

impl ExecSink for ProcessSink {
    fn write_stream(&mut self, stderr: bool, bytes: &[u8]) {
        if stderr {
            let _ = std::io::stderr().write_all(bytes);
            let _ = std::io::stderr().flush();
        } else {
            let _ = std::io::stdout().write_all(bytes);
            let _ = std::io::stdout().flush();
        }
    }
}

/// Run `command` inside `session`, feeding it `input` and writing its output to
/// `sink`. Returns the command's exit code.
pub async fn exec_stream(
    endpoint: &RuntimeEndpoint,
    session: &str,
    command: &[String],
    input: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    sink: &mut dyn ExecSink,
) -> Result<i32, RigError> {
    let path = format!("/v1/sessions/{}/exec/ws", url_encode(session));
    let mut ws = connect_ws_path(endpoint, &path).await?;
    let request = serde_json::json!({ "command": command }).to_string();
    ws.send(Message::Text(request))
        .await
        .map_err(|e| RigError::new(format!("exec: cannot send the command: {e}")))?;

    // Local stdin goes to the writable half in its own task; dropping it when
    // the input ends leaves the readable half open for the command's output.
    let (mut outgoing, mut incoming) = ws.split();
    if let Some(mut input) = input {
        tokio::spawn(async move {
            while let Some(bytes) = input.recv().await {
                if outgoing.send(Message::Binary(bytes)).await.is_err() {
                    return;
                }
            }
            // The input ended: the command reads EOF, as it would over ssh.
            let eof = serde_json::json!({ "eof": true }).to_string();
            let _ = outgoing.send(Message::Text(eof)).await;
        });
    }

    while let Some(message) = incoming.next().await {
        let message = message.map_err(|e| RigError::new(format!("exec: {e}")))?;
        match message {
            Message::Text(text) => {
                let value: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|e| RigError::new(format!("exec: bad control frame: {e}")))?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(RigError::new(format!("exec: {error}")));
                }
                if let Some(code) = value.get("exit").and_then(|v| v.as_i64()) {
                    return Ok(code as i32);
                }
                // `ready` and anything else: keep going.
            }
            Message::Binary(bytes) => {
                let (tag, rest) = bytes.split_first().unwrap_or((&STDOUT_TAG, &[]));
                sink.write_stream(*tag == STDERR_TAG, rest);
            }
            Message::Close(_) => {
                return Err(RigError::new("exec: connection closed"));
            }
            _ => {}
        }
    }
    Err(RigError::new(
        "exec: connection closed before the command exited",
    ))
}

/// Run `command` with this process's stdin, stdout, and stderr. Returns the exit
/// code so a caller can adopt it.
pub fn run(endpoint: &RuntimeEndpoint, session: &str, command: &[String]) -> Result<i32, RigError> {
    block_on(async {
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buffer = [0u8; 32 * 1024];
            loop {
                match stdin.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.blocking_send(buffer[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let mut sink = ProcessSink;
        exec_stream(endpoint, session, command, Some(rx), &mut sink).await
    })
}

fn url_encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Collect what the child printed, keeping stderr separate.
    struct Capture {
        stdout: Arc<Mutex<Vec<u8>>>,
        stderr: Arc<Mutex<Vec<u8>>>,
    }

    impl ExecSink for Capture {
        fn write_stream(&mut self, stderr: bool, bytes: &[u8]) {
            let target = if stderr { &self.stderr } else { &self.stdout };
            target.lock().unwrap().extend_from_slice(bytes);
        }
    }

    fn endpoint(url: &str) -> RuntimeEndpoint {
        RuntimeEndpoint {
            base_url: url.to_string(),
            token: "t".to_string(),
            insecure_tls: false,
        }
    }

    /// A stub runtime: expects the command frame, answers `ready`, echoes the
    /// first stdin chunk as stdout and stderr, then reports exit 3.
    async fn serve(listener: tokio::net::TcpListener) {
        use axum::{
            extract::ws::{Message as AxumMessage, WebSocketUpgrade},
            routing::get,
            Router,
        };
        let app = Router::new().route(
            "/v1/sessions/s1/exec/ws",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut socket| async move {
                    let command = socket.recv().await.expect("command").expect("ok");
                    let AxumMessage::Text(text) = command else {
                        panic!("first frame must be text");
                    };
                    assert!(text.contains("\"command\""), "{text}");
                    socket
                        .send(AxumMessage::Text(
                            serde_json::json!({"ready": true, "pid": 1})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    if let Some(Ok(AxumMessage::Binary(data))) = socket.recv().await {
                        let mut out = vec![STDOUT_TAG];
                        out.extend_from_slice(&data);
                        socket.send(AxumMessage::Binary(out.into())).await.unwrap();
                        let mut err = vec![STDERR_TAG];
                        err.extend_from_slice(b"warn\n");
                        socket.send(AxumMessage::Binary(err.into())).await.unwrap();
                    }
                    socket
                        .send(AxumMessage::Text(
                            serde_json::json!({"exit": 3}).to_string().into(),
                        ))
                        .await
                        .unwrap();
                })
            }),
        );
        axum::serve(listener, app).await.unwrap();
    }

    #[test]
    fn streams_stdin_to_stdout_and_returns_the_exit_code() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let listener =
            runtime.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let address = listener.local_addr().unwrap();
        runtime.spawn(serve(listener));

        let stdout = Arc::new(Mutex::new(Vec::new()));
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let mut sink = Capture {
            stdout: stdout.clone(),
            stderr: stderr.clone(),
        };
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
        runtime.block_on(async {
            tx.send(b"hello\n".to_vec()).await.unwrap();
            drop(tx);
            let code = exec_stream(
                &endpoint(&format!("http://{address}")),
                "s1",
                &["cat".to_string()],
                Some(rx),
                &mut sink,
            )
            .await
            .expect("exec");
            assert_eq!(code, 3);
        });
        assert_eq!(String::from_utf8_lossy(&stdout.lock().unwrap()), "hello\n");
        assert_eq!(String::from_utf8_lossy(&stderr.lock().unwrap()), "warn\n");
    }
}
