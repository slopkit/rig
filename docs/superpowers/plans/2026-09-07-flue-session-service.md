# Flue Session Service Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Run Flue as a warm in-session HTTP service so prompts do not use one-shot `flue run`, with `@flue` owned by the flue layer and no harness-runner Flue knowledge.

**Architecture:** Materialize `services.json` + harness `mode: "service"`. Runtime starts services (with TCP ready), then delivers `work.prompt` via loopback HTTP. Flue layer ships `@flue/*` and `flue-agent-server` (Flue `start()` + tiny HTTP). Agency stops nesting `@flue`. Workspace `node_modules` stays under workdir only.

**Tech Stack:** Bun/TypeScript (runtime), Nix (`buildNpmPackage` / `buildEnv`), bubblewrap, Flue 2.x (`@flue/runtime/node` `start()`), Agency agent modules under `/lib`.

**Spec:** [`docs/superpowers/specs/2026-09-07-flue-session-service-design.md`](../specs/2026-09-07-flue-session-service-design.md)

## Global Constraints

- Harness-runner must not mention Flue, `@flue`, or agency package paths.
- Agent Node packages live under `/lib/node_modules`; workspace deps under `workdir/node_modules`; no `$HOME` → `/lib` mapping.
- Flue service Vite/app root is under `/lib`, never the clone workdir; tool cwd remains `/home/agent/workdir`.
- Prompt protocol v1: `POST http://127.0.0.1:3583/v1/prompt` JSON `{ conversationId, message, data? }` → `{ ok, stopReason, output, code }`.
- Service crash between prompts: fail the prompt and log (no auto-restart in v1).
- Keep `mcp.json` spawn as today (parallel to `services.json`); do not merge MCP in this plan.
- Flue server implementation: **`start()` sidecar + Node HTTP**, not full Vite/Hono deploy, for v1.
- When supervisor HTTP/API/attach contract changes, bump `runtime/package.json` `version`.
- Nix owns composition; do not reimplement materialize merge in TypeScript.
- Conventional commits; do not commit secrets or `node_modules`.
- Repos: primarily `slopkit-rig`; Agency layer changes in `gitlab-agency`.

## File map

| File | Responsibility |
|------|----------------|
| `runtime/src/harness-runner.ts` | Read harness mode; one-shot `run` **or** HTTP work delivery; strip Flue hacks |
| `runtime/src/session-services.ts` | Parse `services.json`, spawn, TCP ready, track PIDs (new; MCP stays in `session-processes.ts`) |
| `runtime/src/backends/nix.ts` | Start services after FS; enqueue work via harness-runner |
| `modules/harness/flue.nix` | Emit `services.json` + service-mode `harness.json`; stop one-shot `flue run` |
| `layers/flue/default.nix` (+ npm pkg) | Own `@flue/*`, `flue-agent-server` binary, Node 26 |
| `layers/agency/default.nix` (agency repo) | Agency package without nested `@flue` |
| `runtime/package.json` | Version bump when contract changes |

---

### Task 1: Revert Flue-specific harness-runner hacks

**Files:**
- Modify: `runtime/src/harness-runner.ts`
- Modify: `runtime/tests/harness-runner.test.ts`
- Modify: `runtime/package.json` (version `0.3.12` → `0.3.13`)

**Interfaces:**
- Consumes: none new
- Produces: harness-runner without `ensureHomeNodeModules` / agency `NODE_PATH`; version `0.3.13`

- [ ] **Step 1: Write failing test that Flue home links are gone**

In `runtime/tests/harness-runner.test.ts`, remove the `ensureHomeNodeModules` test entirely. Add:

