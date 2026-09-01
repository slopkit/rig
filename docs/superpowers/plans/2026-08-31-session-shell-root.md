# Session shell root (bwrap + devenv) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `kit shell <session>` and `kit attach` enter a Firecracker-shaped session filesystem: devenv-evaluated root at `/`, materialized agent home at `/home/agent`, workdir at `/home/agent/workdir`, all via bubblewrap on the `nix` backend.

**Architecture:** On `sessions create`, the runtime prepares a per-session volume tree (home + workdir + root pointer), seeds home from Nix materialize, and records mounts on the session. `kit shell` and attach PTY both `bwrap` into that root. Layers contribute full devenv options via statically imported modules + `mkIf` (no dynamic `imports = config.…`).

**Tech Stack:** Bun/TypeScript (`kit`, `runtime`), Nix (`buildFHSEnv` / `buildEnv`), bubblewrap, devenv (authoring + package closure).

**Spec:** [`docs/superpowers/specs/2026-08-31-kit-shell-session-root-design.md`](../specs/2026-08-31-kit-shell-session-root-design.md)

## Global Constraints

- Layout inside root: `/` = env root; `$HOME=/home/agent`; workdir always `/home/agent/workdir`; materialize flattened at `/home/agent` (no `.agent` wrapper).
- Home persistence model matches Firecracker later: guest-visible **volume** for `/home/agent`; nix/bwrap binds that volume.
- `enterShell` and layer processes run **inside** the root, not on the host.
- Attach and shell share one filesystem view **this milestone**.
- Nix owns composition/materialize; TypeScript must not reimplement merge.
- Conventional commits; push `main`; no PRs unless asked.
- Do not commit secrets or `node_modules`.

## Resolved API / paths

**Workdir on create (JSON body + CLI):**

```ts
type WorkdirSpec =
  | { kind: "host"; path: string }           // bind host path
  | { kind: "clone"; url: string; ref?: string }  // git clone into session workdir volume
  | { kind: "persistent"; name: string };    // reuse $KIT_DATA/workdirs/<name>
```

CLI:

```bash
kit sessions create --agent unslop-sample --name unslop \
  --workdir-host /path/to/project
# or --workdir-clone https://git… [--workdir-ref main]
# or --workdir-persistent my-project
```

Default if omitted: `{ kind: "persistent", name: "<session-id>" }` (empty workdir volume).

**On-disk (nix backend — FC-isomorphic):**

```
$XDG_DATA_HOME/kit/sessions/<session-id>/   # or $KIT_DATA_DIR/sessions/…
  meta.json          # mounts + agent + workdir spec
  home/              # VOLUME → /home/agent (seeded from materialize)
  workdir/           # used for clone + persistent; host kind ignores this dir
  root-path          # text file: absolute Nix store path of FHS/session root
```

Firecracker later: `home/` contents become the guest disk for `/home/agent`; same relative layout.

## File map

```
runtime/src/session-fs.ts          # NEW: paths, seed home, prepare workdir
runtime/src/bwrap.ts               # NEW: build bwrap argv for session enter
runtime/src/backends/types.ts      # extend SessionSpec/Record
runtime/src/backends/nix.ts        # create: prepare fs, pin root, seed home
runtime/src/handlers/sessions.ts   # accept workdir
runtime/src/attach.ts              # PTY via bwrap into session root
runtime/src/sessions.ts            # pass workdir through
runtime/tests/session-fs.test.ts   # NEW
runtime/tests/bwrap.test.ts        # NEW
runtime/tests/attach-*.ts          # update

kit/src/lib/runtime-client.ts      # workdir on create; RuntimeSession fields
kit/src/index.ts                   # shell → session; sessions create flags; kit devenv
kit/src/lib/session-shell.ts       # NEW: local bwrap enter for `kit shell`
kit/tests/…

modules/agent/session-root.nix     # NEW: buildFHSEnv from agent packages
modules/agent/lib.nix              # export sessionRoot helper
modules/agent/layer.nix            # document devenv subset via layer file mkIf
modules/agent/materialize.nix      # optional: note home seeding (no .agent prefix)
flake.nix                          # packages.agents-*-root + check
layers/shell/…                     # ensure bash in root
devenv.nix / README / AGENTS.md    # kit shell vs kit devenv
docs/superpowers/specs/2026-08-31-…  # mark Accepted
```

