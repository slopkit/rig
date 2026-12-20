"""A minimal ACP client for the rig-box VM test.

Usage: acp-client.py <cwd> [--bind AGENT]... [--refuse AGENT]... [--prompt TEXT] -- <rig acp argv>

Starts `rig acp` (the argv after `--`), sends `initialize` and `session/new`
with `cwd`, then for each `--refuse` sends `session/set_config_option`
(configId `model`) and expects an error, and for each `--bind` expects
success. With `--prompt`, it then sends one `session/prompt` and waits for its
stop reason. Prints one JSON object: the session id, the `model` option's
values, each bind/refuse outcome and the stop reason. Exits non-zero when an expectation fails.
"""

import json
import subprocess
import sys
import threading


class Client:
    def __init__(self, argv):
        self.proc = subprocess.Popen(
            argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr, text=True
        )
        self.next_id = 1
        self.timer = threading.Timer(240, self.proc.kill)
        self.timer.start()

    def request(self, method, params):
        rid = self.next_id
        self.next_id += 1
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}) + "\n")
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                raise SystemExit(f"rig acp closed stdout waiting for {method}")
            msg = json.loads(line)
            if msg.get("id") == rid and ("result" in msg or "error" in msg):
                return msg
            if "method" in msg and "id" in msg:
                # A request from the agent (permission prompt): decline.
                self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"outcome": {"outcome": "cancelled"}}}) + "\n")
                self.proc.stdin.flush()

    def close(self):
        self.timer.cancel()
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def main():
    args = sys.argv[1:]
    split = args.index("--")
    opts, argv = args[:split], args[split + 1 :]
    cwd = opts.pop(0)
    binds, refuses, prompts = [], [], []
    while opts:
        flag, value = opts.pop(0), opts.pop(0)
        {"--bind": binds, "--refuse": refuses, "--prompt": prompts}[flag].append(value)

    client = Client(argv)
    init = client.request("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
    if "error" in init:
        raise SystemExit(f"initialize failed: {init['error']}")
    new = client.request("session/new", {"cwd": cwd, "mcpServers": []})
    if "error" in new:
        raise SystemExit(f"session/new failed: {new['error']}")
    result = new["result"]
    session = result["sessionId"]
    options = [o for o in result.get("configOptions", []) if o.get("id") == "model"]
    values = [v["value"] for v in options[0]["options"]] if options else []
    report = {"sessionId": session, "models": values, "refused": {}, "bound": {}}
    ok = True
    for agent in refuses:
        answer = client.request(
            "session/set_config_option", {"sessionId": session, "configId": "model", "value": agent}
        )
        report["refused"][agent] = answer.get("error", {}).get("message")
        ok &= "error" in answer
    for agent in binds:
        answer = client.request(
            "session/set_config_option", {"sessionId": session, "configId": "model", "value": agent}
        )
        report["bound"][agent] = "error" not in answer
        if "error" in answer:
            report["bound"][agent] = answer["error"]
            ok = False
    for text in prompts:
        answer = client.request(
            "session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": text}]}
        )
        report["stopReason"] = answer.get("result", {}).get("stopReason") or answer.get("error")
        ok &= "error" not in answer
    client.close()
    print(json.dumps(report))
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