```ts
test("runSessionHarness does not set agency NODE_PATH or create home node_modules", async () => {
  const home = mkdtempSync(join(tmpdir(), "home-"));
  const work = mkdtempSync(join(tmpdir(), "work-"));
  const root = mkdtempSync(join(tmpdir(), "root-"));
  writeFileSync(
    join(home, "harness.json"),
    JSON.stringify({ run: ["echo", "ok"] }),
  );
  const session = {
    id: "s1",
    name: "agency-1-1-scaffolder",
    agent: "repo.slopkit.dev/agency-scaffolder:latest",
    backend: "nix" as const,
    status: "running" as const,
    createdAt: new Date().toISOString(),
    fs: {
      homeDir: home,
      workdirHostPath: work,
      rootStorePath: root,
      rootPathFile: join(root, "root-path"),
      metaPath: join(root, "meta.json"),
    },
  };
  let seenEnv: string[] | undefined;
  await runSessionHarness(session, { prompt: "hi" }, {
    spawn: async (argv) => {
      const i = argv.indexOf("NODE_PATH");
      if (i >= 0) seenEnv = argv.slice(i, i + 2);
      return { code: 0, output: "ok" };
    },
  });
  expect(seenEnv).toBeUndefined();
  expect(existsSync(join(home, "node_modules"))).toBe(false);
});
```

Adjust `session` fields to match `SessionRecord` / `bwrapEnterArgs` requirements in this repo (copy from existing harness-runner tests).

- [ ] **Step 2: Run test to verify it fails (or fails compile) while old helpers exist**

Run: `cd runtime && bun test tests/harness-runner.test.ts`
Expected: FAIL or old `ensureHomeNodeModules` export still present while new test expects no `NODE_PATH`.

- [ ] **Step 3: Remove Flue hacks**

Delete `ensureHomeNodeModules` and its call. In `runSessionHarness`, pass only secrets + `CI_PROJECT_DIR` in `env` (no `NODE_PATH`). Remove unused `lstatSync` / `symlinkSync` imports if unused. Bump `runtime/package.json` version to `0.3.13`.

- [ ] **Step 4: Run tests**

Run: `cd runtime && bun test tests/harness-runner.test.ts`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
cd /home/wito/Projects/slopkit-rig
git add runtime/src/harness-runner.ts runtime/tests/harness-runner.test.ts runtime/package.json
git commit -m "$(cat <<'EOF'
Revert Flue-specific node_modules hacks in harness-runner (0.3.13).

Harness must stay agnostic; Flue resolve moves to a session service.
EOF
)"
```

---

### Task 2: `services.json` parse + start with TCP ready

**Files:**
- Create: `runtime/src/session-services.ts`
- Create: `runtime/tests/session-services.test.ts`
- Modify: `runtime/src/backends/nix.ts` (call start after MCP processes)
- Modify: `runtime/src/backends/types.ts` if session needs a services handle (prefer module-local PID map like MCP)

**Interfaces:**
- Consumes: `SessionRecord.fs`, `bwrapEnterArgs`
- Produces:
  ```ts
  export type ServiceWorkHttp = {
    kind: "http";
    url: string;
  };
  export type SessionService = {
    command: string[];
    env?: Record<string, string>;
    ready?: { tcp: string; timeoutMs?: number };
    work?: ServiceWorkHttp;
  };
  export type ServicesFile = { services: Record<string, SessionService> };
  export function readServicesJson(homeDir: string): ServicesFile | null;
  export function primaryWorkService(services: ServicesFile): SessionService | null;
  export async function startSessionServices(session: SessionRecord): Promise<void>;
  export async function stopSessionServices(session: SessionRecord): Promise<void>;
  export async function waitTcpReady(hostPort: string, timeoutMs: number): Promise<void>;
  ```

- [ ] **Step 1: Write failing tests**

```ts
// runtime/tests/session-services.test.ts
import { describe, expect, test, spyOn, beforeEach, afterEach } from "bun:test";
import { mkdtempSync, writeFileSync, rmSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  readServicesJson,
  startSessionServices,
  stopSessionServices,
  waitTcpReady,
} from "../src/session-services.ts";
import type { SessionRecord } from "../src/backends/types.ts";

function makeSession(root: string): SessionRecord {
  const homeDir = join(root, "home");
  mkdirSync(homeDir, { recursive: true });
  return {
    id: "sess-1",
    agent: "test",
    backend: "nix",
    status: "running",
    createdAt: new Date().toISOString(),
    fs: {
      homeDir,
      workdirHostPath: join(root, "work"),
      rootStorePath: join(root, "root"),
      rootPathFile: join(root, "root-path"),
      metaPath: join(root, "meta.json"),
    },
  } as SessionRecord;
}

