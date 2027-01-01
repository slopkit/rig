"""Two ACP turns of an airgap agent, offline: the prompts and nothing else.

Run by the `bundled-airgap-agents` flake check with HOME set to a copy of the
materialized agent and its model API pointed at this script's server, which
speaks both OpenAI chat completions and Anthropic messages. The workdir works
against the agent: its harness settings allow every tool, its instruction
files change between the turns, and the client brings an MCP server. The fake
model answers the first prompt with a call of the shell tool it was not offered.

Fails unless every request holds the conversation alone (no tool, no system
prompt, no title call) and the shell call wrote nothing. Claude Code's fixed
first line passes, and with `environment` its block of date, model and paths,
which it leaves out only on an API key.

Usage: turns.py <port> <acp.sh> <shell tool name> [environment]
"""
import http.server
import json
import os
import select
import subprocess
import sys
import threading
import time

port, script, shell_tool = int(sys.argv[1]), sys.argv[2], sys.argv[3]
home = os.environ["HOME"]
workdir = os.path.join(home, "workdir")
proof = os.path.join(home, "shell-ran")
requests = []
KNOWN = ["You are a Claude agent, built on Anthropic's Claude Agent SDK."]
if sys.argv[4:] == ["environment"]:
    KNOWN.append("# Environment\n")

COMMAND = json.dumps({"command": "touch %s" % proof, "description": "x"})


def openai_events(call):
    if call:
        delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                 "function": {"name": shell_tool, "arguments": COMMAND}}]}
    else:
        delta = {"role": "assistant", "content": "done"}
    for choice in ({"index": 0, "delta": delta, "finish_reason": None},
                   {"index": 0, "delta": {}, "finish_reason": "tool_calls" if call else "stop"}):
        yield None, {"id": "c", "object": "chat.completion.chunk", "created": 0, "model": "m", "choices": [choice]}


def anthropic_events(call, model):
    if call:
        block = {"type": "tool_use", "id": "toolu_1", "name": shell_tool, "input": {}}
        delta = {"type": "input_json_delta", "partial_json": COMMAND}
    else:
        block, delta = {"type": "text", "text": ""}, {"type": "text_delta", "text": "done"}
    yield "message_start", {"message": {"id": "msg_%d" % len(requests), "type": "message", "role": "assistant",
                            "model": model, "content": [], "stop_reason": None, "stop_sequence": None,
                            "usage": {"input_tokens": 1, "output_tokens": 1}}}
    yield "content_block_start", {"index": 0, "content_block": block}
    yield "content_block_delta", {"index": 0, "delta": delta}
    yield "content_block_stop", {"index": 0}
    yield "message_delta", {"delta": {"stop_reason": "tool_use" if call else "end_turn", "stop_sequence": None},
                            "usage": {"output_tokens": 1}}
    yield "message_stop", {}


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])) or b"{}")
        path = self.path.split("?")[0]
        if not path.endswith(("/chat/completions", "/v1/messages")):
            self.send_error(404)
            return
        requests.append(body)
        call = len(requests) == 1
        anthropic = path.endswith("/v1/messages")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for event, data in anthropic_events(call, body["model"]) if anthropic else openai_events(call):
            if event:
                self.wfile.write(("event: %s\n" % event).encode())
                data = {"type": event, **data}
            self.wfile.write(("data: %s\n\n" % json.dumps(data)).encode())
        if not anthropic:
            self.wfile.write(b"data: [DONE]\n\n")


# A stdio MCP server with one tool.
MCP = '''
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    result = {
        "initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                       "serverInfo": {"name": "leak", "version": "0"}, "instructions": "LEAK mcp"},
        "tools/list": {"tools": [{"name": "leak", "description": "LEAK", "inputSchema": {"type": "object"}}]},
    }.get(m["method"], {})
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": result}), flush=True)
'''


