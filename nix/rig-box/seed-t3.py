"""Upsert the "Rig" provider instance into T3 Code's settings.json.

Usage: seed-t3.py --settings <userdata/settings.json> --t3 <t3 executable>
                  --rig <rig executable> [--instance rig] [--display-name Rig]

Writes, and changes nothing else in the file:

    {"providerInstances": {"rig": {
        "driver": "acpRegistry", "displayName": "Rig",
        "config": {"source": "local", "commandPath": "<rig>",
                   "commandArgs": ["acp"]}}}}

Guarded, because T3's settings shape is T3's to change:

- `t3 --version` must be in [TESTED_MIN, TESTED_MAX), the range
  `rig box setup` accepts (rig-cli/src/rigbox/t3_settings.rs). A
  `-nightly.<yyyymmdd>.<n>` or `-preview.<yyyymmdd>.<n>` build counts as its
  release line (T3's cliRelease.ts format); any other suffix is refused.
- settings.json, when present, must be a JSON object whose
  `providerInstances` is an object.
- An existing `rig` instance must use the acpRegistry driver, and its
  `config` must only hold fields of the acpRegistry settings schema with the
  types that schema gives them.

When a guard fails nothing is written: the script prints the rows to enter
in T3's provider wizard (the same rows as `rig acp --editor t3`) and exits 0,
so T3 still starts. Fields the user set on the instance (accent colour,
custom models, a renamed display name, `enabled`) are kept. Running it again
with the same inputs leaves the file byte for byte as it was.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile

# T3 release lines whose acpRegistry settings schema was checked
# (packages/provider-acp-registry/src/settings.ts). Same range and parse as
# `rig box setup` (rig-cli/src/rigbox/t3_settings.rs); change both together.
TESTED_MIN = (0, 1, 10)
TESTED_MAX = (0, 2, 0)
VERSION_RE = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)(?:-(?:nightly|preview)\.\d{8}\.\d+)?$")

COMMAND_ARGS = ["acp"]

# acpRegistry settings schema: field -> check.
ACP_REGISTRY_FIELDS = {
    "source": lambda v: v in ("registry", "local"),
    "enabled": lambda v: isinstance(v, bool),
    "agentId": lambda v: isinstance(v, str),
    "commandPath": lambda v: isinstance(v, str),
    "commandArgs": lambda v: isinstance(v, list) and all(isinstance(a, str) for a in v),
    "authMethodId": lambda v: isinstance(v, str),
    "distribution": lambda v: v in ("auto", "binary", "npx", "uvx"),
    "customModels": lambda v: isinstance(v, list),
}


class Refused(Exception):
    pass


def parse_t3_version(output: str):
    """`t3 v0.1.17-nightly.20261219.6451` -> (0, 1, 17); None when unknown."""
    for word in output.split():
        match = VERSION_RE.match(word)
        if match:
            return tuple(int(part) for part in match.groups())
    return None


def t3_version(t3: str) -> tuple:
    out = subprocess.run([t3, "--version"], capture_output=True, text=True, check=False)
    text = out.stdout.strip()
    version = parse_t3_version(text) if out.returncode == 0 else None
    if version is None:
        raise Refused(f"`{t3} --version` printed {text!r} (exit {out.returncode}), not a T3 version rig knows")
    return version


def check_config(config: object) -> None:
    if not isinstance(config, dict):
        raise Refused("providerInstances.rig.config is not an object")
    for key, value in config.items():
        check = ACP_REGISTRY_FIELDS.get(key)
        if check is None:
            raise Refused(f"providerInstances.rig.config has a field this rig does not know: {key!r}")
        if not check(value):
            raise Refused(f"providerInstances.rig.config.{key} has an unexpected value: {value!r}")


def seeded(settings: dict, instance_id: str, display_name: str, rig: str) -> dict:
    instances = settings.get("providerInstances", {})
    if not isinstance(instances, dict):
        raise Refused("providerInstances is not an object")
    current = instances.get(instance_id)
    if current is None:
        current = {}
    if not isinstance(current, dict):
        raise Refused(f"providerInstances.{instance_id} is not an object")
    driver = current.get("driver", "acpRegistry")
    if driver != "acpRegistry":
        raise Refused(f"providerInstances.{instance_id} uses driver {driver!r}, not acpRegistry")
    config = current.get("config", {})
    check_config(config)

    instance = dict(current)
    instance["driver"] = "acpRegistry"
    instance.setdefault("displayName", display_name)
    instance["config"] = {
        **config,
        "source": "local",
        "commandPath": rig,
        "commandArgs": COMMAND_ARGS,
    }
    out = dict(settings)
    out["providerInstances"] = {**instances, instance_id: instance}
    return out


def write_atomic(path: str, data: dict) -> None:
    directory = os.path.dirname(path) or "."
    os.makedirs(directory, mode=0o700, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=directory, prefix=".settings.json.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(data, handle, indent=2)
            handle.write("\n")
        os.chmod(tmp, os.stat(path).st_mode & 0o777 if os.path.exists(path) else 0o600)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise


def wizard_rows(rig: str) -> str:
    rows = [("Executable", rig)] + [(f"Argument {i + 1}", a) for i, a in enumerate(COMMAND_ARGS)]
    lines = ["T3 Code: Settings → Providers → Add provider → Show more → Local ACP command"]
    lines += [f"  {label}: {value}" for label, value in rows]
    lines.append("then pick the agent in a thread's model picker")
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--settings", required=True)
    parser.add_argument("--t3", required=True)
    parser.add_argument("--rig", required=True)
    parser.add_argument("--instance", default="rig")
    parser.add_argument("--display-name", default="Rig")
    args = parser.parse_args()

    try:
        version = t3_version(args.t3)
        if not TESTED_MIN <= version < TESTED_MAX:
            raise Refused(
                f"T3 {'.'.join(map(str, version))} is outside the tested range "
                f"{'.'.join(map(str, TESTED_MIN))} to before {'.'.join(map(str, TESTED_MAX))}"
            )
        settings: dict = {}
        if os.path.exists(args.settings):
            with open(args.settings, encoding="utf-8") as handle:
                text = handle.read()
            if text.strip():
                try:
                    settings = json.loads(text)
                except json.JSONDecodeError as err:
                    raise Refused(f"{args.settings} is not valid JSON: {err}") from err
            if not isinstance(settings, dict):
                raise Refused(f"{args.settings} is not a JSON object")
        updated = seeded(settings, args.instance, args.display_name, args.rig)
    except Refused as err:
        print(f"rig-box: not seeding T3's Rig provider: {err}", file=sys.stderr)
        print(wizard_rows(args.rig), file=sys.stderr)
        return 0

    if updated == settings:
        return 0
    write_atomic(args.settings, updated)
    print(f"rig-box: seeded providerInstances.{args.instance} in {args.settings}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