---

### Task 1: Session filesystem helpers (paths + workdir prepare)

**Files:**
- Create: `runtime/src/session-fs.ts`
- Create: `runtime/tests/session-fs.test.ts`
- Modify: `runtime/src/backends/types.ts`

**Interfaces:**
- Produces:
  - `export type WorkdirSpec = { kind: "host"; path: string } | { kind: "clone"; url: string; ref?: string } | { kind: "persistent"; name: string }`
  - `export type SessionFsLayout = { sessionDir: string; homeDir: string; workdirDir: string; rootPathFile: string; metaFile: string }`
  - `export function kitDataDir(): string` — `$KIT_DATA_DIR` or `$XDG_DATA_HOME/kit` or `~/.local/share/kit`
  - `export function sessionFsLayout(sessionId: string): SessionFsLayout`
  - `export async function prepareSessionFs(input: { sessionId: string; workdir: WorkdirSpec; rootStorePath: string; materializeStorePath: string }): Promise<{ homeDir: string; workdirHostPath: string; rootStorePath: string }>`
    - Creates dirs; writes `root-path`; copies/rsync materialize → `home/` (do not create `home/workdir`); prepares workdir host path per kind; writes `meta.json`
  - Extends `SessionSpec` / `SessionRecord` with `workdir: WorkdirSpec` and `fs?: { homeDir: string; workdirHostPath: string; rootStorePath: string }`

- [ ] **Step 1: Write failing tests for layout + host workdir**

```ts
// runtime/tests/session-fs.test.ts
import { describe, expect, test, beforeEach, afterEach } from "bun:test";
import { mkdtempSync, rmSync, existsSync, writeFileSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { kitDataDir, sessionFsLayout, prepareSessionFs } from "../src/session-fs.ts";

describe("session-fs", () => {
  let data: string;
  beforeEach(() => {
    data = mkdtempSync(join(tmpdir(), "kit-data-"));
    process.env.KIT_DATA_DIR = data;
  });
  afterEach(() => {
    rmSync(data, { recursive: true, force: true });
    delete process.env.KIT_DATA_DIR;
  });

  test("layout paths under KIT_DATA_DIR/sessions/<id>", () => {
    const l = sessionFsLayout("abc");
    expect(l.sessionDir).toBe(join(data, "sessions", "abc"));
    expect(l.homeDir).toBe(join(data, "sessions", "abc", "home"));
    expect(l.workdirDir).toBe(join(data, "sessions", "abc", "workdir"));
  });

  test("prepareSessionFs seeds home from materialize and binds host workdir", async () => {
    const mat = mkdtempSync(join(tmpdir(), "mat-"));
    writeFileSync(join(mat, "stack.json"), '{"name":"t"}');
    mkdirSync(join(mat, "skills"), { recursive: true });
    const hostWd = mkdtempSync(join(tmpdir(), "wd-"));
    writeFileSync(join(hostWd, "README"), "hi");
    const root = mkdtempSync(join(tmpdir(), "root-"));
    const prepared = await prepareSessionFs({
      sessionId: "s1",
      workdir: { kind: "host", path: hostWd },
      rootStorePath: root,
      materializeStorePath: mat,
    });
    expect(existsSync(join(prepared.homeDir, "stack.json"))).toBe(true);
    expect(existsSync(join(prepared.homeDir, "workdir"))).toBe(false);
    expect(prepared.workdirHostPath).toBe(hostWd);
    expect(readFileSync(sessionFsLayout("s1").rootPathFile, "utf8").trim()).toBe(root);
  });
});
```

- [ ] **Step 2: Run test — expect FAIL (module missing)**

Run: `cd /workspace && bun test runtime/tests/session-fs.test.ts`  
Expected: FAIL cannot find module `session-fs.ts`

- [ ] **Step 3: Implement `session-fs.ts` + extend types**

```ts
// runtime/src/session-fs.ts — implement kitDataDir, sessionFsLayout, prepareSessionFs
// - copy materialize with fs.cpSync(mat, home, { recursive: true })
// - for kind host: workdirHostPath = path (must exist)
// - for kind persistent: workdirHostPath = join(kitDataDir(), "workdirs", name); mkdir
// - for kind clone: workdirHostPath = layout.workdirDir; Bun.spawn(["git","clone", …]) into it
// - write meta.json with workdir + paths
```

