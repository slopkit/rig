# OpenCode ACP session service implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** OpenCode agents run as a warm child ACP session service, with OpenCode itself a stacked layer, so thought and tool calls stream to the Session tab.

**Architecture:** `layers/opencode` owns the CLI, `acp.sh`, and vendor files. The engine collects generic layer `services` and writes `services.json` / `harness.json`. The runtime is a generic stdio JSON-RPC ACP client. Clients still talk only to the runtime ACP bridge. `modules/harness/opencode.nix` is deleted. Prompts already go through `enqueueSessionTurn` (FIFO + user chunk + `completeSessionTurn`). ACP work plugs into `runSessionHarness`; do not copy begin/run/complete a fourth time.

**Tech Stack:** Nix module system (`evalKit` / materialize), Bun, JSON-RPC NDJSON, existing session services and harness runner.

**Spec:** `docs/superpowers/specs/2026-09-13-opencode-acp-session-service-design.md`

## Global constraints

- This branch already has `2f89d93 feat(harness): run OpenCode as a warm ACP session service` (rebased onto `origin/main` at `0.4.14`). That commit is the rejected shape (OpenCode still a harness module gated on `models.default`). Replace it. Do not add more OpenCode logic to `modules/harness/`.
- Runner does not name OpenCode. `work.kind: "acp"` is the seam.
- `--port` is a TCP ready probe only, not ACP-over-HTTP. Do not put `--port` on `command` in `services.json`.
- stdout is ACP NDJSON, never Process logs. stderr is Process `service`.
- Attach does not write work-service stdin (HTTP or ACP).
- `session/request_permission` auto-selects allow, then reject. No human.
- No client `fs` / `terminal` capabilities. Unknown agent-to-client methods: JSON-RPC `-32601`.
- Two collected services with `work`: later stack entry keeps `work`, earlier `work` is dropped. Flue may still overwrite `services.json` from `modules/harness/flue.nix` until Flue joins the collect.
- Claude stays one-shot/PTY. `mode: "run"` remains in the runner.
- Engine tests live in `modules/agent/flake.nix`. Do not add `OPENCODE_ACP_LISTEN` asserts to the root flake. Umbrella slack-agent / deepwriter checks: `stack` includes `opencode`; drop leftover `run.sh` / `mode == "run"` asserts; drop the listen/env/ready vendor block `675ff73` added to `flake.nix`.
- OpenCode service is not gated on `models.default`. Stacking `opencode` is enough (the CLI lives on that layer).
- Bump `runtime/package.json` `version` one patch from whatever is on the branch at Task 4 (`RUNTIME_VERSION` reads that field). After the rebase onto `origin/main` that is `0.4.14` → `0.4.15`.
- No `website/` in this repo. Do not implement Claude as a layer. Do not move Flue onto the collect.

---

### File map

- Create: `layers/opencode/default.nix`, `layers/opencode/flake.nix`, `layers/opencode/files.nix`, `layers/opencode/acp.sh`
- Create: `runtime/src/acp-work.ts`, `runtime/tests/acp-work.test.ts`, `runtime/tests/fake-acp-peer.ts`
- Modify: `modules/agent/layer.nix` (`services`, `skillLinks`)
- Modify: `modules/agent/lib.nix` (export + collect services / skillLinks)
- Modify: `modules/agent/materialize.nix` (write `services.json` / `harness.json` from collect, layer skillLinks, stop copying tools to `.opencode/tools/`)
- Modify: `modules/agent/flake.nix` (engine checks listed in the spec)
- Modify: `modules/harness/default.nix` (`names = [ "claude" "flue" ]`)
- Delete: `modules/harness/opencode.nix`, `modules/harness/opencode-acp.sh`
- Modify: `layers/deepseek/default.nix`, `layers/deepseek/AGENTS.md` (drop `pkgs.opencode`)
- Modify: `layers/secret-guard/default.nix` (keep `service:opencode`; already added in `675ff73`)
- Modify: `agents/slack-agent/default.nix`, `agents/slack-agent/flake.nix`
- Modify: `agents/deepwriter/default.nix`, `agents/deepwriter/flake.nix`
- Modify: `flake.nix` (`kitLayers.opencode`, slim catalog checks, drop `opencode-acp-helper`)
- Modify: `runtime/src/session-services.ts`, `runtime/tests/session-services.test.ts`
- Modify: `runtime/src/harness-runner.ts`, `runtime/tests/harness-runner.test.ts`
- Modify: `runtime/package.json` (Task 4)
- Modify: `AGENTS.md` (Task 4)

---

### Task 1: Engine `services` collect and the OpenCode layer

**Files:** listed in the file map except `runtime/` and `runtime/package.json` / `AGENTS.md`.

**Interfaces:**

- Consumes: existing `evalKit` / `materializeAgent`; current OpenCode generator in `modules/harness/opencode.nix` (plugin, kit-tools, `mapProvider`, `permissionCfg`).
- Produces: `agent.layers.<name>.services` and `skillLinks`; `evalKit` `services` on the agent export; materialized `services.json` / `harness.json`; `layers/opencode` stacked by slack-agent and deepwriter.

- [ ] **Step 1: Write the failing engine checks**

