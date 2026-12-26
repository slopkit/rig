"""The slash commands OpenCode offers over ACP come from the home's command files.

Run by the `ponytail-layer` flake check with HOME set to a copy of a
materialized agent. It starts `harness/opencode/acp.sh` the way the runtime
does, sends `initialize` and `session/new`, and waits for an
`available_commands_update` in which each named command carries the
`description` of `<dir>/<name>.md`. A skill of the same name also shows up as
a command, with the skill's description, so a matching name alone would not
prove OpenCode read the command file. No model is called.

Usage: acp-commands.py <dir> <name>...
"""
import json
import os
import select
import subprocess
import sys
import time

directory, names = sys.argv[1], sys.argv[2:]
home = os.environ["HOME"]


def frontmatter_description(path):
    lines = open(path).read().split("\n")
    if lines[0] != "---":
        sys.exit("%s: no frontmatter" % path)
    for line in lines[1:lines.index("---", 1)]:
        if line.startswith("description:"):
            value = line[len("description:"):].strip()
            # A YAML double-quoted scalar is a JSON string; a single-quoted one
            # doubles its quotes.
            if value[:1] == '"':
                return json.loads(value)
            if value[:1] == "'":
                return value[1:-1].replace("''", "'")
            return value
    sys.exit("%s: no description" % path)


wanted = {n: frontmatter_description(os.path.join(home, directory, n + ".md")) for n in names}
offered = {}
acp = subprocess.Popen(["bash", os.path.join(home, "harness/opencode/acp.sh")],
                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr)


def fail(message):
    sys.stderr.write(message + "\n")
    acp.kill()
    sys.exit(1)


def done():
    return all(offered.get(n) == d for n, d in wanted.items())


def read(deadline):
    """Yield messages from the agent until the deadline, recording the commands offered."""
    while time.time() < deadline:
        ready, _, _ = select.select([acp.stdout], [], [], 1)
        if not ready:
            continue
        line = acp.stdout.readline()
        if not line:
            fail("acp.sh exited")
        message = json.loads(line)
        update = message.get("params", {}).get("update", {})
        if update.get("sessionUpdate") == "available_commands_update":
            offered.clear()
            offered.update((c["name"], c.get("description")) for c in update.get("availableCommands", []))
        yield message


def call(id, method, params, timeout=120):
    acp.stdin.write((json.dumps({"jsonrpc": "2.0", "id": id, "method": method, "params": params}) + "\n").encode())
    acp.stdin.flush()
    for message in read(time.time() + timeout):
        if message.get("id") == id and "method" not in message:
            if "result" not in message:
                fail("%s failed: %s" % (method, json.dumps(message)))
            return message["result"]
    fail("no response to %s" % method)


call(1, "initialize", {"protocolVersion": 1, "clientCapabilities": {},
                       "clientInfo": {"name": "rig-runtime", "version": "0"}})
call(2, "session/new", {"cwd": os.path.join(home, "workdir"), "mcpServers": []})
if not done():
    for _ in read(time.time() + 60):
        if done():
            break
acp.stdin.close()
acp.wait(timeout=30)
if not done():
    fail("OpenCode did not offer the command files' commands.\nwanted: %s\noffered: %s"
         % (json.dumps(wanted, indent=1), json.dumps(offered, indent=1)))
print("commands from %s: %s" % (directory, " ".join(sorted(wanted))))