```ts
// backends/types.ts — add WorkdirSpec import/define; SessionSpec.workdir?; SessionRecord.fs?
```

- [ ] **Step 4: Run tests — expect PASS**

Run: `cd /workspace && bun test runtime/tests/session-fs.test.ts`  
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add runtime/src/session-fs.ts runtime/tests/session-fs.test.ts runtime/src/backends/types.ts
git commit -m "feat(runtime): session home/workdir volume layout for nix backend"
git push -u origin main
```

---

### Task 2: Nix session root package (`buildFHSEnv`)

**Files:**
- Create: `modules/agent/session-root.nix`
- Modify: `modules/agent/lib.nix` — export `sessionRootAgent`
- Modify: `agents/unslop-sample/flake.nix` — `packages.<system>.root`
- Modify: `flake.nix` — re-export `agents-unslop-sample-root` + check

**Interfaces:**
- Produces: `lib.sessionRootAgent { layerModules; agentModule }` → derivation with FHS-ish root containing layer packages (at least `bash`, `coreutils`) under `/bin` etc.
- Consumes: same modules as `materializeAgent`

- [ ] **Step 1: Write flake check expecting root has `/bin/bash`**

In `flake.nix` checks, add `unslop-sample-root`:

```nix
unslop-sample-root = pkgs.runCommand "check-unslop-sample-root" {
  root = agentUnslop.packages.${system}.root;
} ''
  set -euo pipefail
  [ -e "$root/bin/bash" ] || [ -e "$root/usr/bin/bash" ]
  touch "$out"
'';
```

(Wire `packages.root` in agent flake in step 3; check will fail until then.)

- [ ] **Step 2: Run check — expect FAIL missing `.root`**

Run: `cd /workspace && nix build .#checks.x86_64-linux.unslop-sample-root --no-link`  
Expected: FAIL attribute missing

- [ ] **Step 3: Implement session-root.nix + wire packages**

```nix
# modules/agent/session-root.nix
{ pkgs, lib, agent }:
let
  stackLayers = map (n: agent.layers.${n}) agent.stack;
  allPackages = lib.unique (lib.concatMap (l: l.packages) stackLayers);
in
pkgs.buildFHSEnv {
  name = "kit-agent-${agent.name}-root";
  targetPkgs = _: allPackages ++ [ pkgs.bashInteractive pkgs.coreutils pkgs.bwrap ];
  runScript = "bash";
}
```

Export via `lib.sessionRootAgent` mirroring `materializeAgent`. Agent flake:

```nix
root = sessionRoot { inherit pkgs; harness = ""; }; # or lib.sessionRootAgent { … }
```

Note: `buildFHSEnv` returns an env with a launcher; for bwrap binds we need the **FHS tree**. Prefer `pkgs.buildFHSEnv { … }` and use `${fhs}/rootfs` if available in nixpkgs version, **or** `pkgs.buildEnv { paths = allPackages; }` as `/` bind plus documented FHS follow-up. **Pick `buildEnv` named `kit-agent-*-root` with `pathsToLink = [ "/bin" "/usr" "/lib" "/etc" ]` if `buildFHSEnv` rootfs path is awkward** — still bind that store path as `/` in bwrap with `--ro-bind root /` and ensure `/bin/bash` exists. Document choice in commit message.

- [ ] **Step 4: Re-run check — expect PASS**

Run: `cd /workspace && nix build .#checks.x86_64-linux.unslop-sample-root --no-link`  
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add modules/agent/session-root.nix modules/agent/lib.nix agents/unslop-sample/flake.nix flake.nix
git commit -m "feat(nix): session root derivation from layer packages"
git push -u origin main
```

---

### Task 3: Nix backend create prepares session FS

**Files:**
- Modify: `runtime/src/backends/nix.ts`
- Modify: `runtime/src/sessions.ts`
- Modify: `runtime/src/handlers/sessions.ts`
- Modify: `runtime/src/server.ts` (if create body typing lives there)
- Create: `runtime/tests/nix-session-fs.test.ts`

**Interfaces:**
- Consumes: `prepareSessionFs`, `WorkdirSpec`
- Produces: `SessionRecord.fs` populated; create accepts `workdir`
- Helper: `async function resolveAgentOutputs(workspaceRoot: string, agent: string): Promise<{ materialize: string; root: string }>` — runs `nix build .#agents-<agent> -o /tmp/…` and `nix build .#agents-<agent>-root -o /tmp/…` **or** reads existing store via `nix build --print-out-paths`