In `modules/agent/flake.nix`, next to `empty-harnesses`, add fixtures and checks. Import real layers with paths relative to that file:

```nix
opencodeLayer = import ../../layers/opencode/default.nix;
deepseekLayer = import ../../layers/deepseek/default.nix;
secretGuardLayer = import ../../layers/secret-guard/default.nix;
```

`empty-harnesses` (existing check): change it to

```bash
jq -e '.harnesses == ["claude","flue"]' "$emptyMat/agent.json" >/dev/null
[ ! -e "$emptyMat/opencode.json" ]
[ ! -e "$emptyMat/harness/opencode/acp.sh" ]
[ ! -e "$emptyMat/harness/opencode/run.sh" ]
[ -f "$emptyMat/.claude/settings.json" ]
[ ! -e "$emptyMat/harness.json" ]
[ ! -e "$emptyMat/services.json" ]
[ ! -e "$emptyMat/.flue" ]
[ ! -e ${../harness/opencode.nix} ]
```

New `services-collect` (inline layers, no OpenCode layer yet is fine here, but by the time the check passes the option must exist):

Two layers `a` then `b`. `a.services.keep` has `work.kind = "http"` and `a.services.early` has `work.kind = "acp"`. `b.services.early` has no `work`. `b.services.keep` has `work.kind = "http"`. Stack `[ "a" "b" ]`. After materialize:

```bash
jq -e '.services.early.work == null or (.services.early | has("work") | not)' "$mat/services.json"
jq -e '.services.keep.work.kind == "http"' "$mat/services.json"
jq -e '.mode == "service"' "$mat/harness.json"
```

Same-name later wins: `b.services.dup.command = ["later"]` overwrites `a.services.dup`.

Privileged: stack `secret-guard` + a service named `opencode`. `jq -e '.services.opencode.privileged == true'`.

New `opencode-layer`:

```nix
opencodeOnly = engine.materializeAgent {
  layerModules = [ opencodeLayer ];
  agentModule = { ... }: {
    agent.name = "oc-only";
    agent.stack = [ "opencode" ];
    agent.layers.opencode.enable = true;
  };
};
```

```bash
jq -e '.mode == "service"' "$opencodeOnly/harness.json" >/dev/null
jq -e '.services.opencode.work.kind == "acp"' "$opencodeOnly/services.json" >/dev/null
jq -e '.services.opencode.command == ["bash","./harness/opencode/acp.sh"]' "$opencodeOnly/services.json" >/dev/null
test -f "$opencodeOnly/harness/opencode/acp.sh"
[ ! -e "$opencodeOnly/harness/opencode/run.sh" ]
[ -f "$opencodeOnly/opencode.json" ]
[ -L "$opencodeOnly/.config/opencode/skills" ] || [ -d "$opencodeOnly/.config/opencode/skills" ]
```

`harness.json` must be `{"mode":"service"}` only (no `privileged` field). Privileged lives on the service.

New `opencode-deepseek`:

```nix
layerModules = [ opencodeLayer deepseekLayer ];
agent.stack = [ "opencode" "deepseek" ];
```

```bash
jq -e '.provider.deepseek' "$mat/opencode.json" >/dev/null
test -x "$(jq -r .path "$mat/runtime.json")/opencode"
# deepseek layer must not list pkgs.opencode:
! grep -q 'pkgs.opencode' ${../../layers/deepseek/default.nix}
```

New `flue-deepseek-no-opencode`: stub flue layer (no npm) plus real deepseek, stack `[ "flue" "deepseek" ]`, `layers.flue.enable = true`. Flue harness module still writes when `lib.elem "flue" agent.stack`.

```bash
jq -e '.services.flue.work.kind == "http"' "$mat/services.json" >/dev/null
jq -e '.services | has("opencode") | not' "$mat/services.json" >/dev/null
[ ! -e "$mat/harness/opencode/acp.sh" ]
```

New `flue-opencode-overwrite`: stub flue plus real opencode, stack `[ "opencode" "flue" ]`.

```bash
jq -e '.services.flue.work.kind == "http"' "$mat/services.json" >/dev/null
jq -e '.services | has("opencode") | not' "$mat/services.json" >/dev/null
```

Write order that makes this true: materialize writes collected `services.json` **before** `harnessFileWrites`, so Flue still overwrites.

New `opencode-acp-helper` (moved off the root flake). `helper = ../../layers/opencode/acp.sh`.

```bash
work="${TMPDIR:-$(pwd)}/helper"
stubdir="$work/stub"
mkdir -p "$stubdir"
cat > "$stubdir/opencode" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$STUB_ARGV_LOG"
STUB
chmod +x "$stubdir/opencode"
export PATH="$stubdir:$PATH"
export OPENCODE_ACP_LISTEN=127.0.0.1:4096
STUB_ARGV_LOG="$work/argv" bash "$helper"
grep -q -- 'acp --cwd /home/agent/workdir --hostname 127.0.0.1 --port 4096' "$work/argv"
```

Delete the root-flake `opencode-acp-helper` check in Step 8.

- [ ] **Step 2: Run engine checks and confirm they fail**

Run: `nix build ./modules/agent#checks.x86_64-linux.empty-harnesses -L`

