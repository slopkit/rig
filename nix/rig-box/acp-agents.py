"""Set `[acp] agents` in a rig user config, keeping everything else.

Usage: acp-agents.py <config.toml> <agent>...

The box module runs this before the runtime starts. The list is written
verbatim, in order. Comments, other tables and key order survive (tomlkit).
A config that does not parse is left alone and the script fails, so the
operator sees the error instead of losing their file.
"""

import os
import sys
import tempfile

import tomlkit


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    path = sys.argv[1]
    agents = sys.argv[2:]

    text = ""
    if os.path.exists(path):
        with open(path, encoding="utf-8") as handle:
            text = handle.read()
    try:
        doc = tomlkit.parse(text)
    except Exception as err:  # tomlkit raises several parse error types
        print(f"rig-box: {path} is not valid TOML, not touching it: {err}", file=sys.stderr)
        return 1

    acp = doc.get("acp")
    if acp is not None and not isinstance(acp, dict):
        print(f"rig-box: `acp` in {path} is not a table, not touching it", file=sys.stderr)
        return 1
    if acp is not None and list(acp.get("agents", [])) == agents and "agents" in acp:
        return 0

    if acp is None:
        acp = tomlkit.table()
        doc["acp"] = acp
    array = tomlkit.array()
    array.extend(agents)
    acp["agents"] = array

    directory = os.path.dirname(path) or "."
    os.makedirs(directory, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=directory, prefix=".config.toml.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(tomlkit.dumps(doc))
        if os.path.exists(path):
            os.chmod(tmp, os.stat(path).st_mode & 0o777)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise
    print(f"rig-box: [acp] agents = {agents} in {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