- [ ] **Step 1: Write failing test — create session returns fs.homeDir with stack.json**

```ts
// Use SessionStore + createNixBackend with KIT_DATA_DIR tmp;
// mock resolveAgentOutputs by injecting deps OR set workspace with prebuilt paths via env KIT_TEST_MATERIALIZE / KIT_TEST_ROOT
```

Prefer dependency injection on nix backend:

```ts
export function createNixBackend(opts: {
  workspaceRoot?: string;
  resolveOutputs?: (agent: string) => Promise<{ materialize: string; root: string }>;
}): Backend
```

Test supplies temp materialize + root dirs.

- [ ] **Step 2: Run test — expect FAIL until create wires prepareSessionFs**

- [ ] **Step 3: Implement nix create path**

```ts
async create(spec: SessionSpec): Promise<SessionRecord> {
  const workdir = spec.workdir ?? { kind: "persistent", name: spec.id };
  const outputs = await resolveOutputs(spec.agent);
  const prepared = await prepareSessionFs({
    sessionId: spec.id,
    workdir,
    rootStorePath: outputs.root,
    materializeStorePath: outputs.materialize,
  });
  return {
    ...spec,
    workdir,
    fs: prepared,
    status: "running",
    createdAt: new Date().toISOString(),
    attachUrl: `/v1/sessions/${spec.id}/attach`,
    acpUrl: `/v1/sessions/${spec.id}/acp`,
    sandbox: applySandboxPolicy(workspaceRoot, "nix"),
  };
}
```

Default `resolveOutputs`: `nix build "${workspaceRoot}#agents-${agent}" --print-out-paths` and `…#agents-${agent}-root`.

Handler: parse `body.workdir`; validate host path exists for `kind:"host"`.

- [ ] **Step 4: Tests PASS**

- [ ] **Step 5: Commit**

```bash
git commit -m "feat(runtime): nix session create seeds home volume and pins root"
git push -u origin main
```

---

### Task 4: bwrap enter helper

**Files:**
- Create: `runtime/src/bwrap.ts`
- Create: `runtime/tests/bwrap.test.ts`

**Interfaces:**
- Produces:
  - `export function bwrapEnterArgs(opts: { rootStorePath: string; homeDir: string; workdirHostPath: string; command: string[]; clearEnv?: boolean }): string[]`
  - Returns full argv starting with `bwrap` (or absolute bwrap from PATH)
  - Always sets `--bind homeDir /home/agent`, `--bind workdirHostPath /home/agent/workdir`, `--ro-bind rootStorePath /` (plus minimal `/proc` `/dev` `/sys` as needed), `--chdir /home/agent/workdir`, `--setenv HOME /home/agent`

```ts
export function bwrapEnterArgs(opts: {
  rootStorePath: string;
  homeDir: string;
  workdirHostPath: string;
  command: string[];
}): string[] {
  return [
    "bwrap",
    "--ro-bind", opts.rootStorePath, "/",
    "--bind", opts.homeDir, "/home/agent",
    "--bind", opts.workdirHostPath, "/home/agent/workdir",
    "--dev", "/dev",
    "--proc", "/proc",
    "--chdir", "/home/agent/workdir",
    "--setenv", "HOME", "/home/agent",
    "--setenv", "PATH", "/bin:/usr/bin",
    ...opts.command,
  ];
}
```

- [ ] **Step 1: Unit test argv shape**

- [ ] **Step 2: FAIL then implement PASS**

- [ ] **Step 3: Optional integration** — if `bwrap` exists, spawn `bwrap … -- /bin/bash -c 'echo $HOME; pwd'` and expect `/home/agent` and `/home/agent/workdir`

- [ ] **Step 4: Commit**

```bash
git commit -m "feat(runtime): bwrap argv builder for session root enter"
git push -u origin main
```

---

### Task 5: Attach PTY uses session bwrap