Expected: FAIL (`harnesses` still `["opencode","claude","flue"]` and `opencode.json` still exists).

- [ ] **Step 3: Layer option `services` and `skillLinks`**

In `modules/agent/layer.nix`, after `mcp`, add:

```nix
services = lib.mkOption {
  type = lib.types.attrsOf (lib.types.submodule ({ ... }: {
    options = {
      command = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        description = "argv started inside the session root.";
      };
      env = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = { };
      };
      ready = lib.mkOption {
        type = lib.types.nullOr (lib.types.submodule {
          options = {
            tcp = lib.mkOption { type = lib.types.str; };
            timeoutMs = lib.mkOption {
              type = lib.types.ints.positive;
              default = 60000;
            };
          };
        });
        default = null;
      };
      work = lib.mkOption {
        type = lib.types.nullOr (lib.types.submodule {
          options = {
            kind = lib.mkOption {
              type = lib.types.enum [ "acp" "http" ];
            };
            url = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Required when kind is http.";
            };
          };
        });
        default = null;
      };
    };
  }));
  default = { };
  description = "Session services this layer contributes. Collected like mcp. Later stack entries win on the same attr name.";
};

skillLinks = lib.mkOption {
  type = lib.types.listOf lib.types.str;
  default = [ ];
  description = "Relative destinations under the agent root that should symlink to skills/.";
};
```

Do not put `privileged` on the layer option.

- [ ] **Step 4: Collect and export**

In `modules/agent/lib.nix` `exportLayer`, add:

```nix
services = lib.mapAttrs (_: s: {
  inherit (s) command env;
  ready = s.ready;
  work = if s.work == null then null else {
    inherit (s.work) kind url;
  };
}) l.services;
skillLinks = l.skillLinks;
```

Keep `source` as a path for `tools` and `files` (existing `toString` lesson). `command` is already a list of strings.

Add `collectServices` next to `collectTools`:

```nix
collectServices = layersExport: stack:
  let
    merged = lib.foldl' (acc: n: acc // layersExport.${n}.services) { } stack;
    workOrder = lib.concatMap
      (n:
        lib.filter
          (name:
            let w = layersExport.${n}.services.${name}.work or null;
            in w != null
          )
          (lib.attrNames layersExport.${n}.services)
      )
      stack;
    lastWork = if workOrder == [ ] then null else lib.last workOrder;
  in
  lib.mapAttrs
    (name: s:
      if lastWork != null && name != lastWork && s.work != null
      then s // { work = null; }
      else s
    )
    merged;
```

In `evalKit` mode `agent`, after tools:

```nix
services = collectServices layersExport stack;
```

Force it with `builtins.deepSeq` like tools.

- [ ] **Step 5: Materialize writes `services.json` / `harness.json` and layer skillLinks**

In `modules/agent/materialize.nix`:

Compute from `agent.services` (the collect). Drop `work` keys that are `null` so JSON matches the spec. Set `privileged` here:

```nix
servicesJson = builtins.toJSON {
  services = lib.mapAttrs
    (name: s:
      {
        inherit (s) command env;
        privileged = lib.elem "service:${name}" (agent.secretGuard.privileged or [ ]);
      }
      // lib.optionalAttrs (s.ready != null) { ready = s.ready; }
      // lib.optionalAttrs (s.work != null) {
        work =
          if s.work.kind == "http" then { kind = "http"; url = s.work.url; }
          else { kind = "acp"; };
      }
    )
    agent.services;
} + "\n";

hasWork = lib.any (s: s.work != null) (lib.attrValues agent.services);
harnessJson = builtins.toJSON { mode = "service"; } + "\n";
```

Write those **after** layer `fileWrites` and **before** `harnessFileWrites`:

```bash
${lib.optionalString (agent.services != { }) ''
  printf '%s\n' ${lib.escapeShellArg servicesJson} > "$out/services.json"
''}
${lib.optionalString hasWork ''
  printf '%s\n' ${lib.escapeShellArg harnessJson} > "$out/harness.json"
''}
```

`optionalString` cannot see Nix bools that way inside the runCommand if you inline wrong. Keep the writes in the `runCommand` body using the same `lib.optionalString` pattern as `secretspec.toml`.

Layer skillLinks: concat `stackLayers` `skillLinks`, reuse `harnessLib.skillLinkTarget`. Write them with the harness skillLinks (order does not matter; destinations differ).

Remove `toolCopies`. `.opencode/tools/<name>.ts` is now an OpenCode layer file. Only slack-agent (which stacks `opencode`) still needs those files.

`evalKit` must put `services` on the agent record `materialize.nix` receives:

```nix
inherit tools;
services = collectServices layersExport stack;
```

- [ ] **Step 6: Harness registry without OpenCode**

`modules/harness/default.nix`:

```nix
names = [ "claude" "flue" ];
impl = {
  claude = import ./claude.nix { inherit lib; };
  flue = import ./flue.nix { inherit lib; };
};
```

Delete `modules/harness/opencode.nix` and `modules/harness/opencode-acp.sh`.

Update the write-order comment: Flue last still overwrites collected `services.json`.