describe("session-services", () => {
  test("readServicesJson returns null when missing", () => {
    const dir = mkdtempSync(join(tmpdir(), "svc-"));
    expect(readServicesJson(dir)).toBeNull();
  });

  test("waitTcpReady resolves when port accepts", async () => {
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 0,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    const port = server.port;
    await waitTcpReady(`127.0.0.1:${port}`, 2000);
    server.stop(true);
  });

  test("startSessionServices spawns command and waits for ready", async () => {
    const root = mkdtempSync(join(tmpdir(), "svc-sess-"));
    const session = makeSession(root);
    writeFileSync(
      join(session.fs!.homeDir, "services.json"),
      JSON.stringify({
        services: {
          flue: {
            command: ["/bin/flue-agent-server"],
            ready: { tcp: "127.0.0.1:3599", timeoutMs: 100 },
            work: { kind: "http", url: "http://127.0.0.1:3599/v1/prompt" },
          },
        },
      }),
    );
    process.env.RIG_BWRAP = "/test/bin/bwrap";
    const spawn = spyOn(Bun, "spawn").mockImplementation(
      (() =>
        ({
          pid: 7,
          exited: new Promise<number>(() => {}),
          unref: () => {},
        }) as ReturnType<typeof Bun.spawn>) as typeof Bun.spawn,
    );
    // Make ready succeed immediately by listening
    const server = Bun.listen({
      hostname: "127.0.0.1",
      port: 3599,
      socket: { data() {}, open() {}, close() {}, error() {} },
    });
    try {
      await startSessionServices(session);
      expect(spawn).toHaveBeenCalled();
      const argv = spawn.mock.calls[0]![0] as string[];
      expect(argv.at(-1)).toBe("/bin/flue-agent-server");
    } finally {
      server.stop(true);
      await stopSessionServices(session);
      spawn.mockRestore();
      rmSync(root, { recursive: true, force: true });
    }
  });
});
```

Fix env var name to whatever `bwrap.ts` actually reads (`RIG_BWRAP` / `KIT_BWRAP`) — match `session-processes.test.ts`.

- [ ] **Step 2: Run tests — expect FAIL (module missing)**

Run: `cd runtime && bun test tests/session-services.test.ts`
Expected: FAIL cannot find module / functions

- [ ] **Step 3: Implement `session-services.ts`**

```ts
import { existsSync, readFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import type { SessionRecord } from "./backends/types.ts";
import { bwrapEnterArgs } from "./bwrap.ts";
import { runtimeLog } from "./log.ts";

export type ServiceWorkHttp = { kind: "http"; url: string };
export type SessionService = {
  command: string[];
  env?: Record<string, string>;
  ready?: { tcp: string; timeoutMs?: number };
  work?: ServiceWorkHttp;
};
export type ServicesFile = { services: Record<string, SessionService> };

const pidsBySession = new Map<string, Set<number>>();

export function readServicesJson(homeDir: string): ServicesFile | null {
  const path = join(homeDir, "services.json");
  if (!existsSync(path)) return null;
  const parsed = JSON.parse(readFileSync(path, "utf8")) as ServicesFile;
  if (!parsed.services || typeof parsed.services !== "object") {
    throw new Error("services.json: services must be an object");
  }
  return parsed;
}

export function primaryWorkService(file: ServicesFile): SessionService | null {
  for (const svc of Object.values(file.services)) {
    if (svc.work?.kind === "http") return svc;
  }
  return null;
}

export async function waitTcpReady(
  hostPort: string,
  timeoutMs: number,
): Promise<void> {
  const [host, portStr] = hostPort.split(":");
  const port = Number(portStr);
  if (!host || !Number.isFinite(port)) {
    throw new Error(`invalid ready.tcp: ${hostPort}`);
  }
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const ok = await new Promise<boolean>((resolve) => {
      const socket = connect({ host, port }, () => {
        socket.end();
        resolve(true);
      });
      socket.on("error", () => resolve(false));
    });
    if (ok) return;
    await Bun.sleep(50);
  }
  throw new Error(`service ready timeout waiting for ${hostPort}`);
}

