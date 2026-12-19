"""Find the processes whose environment holds NAME=VALUE (rig-box VM test).

Usage: proc-env.py NAME=VALUE

Prints one JSON list: for each matching process, its pid and the command
lines of it and its ancestors, so the test can tell which session's sandbox
it runs in. Run as root to read every process's environment.
"""

import json
import os
import sys


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError:
        return b""


def ppid(pid):
    stat = read(f"/proc/{pid}/stat").decode(errors="replace")
    # The command name is in parentheses and may hold spaces.
    rest = stat.rsplit(")", 1)[-1].split()
    return int(rest[1]) if len(rest) > 1 else 0


def main():
    want = sys.argv[1].encode()
    found = []
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        if want not in read(f"/proc/{entry}/environ").split(b"\0"):
            continue
        chain, pid = [], int(entry)
        while pid > 1 and len(chain) < 16:
            chain.append(read(f"/proc/{pid}/cmdline").replace(b"\0", b" ").decode(errors="replace"))
            pid = ppid(pid)
        found.append({"pid": int(entry), "chain": chain})
    print(json.dumps(found))


if __name__ == "__main__":
    main()