- [ ] **Step 7: `layers/opencode`**

Create `layers/opencode/acp.sh` (same bytes as today's `modules/harness/opencode-acp.sh`):

```bash
#!/usr/bin/env bash
# OpenCode ACP service helper. Materialized at harness/opencode/acp.sh.
# OPENCODE_ACP_LISTEN is host:port (rebound by the runtime).
set -euo pipefail
listen="${OPENCODE_ACP_LISTEN:-127.0.0.1:4096}"
host="${listen%:*}"
port="${listen##*:}"
exec opencode acp --cwd /home/agent/workdir --hostname "$host" --port "$port"
```

Create `layers/opencode/files.nix`. This is the generator currently in `modules/harness/opencode.nix` (plugin, `kitToolsPlugin`, `mapProvider`, `exclusiveDeny`, `permissionCfg`, `opencodeJson`) **without** `serviceMode` / `harness.json` / `services.json`. It takes `{ lib, hooks, models, tools, disableNativeTools }` and returns `{ files = { "opencode.json" = str; "harness/opencode/opencode-kit-hooks.js" = plugin; ... kit-tools if any }; skillLinks = [ ".config/opencode/skills" ".agents/skills" ]; }`.

Do not gate files on `models.default != null`. Always emit `opencode.json` when the layer is stacked.

Create `layers/opencode/default.nix`:

```nix
{ lib, pkgs, config, ... }:
let
  stack = config.agent.stack;
  layers = config.agent.layers;
  models = lib.foldl'
    (acc: n:
      let m = layers.${n}.models;
      in {
        default = if m.default != null then m.default else acc.default;
        providers = acc.providers // m.providers;
      }
    )
    { default = null; providers = { }; }
    stack;
  tools = lib.foldl' (acc: n: acc // layers.${n}.tools) { } stack;
  hooks = lib.concatMap
    (n: map (h: h // { layer = n; }) layers.${n}.hooks)
    stack;
  disableNativeTools =
    config.agent.disableNativeTools
    || lib.any (n: layers.${n}.disableNativeTools) stack;
  generated = import ./files.nix {
    inherit lib hooks models tools disableNativeTools;
  };
  listen = "127.0.0.1:4096";
  generatedFiles = lib.mapAttrs
    (path: content: { source = pkgs.writeText (baseNameOf path) content; })
    generated.files;
  toolFiles = lib.mapAttrs'
    (name: t: {
      name = ".opencode/tools/${name}.ts";
      value = { source = t.source; };
    })
    tools;
in
{
  agent.layers.opencode = {
    enable = lib.mkDefault false;
    description = "OpenCode harness: CLI, ACP session service, vendor config from composed models/skills/hooks/tools.";
    depends = [ ];
    packages = [ pkgs.opencode ];
    skillLinks = generated.skillLinks;
    services.opencode = {
      command = [ "bash" "./harness/opencode/acp.sh" ];
      env.OPENCODE_ACP_LISTEN = listen;
      ready = { tcp = listen; timeoutMs = 60000; };
      work = { kind = "acp"; };
    };
    files = generatedFiles // toolFiles // {
      "harness/opencode/acp.sh".source = ./acp.sh;
    };
  };
}
```

Do not read `config.agent.layers.opencode.files` while defining `files` (recursion). Reading `stack`, sibling `models` / `tools` / `hooks`, and `config.agent.disableNativeTools` is fine.

Create `layers/opencode/flake.nix` like `layers/deepseek/flake.nix`:

```nix
{
  description = "rig layer: opencode — OpenCode CLI and ACP session service";
  outputs = { self, ... }: {
    kitLayers.opencode = import ./default.nix;
    kitLayerMeta.opencode = {
      name = "opencode";
      description = "OpenCode CLI, vendor config, and the warm ACP session service.";
      depends = [ ];
    };
  };
}
```

- [ ] **Step 8: DeepSeek, agents, umbrella**

`layers/deepseek/default.nix`: delete `packages = [ pkgs.opencode ];`. Update `layers/deepseek/AGENTS.md` so it no longer says it contributes `pkgs.opencode`.

`layers/secret-guard/default.nix` already lists `service:opencode`. Leave `harness:opencode` in place.

`agents/slack-agent/default.nix` and `agents/deepwriter/default.nix`: add `"opencode"` to `stack` (before `deepseek` is fine) and `layers.opencode.enable = true`.

`agents/slack-agent/flake.nix` and `agents/deepwriter/flake.nix`: import `../../layers/opencode/default.nix` in `layerModules`, and add `"opencode"` to the `kitAgent.stack` copy.

Root `flake.nix` `kitLayers` / `kitLayerMeta`: add `opencode` like the other layers.

Root catalog checks:

- slack-agent / deepwriter: `jq -e '.stack | index("opencode")'`. Keep permission / model / tool asserts. **Delete** the `OPENCODE_ACP_LISTEN` / `ready` / `command` / `privileged` on `harness.json` block `675ff73` added.
- `harness-modules`: devops / github-skill-demo must **not** have `opencode.json` or `acp.sh`. `harnesses == ["claude","flue"]`. deepwriter still has `opencode.json` (it stacks the layer).
- `flue-model-harness-order`: **no** `acp.sh` (OpenCode is not stacked). Keep Flue HTTP `harness.json` / `services.json`.
- Delete `opencode-acp-helper` from the root flake.

- [ ] **Step 9: Re-run Nix checks**

Run:

```bash
nix build ./modules/agent#checks.x86_64-linux.empty-harnesses \
  ./modules/agent#checks.x86_64-linux.opencode-layer \
  ./modules/agent#checks.x86_64-linux.opencode-deepseek \
  ./modules/agent#checks.x86_64-linux.flue-deepseek-no-opencode \
  ./modules/agent#checks.x86_64-linux.flue-opencode-overwrite \
  ./modules/agent#checks.x86_64-linux.opencode-acp-helper \
  ./modules/agent#checks.x86_64-linux.services-collect -L
```

Then umbrella:

```bash
nix build .#checks.x86_64-linux.slack-agent \
  .#checks.x86_64-linux.deepwriter-opencode \
  .#checks.x86_64-linux.harness-modules \
  .#checks.x86_64-linux.flue-model-harness-order -L
```

Expected: PASS.

- [ ] **Step 10: Commit**

```bash
git add layers/opencode modules/agent modules/harness layers/deepseek \
  layers/secret-guard agents/slack-agent agents/deepwriter flake.nix
git rm -f modules/harness/opencode.nix modules/harness/opencode-acp.sh
git commit -m "$(cat <<'EOF'
feat(layers): OpenCode is a stacked ACP session service

EOF
)"
```

---

### Task 2: ACP work client

**Files:**

- Create: `runtime/src/acp-work.ts`
- Create: `runtime/tests/acp-work.test.ts`
- Create: `runtime/tests/fake-acp-peer.ts`

**Interfaces:**

- Consumes: nothing from Task 1.
- Produces:

```ts
export type AcpPermissionOption = {
  optionId: string;
  name?: string;
  kind?: string;
};

export function selectPermissionOption(
  options: AcpPermissionOption[],
): AcpPermissionOption | undefined;

export type AcpWorkIo = {
  stdin: { write: (data: Uint8Array) => void; end?: () => void };
  stdout: ReadableStream<Uint8Array> | AsyncIterable<Uint8Array>;
};

export type AcpWorkResult = {
  code: number;
  stopReason: "end_turn" | "error";
  output: string;
  updates?: unknown[];
  streamedUpdates?: boolean;
};

export type AcpWorkClient = {
  sessionId: string;
  prompt: (
    message: string,
    opts?: {
      onUpdate?: (update: unknown) => void;
      timeoutMs?: number;
    },
  ) => Promise<AcpWorkResult>;
  close: () => void;
};

export async function connectAcpWork(
  io: AcpWorkIo,
  opts?: { handshakeTimeoutMs?: number },
): Promise<AcpWorkClient>;
```

- [ ] **Step 1: `fake-acp-peer.ts` and failing tests**

`runtime/tests/fake-acp-peer.ts`: two `TransformStream`s (client stdin → agent, agent stdout → client). Line-split NDJSON. Record `methods` and JSON-RPC error replies.

On `initialize`: reply `{ protocolVersion: 1 }`. Assert inbound params include `protocolVersion: 1`, `clientInfo.name === "rig-runtime"`, and no `clientCapabilities.fs` / `clientCapabilities.terminal`.

On `session/new`: reply `{ sessionId: "ses_test" }`. Assert `cwd === "/home/agent/workdir"` and `mcpServers === []`.

On `session/prompt`: run `onPrompt(send, respond)` then reply `promptResult` (default `{ stopReason: "end_turn" }`). `hangPrompt: true` never replies. Record `session/cancel`. Record permission results.

`runtime/tests/acp-work.test.ts`:

```ts
test("selectPermissionOption prefers the first allow_once or allow_always", () => {
  expect(
    selectPermissionOption([
      { optionId: "reject-once", kind: "reject_once" },
      { optionId: "allow-once", kind: "allow_once" },
    ])?.optionId,
  ).toBe("allow-once");
});

test("selectPermissionOption falls back to reject", () => {
  expect(
    selectPermissionOption([
      { optionId: "reject-always", kind: "reject_always" },
    ])?.optionId,
  ).toBe("reject-always");
});

test("connectAcpWork initializes and session/new", async () => {
  const peer = fakeAcpPeer();
  const client = await connectAcpWork(peer.clientIo);
  expect(peer.methods).toEqual(["initialize", "session/new"]);
  expect(client.sessionId).toBe("ses_test");
  client.close();
});

test("prompt forwards session/update and sets streamedUpdates", async () => {
  const peer = fakeAcpPeer({
    onPrompt: (send) => {
      send({
        jsonrpc: "2.0",
        method: "session/update",
        params: {
          sessionId: "ses_test",
          update: {
            sessionUpdate: "agent_thought_chunk",
            content: { type: "text", text: "hmm" },
          },
        },
      });
      send({
        jsonrpc: "2.0",
        method: "session/update",
        params: {
          sessionId: "ses_test",
          update: {
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: "hi" },
          },
        },
      });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  const seen: unknown[] = [];
  const result = await client.prompt("hello", { onUpdate: (u) => seen.push(u) });
  expect(result.stopReason).toBe("end_turn");
  expect(result.code).toBe(0);
  expect(result.streamedUpdates).toBe(true);
  expect(result.output).toBe("hi");
  expect(seen[0]).toEqual({
    sessionUpdate: "agent_thought_chunk",
    content: { type: "text", text: "hmm" },
  });
  client.close();
});

test("session/request_permission selects allow_once", async () => {
  const peer = fakeAcpPeer({
    onPrompt: (_send, respond) => {
      respond({
        jsonrpc: "2.0",
        id: 99,
        method: "session/request_permission",
        params: {
          sessionId: "ses_test",
          toolCall: { toolCallId: "call_1" },
          options: [
            { optionId: "reject-once", kind: "reject_once" },
            { optionId: "allow-once", kind: "allow_once" },
          ],
        },
      });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  await client.prompt("go");
  expect(peer.permissionOutcome).toEqual({
    outcome: { outcome: "selected", optionId: "allow-once" },
  });
  client.close();
});

test("unknown agent method is method-not-found", async () => {
  const peer = fakeAcpPeer({
    onPrompt: (_send, respond) => {
      respond({ jsonrpc: "2.0", id: 7, method: "fs/read_text_file", params: {} });
    },
  });
  const client = await connectAcpWork(peer.clientIo);
  await client.prompt("go");
  expect(peer.errors[0]).toMatchObject({ id: 7, error: { code: -32601 } });
  client.close();
});

test("timeout sends session/cancel and returns error", async () => {
  const peer = fakeAcpPeer({ hangPrompt: true });
  const client = await connectAcpWork(peer.clientIo);
  const result = await client.prompt("slow", { timeoutMs: 30 });
  expect(result.stopReason).toBe("error");
  expect(peer.methods).toContain("session/cancel");
  client.close();
});
```

- [ ] **Step 2: Run tests, confirm they fail**

Run: `bun test runtime/tests/acp-work.test.ts`

Expected: FAIL (module missing).

- [ ] **Step 3: Implement `runtime/src/acp-work.ts`**

NDJSON reader on `stdout`. Write JSON lines plus `\n` to `stdin` with incrementing numeric `id`.

Handshake (timeout default 30_000 ms; throw on failure):

1. `{ method: "initialize", params: { protocolVersion: 1, clientInfo: { name: "rig-runtime" } } }`
2. `{ method: "session/new", params: { cwd: "/home/agent/workdir", mcpServers: [] } }`

Store returned `sessionId`.

While `session/prompt` is in flight:

- notification `session/update` → `onUpdate(params.update)`, collect into `updates`
- request `session/request_permission` → `selectPermissionOption`. Reply `{ result: { outcome: { outcome: "selected", optionId } } }`. If no option, `{ result: { outcome: { outcome: "cancelled" } } }`.
- any other request with `id` → `{ error: { code: -32601, message: "Method not found" } }`
- response matching the prompt `id` → resolve

`prompt` params: `{ sessionId, prompt: [{ type: "text", text: message }] }`.

`stopReason === "end_turn"` → `{ code: 0, stopReason: "end_turn", streamedUpdates: true, updates, output: concatenated agent_message_chunk text }`. Anything else, JSON-RPC error, or missing result → `error`.

Always set `streamedUpdates: true` on a completed prompt (even if there were no updates) so `completeSessionTurn` does not dump stdout.

Timeout: reply `{ outcome: { outcome: "cancelled" } }` to pending permission ids, send notification `{ method: "session/cancel", params: { sessionId } }` (no `id`), resolve `{ code: 1, stopReason: "error", output: "acp work timeout" }`.

`close()` calls `stdin.end?.()`.

`selectPermissionOption`: first option whose `kind` is `allow_once` or `allow_always`; else first `reject_once` / `reject_always`.

- [ ] **Step 4: Run tests, confirm they pass**

Run: `bun test runtime/tests/acp-work.test.ts`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime/src/acp-work.ts runtime/tests/acp-work.test.ts runtime/tests/fake-acp-peer.ts
git commit -m "$(cat <<'EOF'
feat(runtime): ACP stdio client for session work

EOF
)"
```

---

### Task 3: Wire services and the harness runner

**Files:** `runtime/src/session-services.ts`, `runtime/tests/session-services.test.ts`, `runtime/src/harness-runner.ts`, `runtime/tests/harness-runner.test.ts`

Do not modify `runtime/src/session-turn.ts`. Main already queues ACP, nix create, and trigger prompts through `enqueueSessionTurn`. ACP `onUpdate` already lands on the bridge there. Task 3 only makes `runSessionHarness` return ACP results with `streamedUpdates`.

**Consumes:** `connectAcpWork`, `AcpWorkClient` from Task 2; `fakeAcpPeer` from `runtime/tests/fake-acp-peer.ts`.

**Produces:** `ServiceWorkAcp = { kind: "acp" }`; `primaryWorkService` returns http or acp; `getAcpWork` / `registerAcpWork`; `runSessionHarness` delivers ACP work.

- [ ] **Step 1: Write failing tests**

`runtime/tests/session-services.test.ts`, keep the existing HTTP `svc-out` Process test.

```ts
test("rebindService rewrites OPENCODE_ACP_LISTEN and ready.tcp", () => {
  const rebound = rebindService(
    {
      command: ["bash", "./harness/opencode/acp.sh"],
      env: { OPENCODE_ACP_LISTEN: "127.0.0.1:4096" },
      ready: { tcp: "127.0.0.1:4096", timeoutMs: 60000 },
      work: { kind: "acp" },
    },
    54321,
  );
  expect(rebound.env?.OPENCODE_ACP_LISTEN).toBe("127.0.0.1:54321");
  expect(rebound.ready?.tcp).toBe("127.0.0.1:54321");
  expect(rebound.work).toEqual({ kind: "acp" });
});