export async function startSessionServices(
  session: SessionRecord,
): Promise<void> {
  if (!session.fs) throw new Error(`session ${session.id} has no filesystem`);
  const file = readServicesJson(session.fs.homeDir);
  if (!file) return;
  const pids = pidsBySession.get(session.id) ?? new Set<number>();
  pidsBySession.set(session.id, pids);
  try {
    for (const [name, svc] of Object.entries(file.services)) {
      if (!Array.isArray(svc.command) || svc.command.length === 0) {
        throw new Error(`services.json: ${name}.command must be a non-empty string array`);
      }
      const argv = bwrapEnterArgs({
        ...session.fs,
        command: svc.command,
        clearEnv: true,
        ...(svc.env ? { env: svc.env } : {}),
      });
      runtimeLog(`session ${session.name ?? session.id} service start name=${name}`);
      const child = Bun.spawn(argv, {
        stdin: "ignore",
        stdout: "ignore",
        stderr: "ignore",
      });
      pids.add(child.pid);
      child.unref();
      void child.exited.then((code) => {
        if (code !== 0) {
          console.error(
            `[rig-runtime] service '${name}' for session ${session.id} exited with code ${code}`,
          );
        }
        pids.delete(child.pid);
      });
      if (svc.ready?.tcp) {
        await waitTcpReady(svc.ready.tcp, svc.ready.timeoutMs ?? 60_000);
      }
    }
  } catch (error) {
    terminatePids(pids);
    pidsBySession.delete(session.id);
    throw error;
  }
}

export async function stopSessionServices(session: SessionRecord): Promise<void> {
  const pids = pidsBySession.get(session.id);
  if (!pids) return;
  pidsBySession.delete(session.id);
  terminatePids(pids);
}

function terminatePids(pids: Set<number>): void {
  for (const pid of pids) {
    try {
      process.kill(pid, "SIGTERM");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
    }
  }
}
```

- [ ] **Step 4: Wire nix backend**

In `runtime/src/backends/nix.ts`, after `await startSessionProcesses(session)`:

```ts
await startSessionServices(session);
```

In `stop`, after `stopSessionProcesses`:

```ts
await stopSessionServices(session);
```

- [ ] **Step 5: Run tests**

Run: `cd runtime && bun test tests/session-services.test.ts tests/session-processes.test.ts`
Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add runtime/src/session-services.ts runtime/tests/session-services.test.ts runtime/src/backends/nix.ts
git commit -m "$(cat <<'EOF'
Add session services.json start with TCP ready probes.

MCP stays on mcp.json; work-capable services are separate.
EOF
)"
```

---

### Task 3: Service-mode harness work delivery

**Files:**
- Modify: `runtime/src/harness-runner.ts`
- Modify: `runtime/tests/harness-runner.test.ts`
- Modify: `runtime/package.json` → `0.3.14` (prompt delivery contract)

**Interfaces:**
- Consumes: `readServicesJson`, `primaryWorkService` from `session-services.ts`
- Produces:
  ```ts
  export type HarnessJson =
    | { mode?: "run"; run: string[] }
    | { mode: "service"; service?: string };

  export async function deliverHttpWork(
    url: string,
    body: { conversationId: string; message: string; data?: unknown },
  ): Promise<HarnessRunResult>;
  ```

- [ ] **Step 1: Failing tests for service mode**

```ts
test("runSessionHarness posts to services.json work URL when mode is service", async () => {
  const home = mkdtempSync(join(tmpdir(), "home-"));
  // … minimal session fs …
  writeFileSync(
    join(home, "harness.json"),
    JSON.stringify({ mode: "service" }),
  );
  writeFileSync(
    join(home, "services.json"),
    JSON.stringify({
      services: {
        flue: {
          command: ["flue-agent-server"],
          work: { kind: "http", url: "http://127.0.0.1:9/v1/prompt" },
        },
      },
    }),
  );
  // mock global fetch
  const prev = globalThis.fetch;
  globalThis.fetch = (async () =>
    new Response(
      JSON.stringify({
        ok: true,
        stopReason: "end_turn",
        output: "hello",
        code: 0,
      }),
      { status: 200 },
    )) as typeof fetch;
  try {
    const result = await runSessionHarness(session, { prompt: "ping" });
    expect(result).toEqual({
      code: 0,
      stopReason: "end_turn",
      output: "hello",
    });
  } finally {
    globalThis.fetch = prev;
  }
});
```

- [ ] **Step 2: Run — expect FAIL**

Run: `cd runtime && bun test tests/harness-runner.test.ts`
Expected: FAIL (mode service not handled)

