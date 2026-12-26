"""One OpenCode ACP turn that calls a layer's stdio MCP server, offline.

Run by the `bundled-diagram-design-layer` flake check with HOME set to a copy
of the materialized diagram-design demo whose `opencode.json` points its
provider at this script's server. It hands the servers in `~/mcp.json` to
OpenCode in `session/new`, the way the runtime does (`session_mcp.rs`). The
fake model answers the prompt with one `execute` call (Code Mode, where
OpenCode offers MCP tools) that runs the server's `check` on argv[2].

Fails unless the check's own result reaches the model and each server handed
over started exactly once.

Usage: acp-mcp.py <port> <diagram.html> <sh>
"""
import http.server
import json
import os
import select
import shlex
import subprocess
import sys
import threading
import time

port, diagram, shell = int(sys.argv[1]), sys.argv[2], sys.argv[3]
home = os.environ["HOME"]
starts = os.path.join(home, "mcp-starts")
requests = []


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["content-length"])))
        requests.append(req)
        offered = [t["function"]["name"] for t in req.get("tools", [])]
        answered = any(m.get("role") == "tool" for m in req["messages"])
        if "execute" in offered and not answered:
            code = 'return await tools["diagram-design"].check({ path: %s })' % json.dumps(diagram)
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                     "function": {"name": "execute", "arguments": json.dumps({"code": code})}}]}
            finish = "tool_calls"
        else:
            delta, finish = {"role": "assistant", "content": "done"}, "stop"
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for choice in ({"index": 0, "delta": delta, "finish_reason": None},
                       {"index": 0, "delta": {}, "finish_reason": finish}):
            chunk = {"id": "c", "object": "chat.completion.chunk", "created": 0, "model": "m", "choices": [choice]}
            self.wfile.write(("data: %s\n\n" % json.dumps(chunk)).encode())
        self.wfile.write(b"data: [DONE]\n\n")


def counted(name, server):
    """The ACP entry for `server`, its command wrapped to record each start."""
    wrapper = os.path.join(home, "mcp-%s.sh" % name)
    with open(wrapper, "w") as f:
        f.write('#!%s\necho %s >> %s\nexec %s "$@"\n' % (
            shell, shlex.quote(name), shlex.quote(starts), shlex.quote(server["command"])))
    os.chmod(wrapper, 0o755)
    return {"name": name, "command": wrapper, "args": server["args"],
            "env": [{"name": k, "value": v} for k, v in server["env"].items()]}


with open(os.path.join(home, "mcp.json")) as f:
    servers = [counted(name, server) for name, server in json.load(f)["mcpServers"].items()]

model = http.server.ThreadingHTTPServer(("127.0.0.1", port), Model)
threading.Thread(target=model.serve_forever, daemon=True).start()
errors = os.path.join(home, "acp.err")
acp = subprocess.Popen(["bash", os.path.join(home, "harness/opencode/acp.sh")],
                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(errors, "w"))


def fail(message):
    sys.stderr.write("%s\n%s\n" % (message, open(errors).read()[-4000:]))
    acp.kill()
    sys.exit(1)


def call(id, method, params, timeout=120):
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


call(1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": {"name": "rig-runtime", "version": "0"}})
session = call(2, "session/new", {"cwd": os.path.join(home, "workdir"), "mcpServers": servers})["sessionId"]
turn = call(3, "session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "hi"}]})
if turn["stopReason"] != "end_turn":
    fail("the turn ended with %s" % turn)
acp.stdin.close()
acp.wait(timeout=30)

results = [json.dumps(m["content"]) for r in requests for m in r["messages"] if m.get("role") == "tool"]
if not results or "0 problem(s) in %s" % os.path.basename(diagram) not in results[-1]:
    fail("the server's check did not reach the model: %s" % results)
with open(starts) as f:
    started = f.read().split()
if sorted(started) != sorted(s["name"] for s in servers):
    fail("expected one start per server, got %s" % started)
print("acp mcp ok: %s" % results[-1])