**Files:**
- Modify: `runtime/src/attach.ts`
- Modify: `runtime/tests/attach-ws.test.ts`
- Modify: `runtime/tests/attach-runtime.test.ts` (keep override tests; add session.fs path)

**Interfaces:**
- Consumes: `session.fs`, `bwrapEnterArgs`
- `openAttachPty(ws, session)` uses `session.fs` when present; else legacy host PATH fallback for old sessions
- Debug overrides: `KIT_ATTACH_SHELL` still forces command inside bwrap when fs present

- [ ] **Step 1: Extend attach-ws test** — create session with injected fs dirs; script `echo $HOME; pwd; test -f $HOME/stack.json; exit` via attach client; expect `/home/agent` in output

- [ ] **Step 2: Implement openAttachPty spawn**

```ts
const cmd = session.fs
  ? bwrapEnterArgs({
      rootStorePath: session.fs.rootStorePath,
      homeDir: session.fs.homeDir,
      workdirHostPath: session.fs.workdirHostPath,
      command: ["script", "-qfc", 'exec /bin/bash --noprofile --norc -i', "/dev/null"],
    })
  : [ /* legacy env SHELL=… script … */ ];
Bun.spawn(cmd, { stdin: "pipe", stdout: "pipe", stderr: "ignore" });
```

(Adjust `script`/`bwrap` nesting so PTY allocation still works — prefer `bwrap … -- script -qfc '…' /dev/null` or `bwrap … -- /bin/bash -i` if script unnecessary inside bwrap; verify in test.)

- [ ] **Step 3: Tests PASS**

- [ ] **Step 4: Commit**

```bash
git commit -m "feat(runtime): attach PTY enters session bwrap root"
git push -u origin main
```

---

### Task 6: Kit CLI — sessions create workdir + `kit shell <session>`

**Files:**
- Modify: `kit/src/lib/runtime-client.ts`
- Create: `kit/src/lib/session-shell.ts`
- Modify: `kit/src/index.ts`
- Create: `kit/tests/cli/session-shell.test.ts` (argv/unit) + update client tests
- Modify: `README.md`

**Interfaces:**
- `RuntimeClient.createSession` accepts `workdir?: WorkdirSpec`
- `RuntimeSession` includes `workdir?` and `fs?`
- `kit shell <session>` → `ensureRuntimeBackground` → `client.get(session)` → require `fs` → `exec bwrapEnterArgs(…, ["/bin/bash", "-i"])` with `replace: true` (local bwrap; same mounts as runtime)
- Rename old devenv shell: `kit devenv [<profile>]` (former `kit shell` behavior)
- USAGE text updated

- [ ] **Step 1: Failing parse/USAGE test or client create body test for workdir**

- [ ] **Step 2: Implement flags**

```ts
// sessions create
const host = takeFlag(…, "--workdir-host");
const clone = takeFlag(…, "--workdir-clone");
const persistent = takeFlag(…, "--workdir-persistent");
const ref = takeFlag(…, "--workdir-ref");
// exactly one kind; build WorkdirSpec
```

- [ ] **Step 3: `session-shell.ts` + switch case `shell`**

```ts
case "shell": {
  const id = args[0];
  if (!id) { console.error("error: kit shell requires a session name or id"); process.exit(1); }
  await ensureRuntimeBackground({ root });
  const session = await runtimeFromEnv().get(id);
  await enterSessionShell(session); // bwrap exec
  break;
}
case "devenv": {
  const profile = args[0] ?? "devops";
  await runDevenv(root, ["--profile", profile, "--secretspec-provider", "dotenv", "shell"], { replace: true });
  break;
}
```

- [ ] **Step 4: Manual smoke (document in commit)**

```bash
bun run rig -- compose unslop-sample
bun run rig -- sessions create --agent unslop-sample --name unslop --workdir-host "$PWD"
bun run rig -- shell unslop   # should show HOME=/home/agent
```

- [ ] **Step 5: Commit + push**

```bash
git commit -m "feat(kit): shell enters session root; devenv subcommand for host profile"
git push -u origin main
```

---

### Task 7: Layers contribute devenv options (`mkIf`, no dynamic imports)