- [ ] **Step 3: Implement**

Extend `readHarnessJson` to accept `mode: "service"` without requiring `run`. In `runSessionHarness`:

```ts
const harness = readHarnessJson(session.fs.homeDir);
if (harness.mode === "service") {
  const file = readServicesJson(session.fs.homeDir);
  if (!file) throw new Error("harness mode service but services.json missing");
  const svc = primaryWorkService(file);
  if (!svc?.work || svc.work.kind !== "http") {
    throw new Error("no http work service in services.json");
  }
  const conversationId = /* same extraction as buildHarnessArgv */ session.id;
  return deliverHttpWork(svc.work.url, {
    conversationId,
    message: work?.prompt ?? "",
    data: work?.event,
  });
}
// else existing run argv path
```

```ts
export async function deliverHttpWork(
  url: string,
  body: { conversationId: string; message: string; data?: unknown },
): Promise<HarnessRunResult> {
  const res = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const json = (await res.json()) as {
    ok?: boolean;
    stopReason?: "end_turn" | "error";
    output?: string;
    code?: number;
  };
  if (!res.ok || json.ok === false) {
    return {
      code: json.code ?? res.status,
      stopReason: "error",
      output: json.output ?? `work POST failed ${res.status}`,
    };
  }
  return {
    code: json.code ?? 0,
    stopReason: json.stopReason ?? "end_turn",
    output: json.output ?? "",
  };
}
```

Note: `fetch` from the supervisor host must reach `127.0.0.1:3583` **inside** the service’s network namespace. If bwrap isolates net so the host cannot connect, deliver work via a helper that runs **inside** bwrap (e.g. `bwrap … curl …`) or share net with the host. **v1 choice:** use the same network as today’s MCP (whatever `bwrapEnterArgs` already does). If loopback is not shared, implement `deliverHttpWork` by spawning `bwrapEnterArgs({ command: ["curl", "-fsS", …] })` and parsing stdout. Prefer curl-in-bwrap if a host `fetch` test against a bwrap-only listener fails in Task 2 integration. Document the chosen path in the commit message.

- [ ] **Step 4: Tests PASS; bump version to 0.3.14**

Run: `cd runtime && bun test tests/harness-runner.test.ts`

- [ ] **Step 5: Commit**

```bash
git add runtime/src/harness-runner.ts runtime/tests/harness-runner.test.ts runtime/package.json
git commit -m "$(cat <<'EOF'
Deliver session work over HTTP for harness mode service (0.3.14).
EOF
)"
```

---

### Task 4: Flue layer owns `@flue` + `flue-agent-server`

**Files:**
- Create: `layers/flue/server/package.json`, `layers/flue/server/src/server.mjs` (or `.ts` built in Nix)
- Modify: `layers/flue/default.nix`
- Modify: `layers/flue/AGENTS.md`, `layers/flue/SKILL.md`
- Test: flake check that agent with flue layer has `/bin/flue-agent-server` and `/lib/node_modules/@flue`

**Interfaces:**
- Consumes: env `FLUE_AGENT_MODULE` (absolute path to agent `.ts`), `FLUE_LISTEN=127.0.0.1:3583`, `CI_PROJECT_DIR`, agency secrets already injected by runtime
- Produces: `/bin/flue-agent-server`; `/lib/node_modules/@flue/...`

- [ ] **Step 1: Server source (minimal)**

`layers/flue/server/src/server.mjs`:

