//! Terminal rendering of a session's stream, shared by `rig run`, `rig logs`
//! and `rig session prompt`.
//!
//! The agent's reply is the command's output, so it goes to stdout and pipes
//! cleanly (`rig run x "summarize" > notes.md`). Everything else — the user's
//! prompt in a replay, thoughts, tool calls — goes to stderr, dimmed on a
//! colour terminal.
//!
//! Two inputs feed it: ACP session updates (the `/prompt` NDJSON stream) and
//! log frames (`/logs/ws`), which the runtime derives from the same updates.

use std::io::Write;

use serde_json::Value;

/// Per-turn render state over two writers.
pub struct Renderer<O: Write, E: Write> {
    out: O,
    err: E,
    color: bool,
    /// Whether the last byte written to `out` was a newline (or nothing yet).
    out_at_line_start: bool,
    /// What the previous chunk was, so a run of chunks of one kind prints as
    /// one block and a change of kind starts a new line.
    last: Option<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    User,
    Assistant,
    Thought,
}

impl<O: Write, E: Write> Renderer<O, E> {
    pub fn new(out: O, err: E, color: bool) -> Self {
        Self {
            out,
            err,
            color,
            out_at_line_start: true,
            last: None,
        }
    }

    /// Render one ACP `sessionUpdate`.
    pub fn update(&mut self, update: &Value) {
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "agent_message_chunk" => {
                if let Some(text) = content_text(update) {
                    self.assistant(&text);
                }
            }
            "agent_thought_chunk" => {
                if let Some(text) = content_text(update) {
                    self.thought(&text);
                }
            }
            "user_message_chunk" => {
                if let Some(text) = content_text(update) {
                    self.user(&text);
                }
            }
            "tool_call" => {
                let title = tool_title(update);
                self.tool_line(&format!("⏺ {title}"));
            }
            "tool_call_update" => match update.get("status").and_then(Value::as_str) {
                Some("completed") => {
                    let title = tool_title(update);
                    self.tool_line(&format!("  ✓ {title}"));
                }
                Some("failed") => {
                    let title = tool_title(update);
                    self.tool_line(&format!("  ✗ {title}"));
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Render one `/logs/ws` frame. Process frames print verbatim to stdout.
    pub fn frame(&mut self, frame: &Value) {
        let text = frame.get("text").and_then(Value::as_str).unwrap_or("");
        if frame.get("stream").and_then(Value::as_str) == Some("process") {
            self.end_block();
            self.raw_out(text);
            if !text.ends_with('\n') {
                self.raw_out("\n");
            }
            return;
        }
        match frame.get("kind").and_then(Value::as_str) {
            Some("assistant") => self.assistant(text),
            Some("thought") => self.thought(text),
            Some("user") => self.user(text),
            Some("tool") => {
                let tool = frame.get("tool");
                let name = tool
                    .and_then(|t| t.get("name"))
                    .and_then(Value::as_str)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(text);
                let mark = match tool.and_then(|t| t.get("state")).and_then(Value::as_str) {
                    Some("output-available") => "  ✓",
                    Some("output-error") | Some("output-denied") => "  ✗",
                    _ => "⏺",
                };
                self.tool_line(&format!("{mark} {name}"));
            }
            _ => {}
        }
    }

    /// End the turn: leave the cursor at the start of a line on both writers.
    pub fn finish(&mut self) {
        self.end_block();
        let _ = self.out.flush();
        let _ = self.err.flush();
    }

    /// Print an error line on stderr.
    pub fn error(&mut self, message: &str) {
        self.end_block();
        let line = self.paint("31", &format!("error: {message}"));
        let _ = writeln!(self.err, "{line}");
    }

    fn assistant(&mut self, text: &str) {
        if self.last != Some(Block::Assistant) {
            self.end_block();
            self.last = Some(Block::Assistant);
        }
        self.raw_out(text);
    }

    fn thought(&mut self, text: &str) {
        if self.last != Some(Block::Thought) {
            self.end_block();
            self.last = Some(Block::Thought);
        }
        let painted = self.paint("2;3", text);
        let _ = write!(self.err, "{painted}");
        let _ = self.err.flush();
    }

    fn user(&mut self, text: &str) {
        if self.last != Some(Block::User) {
            self.end_block();
            self.last = Some(Block::User);
            let mark = self.paint("1", "› ");
            let _ = write!(self.err, "{mark}");
        }
        let _ = write!(self.err, "{text}");
        let _ = self.err.flush();
    }

    fn tool_line(&mut self, line: &str) {
        self.end_block();
        let painted = self.paint("2", line);
        let _ = writeln!(self.err, "{painted}");
        let _ = self.err.flush();
    }

    /// Close the running block with a newline on the writer it used.
    fn end_block(&mut self) {
        match self.last.take() {
            Some(Block::Assistant) => {
                if !self.out_at_line_start {
                    self.raw_out("\n");
                }
            }
            Some(Block::Thought) | Some(Block::User) => {
                let _ = writeln!(self.err);
            }
            None => {}
        }
    }

    fn raw_out(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let _ = self.out.write_all(text.as_bytes());
        let _ = self.out.flush();
        self.out_at_line_start = text.ends_with('\n');
    }

    fn paint(&self, sgr: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{sgr}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

fn content_text(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    content
        .get("text")
        .and_then(Value::as_str)
        .or_else(|| content.as_str())
        .map(str::to_string)
}

fn tool_title(update: &Value) -> String {
    update
        .get("title")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .or_else(|| update.get("kind").and_then(Value::as_str))
        .or_else(|| update.get("toolCallId").and_then(Value::as_str))
        .unwrap_or("tool")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn render(updates: &[Value]) -> (String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut renderer = Renderer::new(&mut out, &mut err, false);
            for update in updates {
                renderer.update(update);
            }
            renderer.finish();
        }
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn the_reply_goes_to_stdout_and_the_work_to_stderr() {
        let (out, err) = render(&[
            json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking"}}),
            json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read README.md", "status": "pending"}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "title": "Read README.md", "status": "completed"}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello, "}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "world."}}),
        ]);
        assert_eq!(out, "Hello, world.\n");
        assert_eq!(err, "thinking\n⏺ Read README.md\n  ✓ Read README.md\n");
    }

    #[test]
    fn a_reply_that_ends_in_a_newline_gets_no_second_one() {
        let (out, _) = render(&[
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done\n"}}),
        ]);
        assert_eq!(out, "done\n");
    }

    #[test]
    fn a_replayed_prompt_is_marked_on_stderr() {
        let (out, err) = render(&[
            json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "fix it"}}),
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "fixed"}}),
        ]);
        assert_eq!(out, "fixed\n");
        assert_eq!(err, "› fix it\n");
    }

    #[test]
    fn log_frames_render_like_updates() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut renderer = Renderer::new(&mut out, &mut err, false);
            renderer.frame(&json!({"stream": "session", "kind": "user", "text": "hi"}));
            renderer.frame(&json!({"stream": "session", "kind": "tool", "text": "bash", "tool": {"name": "bash", "state": "output-available"}}));
            renderer.frame(&json!({"stream": "session", "kind": "assistant", "text": "ok"}));
            renderer.frame(&json!({"stream": "process", "channel": "stderr", "text": "booted"}));
            renderer.finish();
        }
        assert_eq!(String::from_utf8(out).unwrap(), "ok\nbooted\n");
        assert_eq!(String::from_utf8(err).unwrap(), "› hi\n  ✓ bash\n");
    }

    #[test]
    fn colour_wraps_only_stderr_decoration() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        {
            let mut renderer = Renderer::new(&mut out, &mut err, true);
            renderer.update(&json!({"sessionUpdate": "tool_call", "title": "ls"}));
            renderer
                .update(&json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "x"}}));
            renderer.finish();
        }
        assert_eq!(String::from_utf8(out).unwrap(), "x\n");
        assert_eq!(String::from_utf8(err).unwrap(), "\x1b[2m⏺ ls\x1b[0m\n");
    }
}