test("primaryWorkService returns acp when no http work exists", () => {
  expect(
    primaryWorkService({
      services: {
        opencode: {
          command: ["opencode", "acp"],
          work: { kind: "acp" },
        },
      },
    })?.work,
  ).toEqual({ kind: "acp" });
});
```

ACP spawn tests need a live TCP listener (same pattern as `startSessionServices spawns command and waits for ready`) plus `fakeAcpPeer()` as the `Bun.spawn` result:

```ts
{
  pid: 31,
  exited: new Promise<number>(() => {}),
  unref: () => {},
  stdin: peer.agentStdinSink,
  stdout: peer.clientIo.stdout,
  stderr: new Response("boot\n").body,
}
```

Wire `peer.clientIo.stdin.write` to the agent's reader. After `startSessionServices`:

- `getAcpWork(session.id)` is defined
- Process backlog has `boot\n` with `category: "service"`
- Process backlog does **not** contain `"initialize"` / `"jsonrpc"`
- `writeAgentStdin(session.id, bytes)` is `false`

Handshake failure (peer never replies to `initialize`): `startSessionServices` throws.

`runtime/tests/harness-runner.test.ts`:

```ts
test("runSessionHarness delivers ACP work through the session client", async () => {
  const home = mkdtempSync(join(tmpdir(), "home-"));
  writeFileSync(join(home, "harness.json"), JSON.stringify({ mode: "service" }));
  writeFileSync(
    join(home, "services.json"),
    JSON.stringify({
      services: {
        opencode: {
          command: ["bash", "./harness/opencode/acp.sh"],
          work: { kind: "acp" },
        },
      },
    }),
  );
  const session = { id: "sess-acp", /* fs.homeDir = home, ... */ };
  registerAcpWork(session.id, {
    sessionId: "ses_test",
    prompt: async (message, opts) => {
      expect(message).toBe("ping");
      opts?.onUpdate?.({
        sessionUpdate: "agent_thought_chunk",
        content: { type: "text", text: "hmm" },
      });
      return {
        code: 0,
        stopReason: "end_turn",
        output: "",
        streamedUpdates: true,
        updates: [
          {
            sessionUpdate: "agent_thought_chunk",
            content: { type: "text", text: "hmm" },
          },
        ],
      };
    },
    close: () => {},
  });
  const seen: unknown[] = [];
  const result = await runSessionHarness(
    session,
    { prompt: "ping" },
    { onUpdate: (u) => seen.push(u) },
  );
  expect(result.streamedUpdates).toBe(true);
  expect(result.stopReason).toBe("end_turn");
  expect(seen[0]).toMatchObject({ sessionUpdate: "agent_thought_chunk" });
});
```

Keep `runSessionHarness posts to services.json work URL when mode is service` green.

Keep `forwards attach stdin to the agent process` in `attach-runtime.test.ts` (that fixture has **no** `work` field).

- [ ] **Step 2: Run tests, confirm they fail**

Run: `bun test runtime/tests/session-services.test.ts runtime/tests/harness-runner.test.ts`

Expected: FAIL (ACP cases).

- [ ] **Step 3: Types and `primaryWorkService`**

```ts
export type ServiceWorkHttp = { kind: "http"; url: string };
export type ServiceWorkAcp = { kind: "acp" };
export type ServiceWork = ServiceWorkHttp | ServiceWorkAcp;
```

`primaryWorkService`: first service whose `work?.kind` is `"http"` or `"acp"`.

`rebindService`: only rewrite `work.url` when `kind === "http"`. Env + `ready.tcp` already swap the `host:port` string, which covers `OPENCODE_ACP_LISTEN`.

- [ ] **Step 4: Spawn stdio**

In `startSessionServices`, after `Bun.spawn`:

- Always pump **stderr** to Process `service`.
- If `service.work?.kind === "acp"`: do **not** pump stdout. After TCP ready, `connectAcpWork({ stdin: child.stdin, stdout: child.stdout })` and `registerAcpWork(session.id, client)`. Handshake failure throws (session create fails).
- Else: pump stdout as today.
- Register `stdinBySession` only when `!service.work`. Today's condition `service.work || !stdinBySession.has` is the opposite of the spec. Work services (HTTP or ACP) never take attach stdin. `opencode acp` still needs stdin held open via the ACP client's writes, not via attach.

On child exit: `unregisterAcpWork(session.id)`. `stopSessionServices` calls `getAcpWork(id)?.close()` then kills PIDs.

Export `getAcpWork` / `registerAcpWork` / `unregisterAcpWork` from `session-services.ts`. Keep stdin open for the session lifetime (`close()` only on stop).

- [ ] **Step 5: `runSessionHarness` ACP branch**

In the `harness.mode === "service"` branch, after `primaryWorkService`:

```ts
if (svc.work?.kind === "acp") {
  const client = getAcpWork(session.id);
  if (!client) {
    return {
      code: 1,
      stopReason: "error",
      output: `no ACP work client for session ${session.id}`,
    };
  }
  return await client.prompt(message, {
    onUpdate: deps.onUpdate,
    timeoutMs: serviceWorkTimeoutMs(),
  });
}
if (svc.work?.kind !== "http") {
  throw new Error("no http or acp work service in services.json");
}
// existing deliverHttpWork
```

- [ ] **Step 6: Run runtime tests**

Run:

```bash
bun test runtime/tests/acp-work.test.ts \
  runtime/tests/session-services.test.ts \
  runtime/tests/harness-runner.test.ts \
  runtime/tests/session-turn.test.ts \
  runtime/tests/acp.test.ts \
  runtime/tests/webhooks-prompt.test.ts \
  runtime/tests/attach-runtime.test.ts