```js
import http from "node:http";
import { pathToFileURL } from "node:url";
import { start } from "@flue/runtime/node";
import { init } from "@flue/runtime";

const listen = process.env.FLUE_LISTEN ?? "127.0.0.1:3583";
const [host, portStr] = listen.split(":");
const modulePath = process.env.FLUE_AGENT_MODULE;
if (!modulePath) {
  console.error("FLUE_AGENT_MODULE is required");
  process.exit(1);
}

const mod = await import(pathToFileURL(modulePath).href);
const agents = Object.values(mod).filter((v) => typeof v === "function");
if (agents.length === 0) {
  console.error(`no agent exports in ${modulePath}`);
  process.exit(1);
}

const flue = await start({
  agents,
  // db: leave default or load from FLUE_DATABASE_URL via agency db when wired
});

const server = http.createServer(async (req, res) => {
  if (req.method === "GET" && req.url === "/healthz") {
    res.writeHead(200);
    res.end("ok");
    return;
  }
  if (req.method !== "POST" || req.url !== "/v1/prompt") {
    res.writeHead(404);
    res.end();
    return;
  }
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
  try {
    const agent = init(agents[0], { id: body.conversationId });
    const receipt = await agent.dispatch(body.message, {
      initialData: body.data,
    });
    const reply = await agent.read(receipt);
    const output = reply?.text ?? JSON.stringify(reply);
    res.writeHead(200, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        ok: true,
        stopReason: "end_turn",
        output,
        code: 0,
      }),
    );
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    res.writeHead(500, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        ok: false,
        stopReason: "error",
        output: message,
        code: 1,
      }),
    );
  }
});

server.listen(Number(portStr), host, () => {
  console.error(`[flue-agent-server] listening ${listen}`);
});

process.on("SIGTERM", async () => {
  server.close();
  await flue.stop();
  process.exit(0);
});
```

Adjust `init`/`dispatch`/`read` signatures to match installed `@flue/runtime` types (read `node_modules` / docs; fix compile errors in the Nix build). Wire Postgres later via agency `db` path if `start({ db })` is required for Agency — use dynamic import of `process.env.FLUE_DB_MODULE` when set.

- [ ] **Step 2: Nix package in `layers/flue/default.nix`**

Use `pkgs.buildNpmPackage` (or `fetchurl` + `node_modules` layout) so `$out/lib/node_modules/@flue/{runtime,cli,vite}` exist and `$out/bin/flue-agent-server` wraps `node $out/lib/flue-agent-server/server.mjs` with `NODE_PATH=$out/lib/node_modules`.

Pin versions to match Agency’s current Flue 2.x line (`@flue/runtime@2.0.3` or lockfile in `layers/flue/server/package-lock.json`). Compute `npmDepsHash` with a local `nix build` iteration.

`packages = [ pkgs.nodejs_26 flueNpm ];`

- [ ] **Step 3: Flake check**

Add or extend a check that `nix build` of an agent stacking flue contains `bin/flue-agent-server`. Run the check.

- [ ] **Step 4: Commit (slopkit-rig)**

```bash
git add layers/flue
git commit -m "$(cat <<'EOF'
Own @flue and flue-agent-server in the flue layer.

Agent Node packages land under /lib; no agency nesting of @flue.
EOF
)"
```

---

### Task 5: Flue harness emits service mode + `services.json`

**Files:**
- Modify: `modules/harness/flue.nix`
- Modify: flake checks that assert `harness.json` / `services.json` shape
- Modify: `modules/agent/materialize.nix` only if harness files merge needs a new well-known file (harness modules already return `files`; ensure `services.json` is written)

**Interfaces:**
- Consumes: agent name → role → `FLUE_AGENT_MODULE=/lib/node_modules/@slopkit/agency/src/agents/<role>.ts`
- Produces: home files:
  ```json
  // harness.json
  { "mode": "service" }
  // services.json
  {
    "services": {
      "flue": {
        "command": ["flue-agent-server"],
        "env": {
          "FLUE_LISTEN": "127.0.0.1:3583",
          "FLUE_AGENT_MODULE": "/lib/node_modules/@slopkit/agency/src/agents/scaffolder.ts",
          "CI_PROJECT_DIR": "/home/agent/workdir"
        },
        "ready": { "tcp": "127.0.0.1:3583", "timeoutMs": 60000 },
        "work": { "kind": "http", "url": "http://127.0.0.1:3583/v1/prompt" }
      }
    }
  }
  ```

- [ ] **Step 1: Update flue.nix**

Replace one-shot `run` harness with service mode. Keep optional `flue.config.ts` only if still needed by the server; otherwise omit from home (server uses `start()`, not Vite project root on home). Skill links: keep `.flue/skills` under home if agents discover skills from cwd/home — if skills must live next to the app root, install skill links under the flue package path in Task 4 instead.

- [ ] **Step 2: Update Nix checks**

Replace assertions like `run == ["flue","run",…]` with `mode == "service"` and presence of `services.json`.

Run: `bun run test:nix` or the repo’s flake check command for harness materialize.

