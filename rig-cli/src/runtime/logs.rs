//! Read a session's log stream from `/v1/sessions/:id/logs/ws`.
//!
//! The runtime sends `{type:"backlog",frames}` once, then `{type:"frame",…}`
//! per live frame, and answers an application `{"type":"ping"}` with a pong so
//! a proxy does not idle-drop the socket.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

use crate::core::error::RigError;
use crate::runtime::attach::connect_ws_path;
use crate::runtime::endpoint::RuntimeEndpoint;

/// Hand every backlog frame to `on_frame`, then, with `follow`, every live
/// frame until the runtime closes the socket.
pub async fn read_logs(
    endpoint: &RuntimeEndpoint,
    session_id: &str,
    follow: bool,
    mut on_frame: impl FnMut(&Value),
) -> Result<(), RigError> {
    let path = format!(
        "/v1/sessions/{}/logs/ws",
        crate::core::url::encode_path_segment(session_id)
    );
    let mut ws = connect_ws_path(endpoint, &path).await?;
    let mut ping = tokio::time::interval(Duration::from_secs(30));
    ping.tick().await;
    loop {
        tokio::select! {
            message = ws.next() => {
                let Some(message) = message else { return Ok(()) };
                let message = message
                    .map_err(|e| RigError::new(format!("log stream broke: {e}")))?;
                let Message::Text(text) = message else {
                    if matches!(message, Message::Close(_)) {
                        return Ok(());
                    }
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                match value.get("type").and_then(Value::as_str) {
                    Some("backlog") => {
                        for frame in value
                            .get("frames")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                        {
                            on_frame(frame);
                        }
                        if !follow {
                            let _ = ws.close(None).await;
                            return Ok(());
                        }
                    }
                    Some("frame") => on_frame(&value),
                    _ => {}
                }
            }
            _ = ping.tick() => {
                let _ = ws.send(Message::Text("{\"type\":\"ping\"}".into())).await;
            }
        }
    }
}

/// Keep the frames `rig logs` shows: the session stream by default, the
/// process stream with `--process`.
pub fn wants_frame(frame: &Value, process: bool) -> bool {
    let stream = frame.get("stream").and_then(Value::as_str);
    if process {
        stream == Some("process")
    } else {
        stream == Some("session")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn logs_pick_one_stream() {
        let session = json!({"stream": "session", "text": "a"});
        let process = json!({"stream": "process", "text": "b"});
        assert!(wants_frame(&session, false));
        assert!(!wants_frame(&process, false));
        assert!(wants_frame(&process, true));
        assert!(!wants_frame(&session, true));
    }
}