```

Expected: PASS. Flue HTTP path unchanged. `enqueueSessionTurn` still calls `runSessionHarness` with `onUpdate`; thought updates reach `completeSessionTurn` via existing `streamedUpdates`.

- [ ] **Step 7: Commit**

```bash
git add runtime/src/session-services.ts runtime/src/harness-runner.ts runtime/tests
git commit -m "$(cat <<'EOF'
feat(runtime): deliver session work over child ACP

EOF
)"
```

---

### Task 4: Version and docs

**Files:** `runtime/package.json`, `AGENTS.md`, optionally `docs/superpowers/specs/2026-09-07-flue-session-service-design.md` (one-line non-goal amendment).

- [ ] **Step 1: Bump version**

Read `runtime/package.json` `version` and bump the patch by one.

- [ ] **Step 2: AGENTS.md**

Product shape: OpenCode is `layers/opencode` (CLI + vendor files + `services.opencode`). Claude stays a module under `modules/harness/`. Materialize still applies remaining harness modules. Agents that should run OpenCode stack `opencode` (slack-agent, deepwriter). The 2026-09-01 ban on layer `opencode.json` does not apply to the OpenCode layer.

Harness table: drop the OpenCode row from `modules/harness/`; describe OpenCode as a layer that installs `.config/opencode/skills`, `.agents/skills`, `opencode.json`, hooks plugin, kit-tools.

Capabilities: add `services` (collected like `mcp`; materialize writes `services.json`; `work.kind` `http` or `acp`).

secretGuard learned fact: default privileged includes `service:opencode` as well as `harness:opencode` and `harness:claude`.

Doc index: add `docs/superpowers/specs/2026-09-13-opencode-acp-session-service-design.md`.

Attach: OpenCode ACP sessions have no harness TTY; `rig attach` is Process (stderr / trigger), same as Flue.

Nix table: materialize writes collected `services.json`; do not reimplement that in TypeScript.

If you touch the Flue spec, change the non-goal "Making OpenCode/Claude into session services" to Claude-only (the OpenCode spec already supersedes it).

- [ ] **Step 3: Tests still pass**

Run: `bun test runtime/tests/acp-work.test.ts runtime/tests/session-services.test.ts runtime/tests/harness-runner.test.ts`

Expected: PASS (`RUNTIME_VERSION` reads package.json).

- [ ] **Step 4: Commit**

```bash
git add runtime/package.json AGENTS.md docs/superpowers/specs/2026-09-07-flue-session-service-design.md
git commit -m "$(cat <<'EOF'
chore(release): OpenCode ACP session work

