//! Map an ACP session update onto a Session-tab part (text + optional tool).
//! Ported from `runtime/src/session-part.ts`.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionPartKind {
    User,
    Assistant,
    Thought,
    Tool,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolState {
    InputStreaming,
    InputAvailable,
    ApprovalRequested,
    ApprovalResponded,
    OutputAvailable,
    OutputError,
    OutputDenied,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionToolPart {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub state: ToolState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionPart {
    pub kind: SessionPartKind,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<SessionToolPart>,
}

fn content_text(rec: &Value) -> Option<String> {
    rec.get("content")
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn as_str_field(rec: &Value, key: &str) -> Option<String> {
    rec.get(key).and_then(Value::as_str).map(str::to_string)
}

fn tool_output(update: &Value) -> Option<Value> {
    let content = update.get("content");
    if let Some(text) = content.and_then(Value::as_str) {
        return Some(Value::String(text.to_string()));
    }
    if let Some(items) = content.and_then(Value::as_array) {
        let mut texts = Vec::new();
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                texts.push(text.to_string());
            }
            if let Some(text) = item
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
            {
                texts.push(text.to_string());
            }
        }
        if !texts.is_empty() {
            return Some(Value::String(texts.join("\n")));
        }
    }
    update
        .get("output")
        .or_else(|| update.get("result"))
        .cloned()
}

fn tool_state(status: Option<&str>) -> ToolState {
    match status {
        Some("pending") => ToolState::InputStreaming,
        Some("in_progress") | Some("in-progress") => ToolState::InputAvailable,
        Some("completed") => ToolState::OutputAvailable,
        Some("failed") | Some("error") => ToolState::OutputError,
        Some("cancelled") | Some("canceled") => ToolState::OutputDenied,
        _ => ToolState::InputAvailable,
    }
}

/// The tool's real name, then its title. ACP's `tool_call` has no name
/// field: Flue and OpenCode send `name`, Claude Code's adapter sends
/// `_meta.claudeCode.toolName`. The title is only a label (a file path for
/// a read, the command for a shell call), so it comes last.
fn tool_name(rec: &Value) -> String {
    let claude = rec.pointer("/_meta/claudeCode/toolName");
    [
        rec.get("name"),
        rec.get("toolName"),
        claude,
        rec.get("title"),
        rec.get("kind"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .find(|value| !value.trim().is_empty())
    .map_or_else(|| "tool".to_string(), str::to_string)
}

pub fn session_part_from_acp(update: &Value) -> SessionPart {
    let Some(rec) = update.as_object() else {
        return SessionPart {
            kind: SessionPartKind::Other,
            text: update.to_string(),
            tool: None,
        };
    };
    let kind = rec
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("update");
    let text = content_text(update);

    match kind {
        "user_message_chunk" => SessionPart {
            kind: SessionPartKind::User,
            text: format!("› {}", text.unwrap_or_default()),
            tool: None,
        },
        "agent_message_chunk" => SessionPart {
            kind: SessionPartKind::Assistant,
            text: text.unwrap_or_else(|| update.to_string()),
            tool: None,
        },
        "agent_thought_chunk" => SessionPart {
            kind: SessionPartKind::Thought,
            text: text.unwrap_or_else(|| update.to_string()),
            tool: None,
        },
        "tool_call" | "tool_call_update" => {
            let status = rec.get("status").and_then(Value::as_str);
            let state = tool_state(status);
            let name = tool_name(update);
            let id = as_str_field(update, "toolCallId");
            let input = rec.get("rawInput").or_else(|| rec.get("input")).cloned();
            let output = if kind == "tool_call_update" || status == Some("completed") {
                tool_output(update)
            } else {
                None
            };
            let tool = SessionToolPart {
                id,
                name: name.clone(),
                state,
                input,
                output,
                error_text: (state == ToolState::OutputError)
                    .then(|| as_str_field(update, "error").unwrap_or_else(|| "failed".to_string())),
            };
            SessionPart {
                kind: SessionPartKind::Tool,
                text: format!("[{}] {}", name, state_str(state)),
                tool: Some(tool),
            }
        }
        // Context-window usage: a short line instead of the raw update JSON. A
        // `size` of 0 is an unknown window; the turn's breakdown follows when
        // the harness gave one.
        "usage_update" => SessionPart {
            kind: SessionPartKind::Other,
            text: match (
                rec.get("used").and_then(Value::as_u64),
                rec.get("size").and_then(Value::as_u64),
            ) {
                (Some(used), None | Some(0)) => format!("[usage] {used} tokens"),
                (Some(used), Some(size)) => format!("[usage] {used} / {size} tokens"),
                _ => "[usage]".to_string(),
            } + &usage_breakdown(&update["_meta"]["usage"]),
            tool: None,
        },
        other => SessionPart {
            kind: SessionPartKind::Other,
            text: format!("[{other}] {}", text.unwrap_or_else(|| update.to_string())),
            tool: None,
        },
    }
}

/// ` (inputTokens 3, outputTokens 60)`, or nothing without a breakdown.
fn usage_breakdown(usage: &Value) -> String {
    let counts: Vec<String> = usage
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(field, count)| Some(format!("{field} {}", count.as_u64()?)))
        .collect();
    if counts.is_empty() {
        return String::new();
    }
    format!(" ({})", counts.join(", "))
}

fn state_str(state: ToolState) -> &'static str {
    match state {
        ToolState::InputStreaming => "input-streaming",
        ToolState::InputAvailable => "input-available",
        ToolState::ApprovalRequested => "approval-requested",
        ToolState::ApprovalResponded => "approval-responded",
        ToolState::OutputAvailable => "output-available",
        ToolState::OutputError => "output-error",
        ToolState::OutputDenied => "output-denied",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_message_chunks() {
        let part = session_part_from_acp(
            &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "hi"}}),
        );
        assert_eq!(part.kind, SessionPartKind::User);
        assert_eq!(part.text, "› hi");

        let part = session_part_from_acp(
            &json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "yo"}}),
        );
        assert_eq!(part.kind, SessionPartKind::Assistant);
        assert_eq!(part.text, "yo");
    }

    #[test]
    fn maps_tool_calls() {
        let part = session_part_from_acp(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "read_file",
            "status": "in_progress",
            "rawInput": {"path": "x"}
        }));
        let tool = part.tool.unwrap();
        assert_eq!(tool.name, "read_file");
        assert_eq!(tool.state, ToolState::InputAvailable);
        assert_eq!(part.text, "[read_file] input-available");
    }

    #[test]
    fn prefers_the_tool_name_over_its_title() {
        let name = |update: Value| session_part_from_acp(&update).tool.unwrap().name;
        assert_eq!(
            name(json!({"sessionUpdate": "tool_call", "title": "src/app.ts", "name": "read"})),
            "read"
        );
        assert_eq!(
            name(json!({"sessionUpdate": "tool_call", "title": "ls -la", "toolName": "bash"})),
            "bash"
        );
        assert_eq!(
            name(json!({
                "sessionUpdate": "tool_call_update",
                "title": "Read memory index",
                "kind": "read",
                "_meta": {"claudeCode": {"toolName": "mcp__memory__read"}}
            })),
            "mcp__memory__read"
        );
        assert_eq!(
            name(json!({"sessionUpdate": "tool_call", "title": "", "name": " ", "kind": "edit"})),
            "edit"
        );
        assert_eq!(name(json!({"sessionUpdate": "tool_call"})), "tool");
    }

    #[test]
    fn maps_usage_updates_to_a_short_line() {
        let part = session_part_from_acp(
            &json!({"sessionUpdate": "usage_update", "used": 41700, "size": 200000}),
        );
        assert_eq!(part.kind, SessionPartKind::Other);
        assert_eq!(part.text, "[usage] 41700 / 200000 tokens");

        let part = session_part_from_acp(&json!({"sessionUpdate": "usage_update"}));
        assert_eq!(part.text, "[usage]");

        let part = session_part_from_acp(&json!({
            "sessionUpdate": "usage_update", "used": 63, "size": 0,
            "_meta": {"turnId": "t1", "usage": {"inputTokens": 3, "outputTokens": 60}},
        }));
        assert_eq!(
            part.text,
            "[usage] 63 tokens (inputTokens 3, outputTokens 60)"
        );
    }
}
