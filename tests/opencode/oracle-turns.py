"""Three turns of the oracle agent against a fake Anthropic Messages API, offline.

Run by the `bundled-oracle-agent` flake check with HOME set to a copy of the
materialized agent whose `opencode.json` points the provider at this script's
server. It starts `harness/opencode/acp.sh` the way the runtime does (ACP
JSON-RPC on stdio), loads a corpus in the first turn, asks one question and
asks a second one after the harness restarted, then checks the requests the
model got and the usage the client got.

Usage: oracle-turns.py <port> <out-dir>
"""

import http.server
import json
import os
import select
import subprocess
import sys
import threading
import time

port, out = int(sys.argv[1]), sys.argv[2]
home = os.environ["HOME"]
requests = []

# Per request: fresh input, cache write, cache read, output. The second one is
# past OpenCode's automatic compaction threshold for a 1,000,000 token window.
USAGE = [(3, 900, 0, 5), (4, 20, 990_000, 60), (6, 30, 990_020, 70)]
CORPUS = "The gate code is 4417. " * 40


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        fresh, write, read, output = USAGE[min(len(requests), len(USAGE) - 1)]
        requests.append({"path": self.path, "key": self.headers.get("x-api-key"), "body": body})
        usage = {
            "input_tokens": fresh,
            "cache_creation_input_tokens": write,
            "cache_read_input_tokens": read,
            "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": write},
            "output_tokens": 1,
        }
        events = [
            {"type": "message_start", "message": {
                "id": "msg_%d" % len(requests), "type": "message", "role": "assistant", "content": [],
                "model": body["model"], "stop_reason": None, "stop_sequence": None, "usage": usage}},
            {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
            {"type": "content_block_delta", "index": 0,
             "delta": {"type": "text_delta", "text": "answer %d" % len(requests)}},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": None},
             "usage": {"output_tokens": output}},
            {"type": "message_stop"},
        ]
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for event in events:
            self.wfile.write(("event: %s\ndata: %s\n\n" % (event["type"], json.dumps(event))).encode())


server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Model)
threading.Thread(target=server.serve_forever, daemon=True).start()
err_path = os.path.join(out, "oracle-acp.err")


def fail(message):
    sys.stderr.write(message + "\n")
    sys.stderr.write(open(err_path).read()[-4000:])
    os._exit(1)


def check(what, actual, expected):
    if actual != expected:
        fail("%s: got %s, expected %s" % (what, json.dumps(actual), json.dumps(expected)))


class Harness:
    def __init__(self):
        self.updates = []
        self.next_id = 0
        self.process = subprocess.Popen(
            ["bash", os.path.join(home, "harness/opencode/acp.sh")],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(err_path, "a"), bufsize=0)
        self.buffer = b""
        self.call("initialize", {"protocolVersion": 1, "clientCapabilities": {},
                                 "clientInfo": {"name": "rig-runtime", "version": "0"}})

    def read_line(self, deadline):
        while b"\n" not in self.buffer:
            ready, _, _ = select.select([self.process.stdout], [], [], max(0, deadline - time.time()))
            chunk = os.read(self.process.stdout.fileno(), 65536) if ready else b""
            if not chunk:
                fail("acp.sh %s" % ("exited" if ready else "did not answer in time"))
            self.buffer += chunk
        line, self.buffer = self.buffer.split(b"\n", 1)
        return json.loads(line)

    def call(self, method, params):
        self.next_id += 1
        request = {"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}
        self.process.stdin.write((json.dumps(request) + "\n").encode())
        deadline = time.time() + 120
        while True:
            message = self.read_line(deadline)
            if message.get("method") == "session/update":
                self.updates.append(message["params"]["update"])
            elif message.get("id") == self.next_id and "method" not in message:
                if "result" not in message:
                    fail("%s failed: %s" % (method, json.dumps(message)))
                return message["result"]

    def prompt(self, session, text):
        self.updates.clear()
        turn = self.call("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": text}]})
        check("stop reason", turn["stopReason"], "end_turn")
        return turn["usage"], [u for u in self.updates if u["sessionUpdate"] == "usage_update"]

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=30)


def text_of(message):
    content = message["content"]
    return content if isinstance(content, str) else "".join(part.get("text", "") for part in content)


workdir = {"cwd": os.path.join(home, "workdir"), "mcpServers": []}
harness = Harness()
session = harness.call("session/new", workdir)["sessionId"]
prompts = [CORPUS, "What is the gate code?", "And who set it?"]
load, _ = harness.prompt(session, prompts[0])
check("cache write of the load", load["cachedWriteTokens"], 900)

usage, meters = harness.prompt(session, prompts[1])
check("usage in the answer", usage, {
    "inputTokens": 4, "outputTokens": 60, "totalTokens": 990_084,
    "cachedReadTokens": 990_000, "cachedWriteTokens": 20})
check("context meters", [(m["used"], m["size"]) for m in meters], [(990_084, 1_000_000)])
harness.close()

harness = Harness()
harness.call("session/load", {"sessionId": session, **workdir})
harness.prompt(session, prompts[2])
# Anything the harness does in the background after a turn would show by now.
time.sleep(3)
harness.close()

check("model requests", len(requests), len(prompts))
for request in requests:
    body = request["body"]
    check("endpoint", request["path"].split("?")[0], "/v1/messages")
    check("key", request["key"], "sk-fake")
    check("model", body["model"], "claude-haiku-5-5")
    check("tools", body.get("tools") or [], [])
    check("effort", body.get("output_config"), {"effort": "low"})
    marks = [part["cache_control"] for source in [body["system"], *(m["content"] for m in body["messages"])]
             if isinstance(source, list) for part in source if "cache_control" in part]
    if not marks:
        fail("no cache breakpoint: %s" % json.dumps(body)[:2000])
    for mark in marks:
        check("cache lifetime", mark, {"type": "ephemeral", "ttl": "1h"})

# Every question goes out behind the same bytes, across the restart too, and
# past the point where OpenCode would have compacted.
last = requests[-1]["body"]
check("system prompts", [r["body"]["system"] == last["system"] for r in requests], [True] * len(prompts))
check("conversation", [(m["role"], text_of(m)) for m in last["messages"]], [
    ("user", prompts[0]), ("assistant", "answer 1"),
    ("user", prompts[1]), ("assistant", "answer 2"),
    ("user", prompts[2])])
print("oracle turns ok")
