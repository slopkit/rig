#!/usr/bin/env python3
"""Echo ACP harness for local UI work.

The rig runtime spawns this script and speaks newline-delimited JSON-RPC ACP
over its stdin/stdout (runtime = ACP client, this script = ACP agent). It has no
LLM and no secrets: on `session/prompt` it replays a scripted list of
`session/update` notifications, then answers `end_turn`.

The prompt is a compact JSON script when it parses as one, otherwise a default
script runs:

    {"chunks": [
      {"thought": "reading"},
      {"plan": [{"content": "do it", "priority": "high", "status": "in_progress"}]},
      {"message": "hello"},
      {"tool": {"name": "edit", "kind": "edit", "title": "t",
                "status": "completed", "diff": {"path": "a.css", "oldText": "", "newText": "x"}}},
      {"tool": {"name": "bash", "kind": "execute", "status": "completed", "output": "ok"}},
      {"delay": 300}
    ]}
"""

import json
import sys
import time

SESSION = "echo-session"
DEFAULT_DELAY = 60

DEFAULT_SCRIPT = {"chunks": [
    {"thought": "Reading the pricing section and its grid styles."},
    {"plan": [
        {"content": "Inspect the pricing grid", "priority": "high", "status": "completed"},
        {"content": "Apply the responsive fix", "priority": "high", "status": "in_progress"},
        {"content": "Run the tests", "priority": "medium", "status": "pending"},
    ]},
    {"tool": {"name": "read", "kind": "read", "title": "src/sections/pricing.js",
              "status": "completed", "locations": [{"path": "src/sections/pricing.js"}]}},
    {"tool": {"name": "grep", "kind": "search", "title": "pricing-grid · 2 hits",
              "status": "completed", "output": "src/sections/pricing.css:12\nsrc/sections/pricing.js:44"}},
    {"message": "Found it — the grid is fixed at three columns. Making it responsive."},
    {"tool": {"name": "edit", "kind": "edit", "title": "Edit src/sections/pricing.css",
              "status": "completed", "diff": {
                  "path": "src/sections/pricing.css",
                  "oldText": ".pricing-grid {\n  display: grid;\n  grid-template-columns: repeat(3, 1fr);\n}\n",
                  "newText": ".pricing-grid {\n  display: grid;\n  grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));\n}\n\n@media (max-width: 480px) {\n  .pricing-grid { grid-template-columns: 1fr; }\n}\n"}}},
    {"tool": {"name": "bash", "kind": "execute", "title": "bun test pricing",
              "status": "completed", "output": "5 pass · 0 fail · 41ms"}},
    {"delay": 400},
    {"message": "Done. Cards reflow to one column under 480px and the suite is green."},
]}

_cancelled = False
_tool_seq = 0


def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def notify(update):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": SESSION, "update": update}})


def result(mid, res):
    send({"jsonrpc": "2.0", "id": mid, "result": res})


def error(mid, code, message):
    send({"jsonrpc": "2.0", "id": mid, "error": {"code": code, "message": message}})


def parse_script(text):
    text = (text or "").strip()
    if not text:
        return DEFAULT_SCRIPT
    try:
        obj = json.loads(text)
    except ValueError:
        return DEFAULT_SCRIPT
    if isinstance(obj, dict) and isinstance(obj.get("chunks"), list):
        return obj
    return DEFAULT_SCRIPT


def tool_content(tool):
    content = []
    diff = tool.get("diff")
    if diff:
        content.append({"type": "diff", "path": diff.get("path", ""),
                        "oldText": diff.get("oldText"), "newText": diff.get("newText", "")})
    if isinstance(tool.get("output"), str):
        content.append({"type": "content", "content": {"type": "text", "text": tool["output"]}})
    if isinstance(tool.get("content"), str):
        content.append({"type": "content", "content": {"type": "text", "text": tool["content"]}})
    return content


def run_prompt(script):
    global _cancelled, _tool_seq
    for chunk in script.get("chunks", []):
        if _cancelled:
            return "cancelled"
        if not isinstance(chunk, dict):
            continue
        if "delay" in chunk:
            time.sleep(max(0, int(chunk.get("delay", 0))) / 1000.0)
            continue
        if "thought" in chunk:
            notify({"sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": str(chunk["thought"])}})
        elif "message" in chunk:
            notify({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": str(chunk["message"])}})
        elif "plan" in chunk:
            notify({"sessionUpdate": "plan", "entries": chunk["plan"]})
        elif "tool" in chunk:
            tool = chunk["tool"] or {}
            _tool_seq += 1
            tc = {
                "toolCallId": tool.get("id") or "call-%d" % _tool_seq,
                "title": tool.get("title") or tool.get("name") or "tool",
                "name": tool.get("name", "tool"),
                "kind": tool.get("kind", "other"),
                "status": tool.get("status", "completed"),
                "content": tool_content(tool),
            }
            if tool.get("locations"):
                tc["locations"] = tool["locations"]
            if "input" in tool:
                tc["rawInput"] = tool["input"]
            notify({"sessionUpdate": "tool_call", **tc})
        time.sleep(DEFAULT_DELAY / 1000.0)
    return "end_turn"


def main():
    global _cancelled
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            msg = json.loads(raw)
        except ValueError:
            continue
        method = msg.get("method")
        mid = msg.get("id")

        if method == "initialize":
            result(mid, {"protocolVersion": 1, "agentCapabilities": {},
                         "agentInfo": {"name": "echo", "version": "0.1.0"}})
        elif method == "session/new":
            result(mid, {"sessionId": SESSION})
        elif method == "session/load":
            result(mid, {})
        elif method == "session/prompt":
            _cancelled = False
            params = msg.get("params") or {}
            prompt = params.get("prompt") or []
            text = ""
            for block in prompt:
                if isinstance(block, dict) and block.get("type") == "text":
                    text += block.get("text", "")
            stop = run_prompt(parse_script(text))
            result(mid, {"stopReason": stop})
        elif method == "session/cancel":
            _cancelled = True
        elif mid is not None:
            error(mid, -32601, "Method not found")


if __name__ == "__main__":
    main()
