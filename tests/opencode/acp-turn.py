"""One OpenCode ACP turn against a fake OpenAI-compatible model, offline.

Run by the `bundled-opencode-layer` flake check with HOME set to a copy of a
materialized agent whose `opencode.json` points its provider at this script's
server. It starts `harness/opencode/acp.sh` the way the runtime does (ACP
JSON-RPC on stdio), sends `initialize`, `session/new` and one `session/prompt`,
and records the conversation in `~/acp-session.json`. The fake model answers
the prompt with one call to the tool named in argv[2], then with text once the
tool result comes back.

Usage: acp-turn.py <port> <tool> <out-dir>
"""
import http.server
import json
import os
import select
import subprocess
import sys
import threading
import time

port, tool, out = int(sys.argv[1]), sys.argv[2], sys.argv[3]
requests = []


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.send_json({"object": "list", "data": []})

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["content-length"])))
        requests.append(req)
        offered = [t["function"]["name"] for t in req.get("tools", [])]
        answered = any(m.get("role") == "tool" for m in req.get("messages", []))
        if tool in offered and not answered:
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                     "function": {"name": tool, "arguments": json.dumps({"channel": "C1", "text": "hi"})}}]}
            finish = "tool_calls"
        else:
            delta = {"role": "assistant", "content": "done"}
            finish = "stop"
        chunk = {"id": "c", "object": "chat.completion.chunk", "created": 0, "model": "m",
                 "choices": [{"index": 0, "delta": delta, "finish_reason": None}]}
        end = {"id": "c", "object": "chat.completion.chunk", "created": 0, "model": "m",
               "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
               "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}}
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for c in (chunk, end):
            self.wfile.write(("data: %s\n\n" % json.dumps(c)).encode())
        self.wfile.write(b"data: [DONE]\n\n")

    def send_json(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Model)
threading.Thread(target=server.serve_forever, daemon=True).start()

home = os.environ["HOME"]
err = open(os.path.join(out, "acp.err"), "w")
acp = subprocess.Popen(["bash", os.path.join(home, "harness/opencode/acp.sh")],
                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err)


def fail(message):
    sys.stderr.write(message + "\n")
    err.flush()
    sys.stderr.write(open(os.path.join(out, "acp.err")).read()[-4000:])
    acp.kill()
    sys.exit(1)


def call(id, method, params, timeout=120):
    acp.stdin.write((json.dumps({"jsonrpc": "2.0", "id": id, "method": method, "params": params}) + "\n").encode())
    acp.stdin.flush()
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([acp.stdout], [], [], 1)
        if not ready:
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


init = call(1, "initialize", {"protocolVersion": 1, "clientCapabilities": {},
                              "clientInfo": {"name": "rig-runtime", "version": "0"}})
assert init["protocolVersion"] == 1, init
assert init["agentCapabilities"]["loadSession"] is True, init
assert init["agentInfo"]["name"] == "OpenCode", init

session = call(2, "session/new", {"cwd": os.path.join(home, "workdir"), "mcpServers": []})["sessionId"]
with open(os.path.join(home, "acp-session.json"), "w") as f:
    json.dump({"sessionId": session}, f)

turn = call(3, "session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "hi"}]})
assert turn["stopReason"] == "end_turn", turn

acp.stdin.close()
acp.wait(timeout=30)
server.shutdown()

# The layer tool was the only tool offered (disableNativeTools), the model
# called it, and its result came back from the generated kit-tools plugin.
agent_requests = [r for r in requests if r.get("tools")]
if not agent_requests:
    fail("no model request offered tools: %s" % json.dumps(requests)[:2000])
for r in agent_requests:
    names = [t["function"]["name"] for t in r["tools"]]
    if names != [tool]:
        fail("offered tools %s, expected only %s" % (names, tool))
results = [m for r in requests for m in r.get("messages", []) if m.get("role") == "tool"]
if not results:
    fail("no tool result reached the model")
with open(os.path.join(out, "tool-result.txt"), "w") as f:
    f.write(results[-1]["content"] if isinstance(results[-1]["content"], str) else json.dumps(results[-1]["content"]))
print("acp turn ok: session %s" % session)