**Files:**
- Modify: `modules/agent/layer.nix` — docs for devenv subset
- Modify: `layers/shell/default.nix` or add example on `unslop-sample` / a small `layers/python-demo` **only if needed for test** — prefer documenting + one real `mkIf` in an existing sample layer
- Modify: `modules/agent/default.nix` — clarify packages still merged; devenv options come from layer files’ top-level `config = mkIf …`
- Modify: `AGENTS.md` — layer capability text
- Optional check: agent with `python3` on packages when layer enables python-ish option

**Pattern to use in a layer file:**

```nix
{ config, lib, pkgs, ... }:
{
  agent.layers.mylayer = {
    enable = lib.mkDefault false;
    packages = [ pkgs.python311 ];
  };

  # Full devenv subset — static import, gated by enable (NOT imports = config.…)
  config = lib.mkIf config.agent.layers.mylayer.enable {
    languages.python.enable = true;
    languages.python.version = "3.11.3";
  };
}
```

Session root still built from **packages** list in Task 2; document that language modules must also put tools on `packages` **or** follow-up task extends `session-root.nix` to read devenv `config.packages` via a devenv-eval wrapper. **This task:** land the `mkIf` pattern + ensure python package appears in unslop or a tiny profile so FHS root contains `python3`.

- [ ] **Step 1: Add minimal layer or extend sample with python package + mkIf languages.python**

- [ ] **Step 2: `nix build .#agents-…-root` and test `-e bin/python3` or similar**

- [ ] **Step 3: Commit**

```bash
git commit -m "feat(layers): devenv options via mkIf; document full devenv subset"
git push -u origin main
```

---

### Task 8: In-root processes (MCP) stub on session start

**Files:**
- Create: `runtime/src/session-processes.ts`
- Modify: `runtime/src/backends/nix.ts` — after prepare, start process supervisor inside bwrap (phase 1: record intent + spawn one smoke process if `mcp.json` has servers; or start `sleep infinity` keeper)
- Create: `runtime/tests/session-processes.test.ts`

**Interfaces:**
- `startSessionProcesses(session): Promise<void>` — reads `homeDir/mcp.json`; for each server, `bwrapEnterArgs({ command: [command, …args] })` detached; track PIDs on session or side map; kill on stop
- Spec requirement: processes run inside root, not host — enforce via bwrap

- [ ] **Step 1: Test that starter uses bwrap argv containing `--bind` home and does not spawn bare host command**

- [ ] **Step 2: Implement + wire stop()**

- [ ] **Step 3: Commit**

```bash
git commit -m "feat(runtime): start session MCP processes inside bwrap root"
git push -u origin main
```

---

### Task 9: Docs + mark spec Accepted

**Files:**
- Modify: `docs/superpowers/specs/2026-08-31-kit-shell-session-root-design.md` — Status: Accepted; fill former open points with Resolved API section pointing here
- Modify: `README.md` — quickstart for session shell/attach
- Modify: `AGENTS.md` — shell/attach/session FS bullets

- [ ] **Step 1: Update docs**

- [ ] **Step 2: Commit**

```bash
git commit -m "docs: accept session shell root design; update quickstart"
git push -u origin main
```

---

## Spec coverage checklist

| Spec requirement | Task |
|---|---|
| Devenv-evaluated / packages root at `/` | 2, 7 |
| Materialize at `/home/agent` (no wrapper) | 1, 3 |
| Workdir at `/home/agent/workdir` | 1, 3, 4 |
| `$HOME=/home/agent` | 4, 5, 6 |
| FC-shaped home volume | 1 |
| bwrap enter | 4, 5, 6 |
| `kit shell <session>` | 6 |
| Attach same root same milestone | 5 |
| Workdir kinds host/clone/persistent | 1, 3, 6 |
| Layers full devenv subset | 7 |
| enterShell/processes in-root | 7 (activation via root env), 8 (processes) |
| Rename host devenv shell | 6 (`kit devenv`) |

## Placeholder / consistency self-review

- Workdir field names fixed: `workdir.kind` = `host` \| `clone` \| `persistent`.
- Paths fixed under `$KIT_DATA_DIR/sessions/<id>/{home,workdir}`.
- `SessionRecord.fs` = `{ homeDir, workdirHostPath, rootStorePath }` used by Tasks 3–6.
- No TBD left in task steps.