EOF
)"
```

Use the actual new version in the subject if you know it (`chore(release): 0.4.14 OpenCode ACP session work`).

---

## Spec coverage

| Spec | Task |
|---|---|
| `layers/opencode` owns CLI, `acp.sh`, vendor files, `services.opencode` | 1 |
| `modules/harness/opencode.nix` / `run.sh` gone | 1 |
| Engine collects `services`; later `work` wins | 1 |
| Materialize `services.json` / `{ "mode": "service" }` | 1 |
| Flue overwrite still wins | 1 |
| `empty-harnesses` has no `opencode.json` | 1 |
| `deepseek` drops `pkgs.opencode` | 1 |
| slack-agent / deepwriter stack `opencode` | 1 |
| No `OPENCODE_ACP_LISTEN` in the root flake | 1 |
| `service:opencode` privileged | 1 (already in secretGuard) |
| `--port` only in `acp.sh` | 1 |
| Handshake on create | 2, 3 |
| `session/prompt` + `session/update` → `onUpdate` + `streamedUpdates` | 2, 3 |
| Auto-allow permissions | 2 |
| Method-not-found | 2 |
| Timeout + `session/cancel` | 2 |
| stdout not Process; attach no ACP stdin | 3 |
| Runner harness-agnostic | 3 |
| Version bump | 4 |
| Claude / `session/load` / TUI / website | out of scope |