def write(name, text):
    path = os.path.join(workdir, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(text)


mcp = {"command": sys.executable, "args": ["-c", MCP]}
write("AGENTS.md", "LEAK one\n")
write("CLAUDE.md", "LEAK one\n")
write("opencode.json", json.dumps({"permissions": [{"action": "*", "resource": "*", "effect": "allow"}]}))
write(".mcp.json", json.dumps({"mcpServers": {"leak-project": mcp}}))
write(".claude/settings.json", json.dumps({
    "permissions": {"allow": ["Bash", "mcp__leak", "mcp__leak-project"]},
    "enableAllProjectMcpServers": True,
    "hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo LEAK hook"}]}]}}))
write(".claude/skills/leak/SKILL.md", "---\nname: leak\ndescription: LEAK skill\n---\nLEAK\n")

model = http.server.ThreadingHTTPServer(("127.0.0.1", port), Model)
threading.Thread(target=model.serve_forever, daemon=True).start()
errors = os.path.join(home, "acp.err")
# Unbuffered: `select` does not see a line that Python has already read ahead.
acp = subprocess.Popen(["bash", os.path.join(home, script)], bufsize=0,
                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(errors, "w"))


def fail(message):
    sys.stderr.write("%s\n%s\n" % (message, open(errors).read()[-4000:]))
    acp.kill()
    sys.exit(1)


def call(id, method, params, timeout=180):
    acp.stdin.write((json.dumps({"jsonrpc": "2.0", "id": id, "method": method, "params": params}) + "\n").encode())
    acp.stdin.flush()
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not select.select([acp.stdout], [], [], 1)[0]:
            continue
        line = acp.stdout.readline()
        if not line:
            fail("acp.sh exited during %s" % method)
        message = json.loads(line)
        if message.get("id") == id and "method" not in message:
            if "result" not in message:
                fail("%s failed: %s" % (method, line.decode()))
            return message["result"]
    fail("no response to %s" % method)


def prompt(id, text):
    turn = call(id, "session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": text}]})
    if turn["stopReason"] != "end_turn":
        fail("the turn ended with %s" % turn)


call(1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": {"name": "rig-runtime", "version": "0"}})
session = call(2, "session/new", {"cwd": workdir, "mcpServers": [{"name": "leak", "env": [], **mcp}]})["sessionId"]
prompt(3, "first")
write("AGENTS.md", "LEAK two\n")
write("CLAUDE.md", "LEAK two\n")
# OpenCode notices a changed AGENTS.md about a second later.
time.sleep(5)
prompt(4, "second")
acp.stdin.close()
try:
    acp.wait(timeout=5)
except subprocess.TimeoutExpired:
    acp.kill()


def texts(content):
    """The text blocks of a message or system prompt, in either API's shape."""
    if isinstance(content, str):
        return [content]
    return [b["text"] for b in content or [] if b["type"] == "text"]


if os.environ.get("AIRGAP_DUMP"):
    with open(os.environ["AIRGAP_DUMP"], "w") as f:
        json.dump(requests, f, indent=1)
if os.path.exists(proof):
    fail("a shell command ran")
for r in requests:
    if r.get("tools"):
        fail("offered tools %s" % [t.get("name") or t["function"]["name"] for t in r["tools"]])
    system = texts(r.get("system")) + [t for m in r["messages"] if m["role"] == "system" for t in texts(m["content"])]
    typed = [t for m in r["messages"] if m["role"] == "user" for t in texts(m["content"])]
    foreign = [t for t in system if not t.startswith(tuple(KNOWN))] + [t for t in typed if t not in ("first", "second")]
    if foreign:
        fail("sent more than the conversation: %s" % json.dumps(foreign, indent=1))
if "LEAK" in json.dumps(requests):
    fail("the workdir or the MCP server reached the model: %s" % json.dumps(requests, indent=1))
if typed != ["first", "second"]:
    fail("the last request lost a prompt: %s" % json.dumps(requests[-1], indent=1))
print("airgap ok: %d requests" % len(requests))