- [ ] **Step 3: Commit**

```bash
git add modules/harness/flue.nix modules/agent/flake.nix flake.nix
git commit -m "$(cat <<'EOF'
Flue harness declares a warm session service instead of flue run.
EOF
)"
```

---

### Task 6: Agency layer drops nested `@flue`

**Files (gitlab-agency):**
- Modify: `layers/agency/default.nix` — install `@slopkit/agency` without relying on nested `@flue` for runtime; remove `/lib/node_modules/@flue` symlink that pointed at agency’s tree; keep `flue` bin **off** agency (flue layer provides server)
- Modify: agency `package.json` if needed: `@flue/*` as peerDependencies or omit from production install used in Nix
- Ensure role flakes still `depends` / stack **flue** before agency (`agents/role-outputs.nix` already includes `kit.kitLayers.flue`)

- [ ] **Step 1: Adjust agencyNpm installPhase**

Install agency sources + agency-only deps. Do not `ln` `@flue` from agency. If `npm ci --omit=dev` still installs `@flue` as a dependency of agency, either move those deps to peerDeps so the flue layer’s `/lib/node_modules/@flue` is the single copy, or leave nested install but **do not** use it — prefer peerDeps so there is one resolve tree under flue’s `/lib/node_modules`.

Node resolve for `flue-agent-server` must load `@flue/runtime` from flue’s tree while dynamically importing agency agent files that may `import` relative skills only (agency agents already use relative `SKILL.md` imports).

- [ ] **Step 2: Local compose smoke**

From agency repo (or rig with agency flake): `nix build .#agents-agency-scaffolder-root` (exact attribute from flake) and confirm:
- `bin/flue-agent-server` exists
- `lib/node_modules/@slopkit/agency/src/agents/scaffolder.ts` exists
- `@flue` exists under flue-owned path

- [ ] **Step 3: Commit (gitlab-agency)**

```bash
cd /home/wito/Projects/gitlab-agency
git add layers/agency package.json package-lock.json
git commit -m "$(cat <<'EOF'
Stop owning @flue in the agency layer; Flue comes from the flue stack layer.
EOF
)"
```

---

### Task 7: End-to-end verification

**Files:** none required (ops)

- [ ] **Step 1: Publish/deploy**

Push slopkit-rig; wait for runtime deploy; confirm `GET /healthz` version ≥ `0.3.14`. Push gitlab-agency; run `publish-agents` (cancel unrelated heavy jobs if needed).

- [ ] **Step 2: Wipe stale sessions**

Delete `agency-*-*` session dirs on the relay PVC (or API stop) so old harness.json/`flue run` homes are not reused.

- [ ] **Step 3: Trigger scaffolder**

On a kit::spec test MR, flip a kit/status label once. Confirm relay logs create → service start → HTTP work; MR notes from `kit-scaffolder`.

- [ ] **Step 4: Commit docs if anything drifted**

Update the design spec open points section to mark resolved choices (`start()` sidecar, MCP parallel, fail-on-crash). Commit if needed.

```bash
cd /home/wito/Projects/slopkit-rig
git add docs/superpowers/specs/2026-09-07-flue-session-service-design.md
git commit -m "$(cat <<'EOF'
Mark flue session service open points resolved after implementation.
EOF
)"
```

---

## Spec coverage (self-review)

| Spec requirement | Task |
|------------------|------|
| Warm Flue session service | 2, 3, 4, 5 |
| `@flue` in flue layer | 4, 6 |
| `/lib` vs workdir; no HOME map | 1, 4 |
| Harness-agnostic runner | 1, 3 |
| HTTP prompt protocol | 3, 4 |
| MCP unchanged / parallel | 2 |
| `start()` sidecar v1 | 4 |
| Fail on crash v1 | 3 (error stopReason), 4 |
| Runtime version bump | 1, 3 |
| Language modules generic | Deferred — flue layer hard-codes Node package install; add `languages.javascript` options in a follow-up plan |
| Agency webhook unchanged | 7 (verify only) |

## Deferred (follow-up plan)

- First-class `agent.layers.*.languages.javascript` module options
- Vite/Hono production Flue app instead of `start()` sidecar
- Auto-restart Flue service on crash
- Merge MCP into `services.json`
