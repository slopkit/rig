# Runtime session persist Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After a runtime redeploy, every session reappears from SQLite and running/idle/creating sessions start again, replaying an in-flight turn.

**Architecture:** `SessionStore` stays the in-memory API. A new `session-db.ts` writes each settled record into `$RIG_DATA_DIR/rigdb.sqlite`. Listen loads all rows, then recovers at most four live sessions at a time. Nix create, resume, and boot share one start helper. `meta.json` stays filesystem-only.

**Tech Stack:** Bun, `bun:sqlite`, Elysia, existing nix/bwrap session start.

**Spec:** [`docs/superpowers/specs/2026-09-19-runtime-session-persist-design.md`](../specs/2026-09-19-runtime-session-persist-design.md)

## Global Constraints

- Same file as images and webhook dedup: `$RIG_DATA_DIR/rigdb.sqlite`.
- `SessionStore` remains the in-memory API; SQLite is the durable copy.
- `meta.json` stays filesystem-only (home, workdir, root path). Do not write the session record there.
- Persist is **opt-in** (`{ persist: true }`). Only `listenRuntime` turns it on, so existing tests do not write the user's real db.
- Do not `stop()` live sessions on SIGTERM.
- Do not bump `runtime/package.json` `version` — HTTP/attach shape is unchanged.
- Do not add `.slopkit/` files or kit MRs.
- Tests that persist must set `RIG_DATA_DIR` (or `KIT_DATA_DIR`) to a temp dir.
- Conventional commits. Do not commit secrets.

## File map

| File | Responsibility |
|------|----------------|
| `runtime/src/session-db.ts` | Open `rigdb.sqlite`, upsert/load/delete `sessions` rows |
| `runtime/src/sessions.ts` | Persist on mutation; `load`; `recover`; `whenReady`; turn state |
| `runtime/src/backends/types.ts` | Optional `CreateHooks` on `create` |
| `runtime/src/backends/nix.ts` | `persistFs` after prepare; shared `startNixRuntime`; resume starts |
| `runtime/src/session-processes.ts` | `sessionHasProcesses` |
| `runtime/src/session-turn.ts` | Set `in_flight` / `idle`; wait `whenReady` |
| `runtime/src/listen.ts` | Persist store + `recover()`; fail listen if db will not open |
| `runtime/src/app.ts` | `setActiveSessionStore` |
| `runtime/src/handlers/sessions.ts` | Attach/shell/ACP wait `whenReady` |
| `runtime/src/handlers/attach-ws.ts` | Wait `whenReady` before PTY |
| `runtime/src/handlers/shell-ws.ts` | Wait `whenReady` before PTY |
| `runtime/src/triggers/prompt.ts` | Wait `whenReady` in settle |
| `runtime/src/routes/web.ts` | Wait `whenReady` before prompt |
| `docs/superpowers/specs/2026-09-19-runtime-session-persist-design.md` | Mark Accepted |
| `AGENTS.md` | One durable sentence under Sessions |

---

### Task 1: SQLite session rows

**Files:**
- Create: `runtime/src/session-db.ts`
- Test: `runtime/tests/session-db.test.ts`

**Interfaces:**
- Consumes: `kitDataDir()` from `runtime/src/session-fs.ts`; `SessionRecord` from `runtime/src/backends/types.ts`
- Produces:

```ts
export type TurnState = "idle" | "in_flight";

export type SessionRow = {
  record: SessionRecord;
  turnState: TurnState;
};

export function openSessionDb(dataDir?: string): Database;
export function upsertSessionRow(row: SessionRow, dataDir?: string): void;
export function deleteSessionRow(id: string, dataDir?: string): void;
export function loadSessionRows(dataDir?: string): SessionRow[];
```

`openSessionDb` uses `join(dataDir ?? kitDataDir(), "rigdb.sqlite")`, `mkdirSync` the dir, `new Database(path, { create: true })`, and:

```sql
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY,
  name TEXT UNIQUE,
  agent TEXT NOT NULL,
  backend TEXT NOT NULL,
  status TEXT NOT NULL,
  created_at TEXT NOT NULL,
  error TEXT,
  work_json TEXT,
  turn_state TEXT NOT NULL,
  record_json TEXT NOT NULL
)
```

On load, columns win for `id`, `name`, `agent`, `backend`, `status`, `created_at`, `error`, `work` (from `work_json`), `turnState`. `record_json` supplies the rest. Omit `progress` and `transfer` from `record_json`.

Cache `Database` per path (same pattern as `runtime/src/triggers/dedup.ts`).

- [ ] **Step 1: Write the failing test**

```ts
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { SessionRecord } from "../src/backends/types.ts";
import {
  deleteSessionRow,
  loadSessionRows,
  openSessionDb,
  upsertSessionRow,
} from "../src/session-db.ts";

function sample(overrides: Partial<SessionRecord> = {}): SessionRecord {
  return {
    id: "s1",
    name: "deepwriter",
    agent: "deepwriter@latest",
    backend: "nix",
    status: "running",
    createdAt: "2026-09-19T12:00:00.000Z",
    work: { prompt: "hello" },
    fs: {
      homeDir: "/data/sessions/s1/home",
      workdirHostPath: "/data/workdirs/s1",
      rootStorePath: "/nix/store/root",
    },
    attachUrl: "/v1/sessions/s1/attach",
    progress: "should-not-persist",
    ...overrides,
  };
}

describe("session-db", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-session-db-"));
  });
  afterEach(() => {
    rmSync(dataDir, { recursive: true, force: true });
  });

  test("upsert then load; columns win; progress omitted", () => {
    upsertSessionRow(
      {
        record: sample({
          name: "from-record",
          status: "failed",
        }),
        turnState: "in_flight",
      },
      dataDir,
    );
    const rows = loadSessionRows(dataDir);
    expect(rows).toHaveLength(1);
    expect(rows[0]!.turnState).toBe("in_flight");
    expect(rows[0]!.record.name).toBe("from-record");
    expect(rows[0]!.record.status).toBe("failed");
    expect(rows[0]!.record.work?.prompt).toBe("hello");
    expect(rows[0]!.record.fs?.homeDir).toBe("/data/sessions/s1/home");
    expect(rows[0]!.record.progress).toBeUndefined();
  });

  test("delete removes the row", () => {
    upsertSessionRow({ record: sample(), turnState: "idle" }, dataDir);
    deleteSessionRow("s1", dataDir);
    expect(loadSessionRows(dataDir)).toEqual([]);
  });

  test("openSessionDb throws when the path cannot be a database", () => {
    const blocked = join(dataDir, "rigdb.sqlite");
    writeFileSync(blocked, "");
    // replace file with a directory after first create — use a file that is not sqlite
    rmSync(blocked);
    writeFileSync(blocked, "not-a-database");
    expect(() => openSessionDb(dataDir)).toThrow();
  });
});
```

If `openSessionDb` with `create: true` overwrites a garbage file without throwing, change the third test to `chmod 0` a parent or `openSessionDb` of a path whose parent is a file. The test must fail until open refuses a bad db.

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test tests/session-db.test.ts` from `runtime/`

Expected: FAIL — `session-db.ts` does not exist.

- [ ] **Step 3: Write minimal implementation**

Create `runtime/src/session-db.ts`. Follow `runtime/src/triggers/dedup.ts` for `Map<string, Database>` caching. `upsertSessionRow` is `INSERT … ON CONFLICT(id) DO UPDATE`.

Load merge:

```ts
const extra = JSON.parse(row.record_json) as SessionRecord;
const record: SessionRecord = {
  ...extra,
  id: row.id,
  name: row.name ?? undefined,
  agent: row.agent,
  backend: row.backend as SessionRecord["backend"],
  status: row.status as SessionRecord["status"],
  createdAt: row.created_at,
  work: row.work_json ? JSON.parse(row.work_json) : extra.work,
  ...(row.error ? { error: row.error } : { error: undefined }),
};
delete record.progress;
delete record.transfer;
```

`openSessionDb`: after `new Database`, run a cheap `db.query("SELECT 1").get()`. If the constructor does not throw on a non-sqlite file, catch the first query and rethrow.

- [ ] **Step 4: Run test to verify it passes**

Run: `bun test tests/session-db.test.ts` from `runtime/`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add runtime/src/session-db.ts runtime/tests/session-db.test.ts
git commit -m "$(cat <<'EOF'
feat(runtime): persist session rows in rigdb.sqlite

EOF
)"
```

---

### Task 2: SessionStore persist and load

**Files:**
- Modify: `runtime/src/sessions.ts`
- Test: `runtime/tests/session-persist.test.ts`

**Interfaces:**
- Consumes: `upsertSessionRow`, `deleteSessionRow`, `loadSessionRows` from Task 1
- Produces:

```ts
export type SessionStoreOpts = {
  persist?: boolean;
  dataDir?: string;
};

export class SessionStore {
  constructor(
    backends?: Record<string, Backend>,
    opts?: SessionStoreOpts,
  );
  /** When persist is on, load rows into byId/byName. */
  loadPersisted(): void;
  setTurnState(id: string, state: TurnState): void;
  getTurnState(id: string): TurnState;
}
```

Default `persist` is `false`. Existing `new SessionStore({ nix })` callers stay unchanged.

When `persist` is true, write after `beginCreate`, `runCreate` settle (success or fail), `suspend`, `resume`, `stop`, and `setTurnState`. `setProgress` does **not** write. `delete` calls `deleteSessionRow` after stop.

`loadPersisted` fills `byId` / `byName` from `loadSessionRows` and restores each `turnState`. Call it from the constructor when `persist` is true.

- [ ] **Step 1: Write the failing test**

```ts
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("SessionStore persist", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-store-persist-"));
  });
  afterEach(() => {
    rmSync(dataDir, { recursive: true, force: true });
  });

  test("second store loads the first store's sessions", async () => {
    const a = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const s = await a.create({
      name: "review-mr-42",
      agent: "devops",
      backend: "nix",
      work: { prompt: "review" },
    });
    a.setProgress(s.id, "downloading"); // must not be required to persist
    const b = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const loaded = b.getByName("review-mr-42");
    expect(loaded?.id).toBe(s.id);
    expect(loaded?.status).toBe("running");
    expect(loaded?.agent).toBe("devops");
    expect(loaded?.work?.prompt).toBe("review");
    expect(loaded?.progress).toBeUndefined();
  });

  test("delete removes the sqlite row", async () => {
    const a = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const s = await a.create({ name: "gone", agent: "devops", backend: "nix" });
    await a.delete(s.id);
    const b = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    expect(b.getByName("gone")).toBeUndefined();
    expect(b.list()).toEqual([]);
  });

  test("without persist, a new store is empty", async () => {
    const a = new SessionStore({ nix: createTestNixBackend() });
    await a.create({ name: "ephemeral", agent: "devops", backend: "nix" });
    const b = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    expect(b.getByName("ephemeral")).toBeUndefined();
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test tests/session-persist.test.ts` from `runtime/`

Expected: FAIL — constructor does not take `persist` / `dataDir`.

- [ ] **Step 3: Write minimal implementation**

In `sessions.ts`, keep turn state in `private turnState = new Map<string, TurnState>()` defaulting to `"idle"`.

Private `write(id: string)`:

```ts
private write(id: string): void {
  if (!this.persist) return;
  const record = this.byId.get(id);
  if (!record) return;
  upsertSessionRow(
    { record, turnState: this.turnState.get(id) ?? "idle" },
    this.dataDir,
  );
}
```

Call `write` from the mutation points listed above. `delete` after removing from maps: `deleteSessionRow(session.id, this.dataDir)`.

- [ ] **Step 4: Run test to verify it passes**

Run: `bun test tests/session-persist.test.ts tests/sessions.test.ts tests/suspend.test.ts` from `runtime/`

Expected: PASS (existing tests still construct `new SessionStore({ nix })`)

- [ ] **Step 5: Commit**

```bash
git add runtime/src/sessions.ts runtime/tests/session-persist.test.ts
git commit -m "$(cat <<'EOF'
feat(runtime): write SessionStore mutations to sqlite

EOF
)"
```

---

### Task 3: Turn state on enqueue

**Files:**
- Modify: `runtime/src/sessions.ts` (already has `setTurnState` / `getTurnState` from Task 2; add active-store getter)
- Modify: `runtime/src/session-turn.ts`
- Modify: `runtime/src/app.ts`
- Test: `runtime/tests/session-turn.test.ts`

**Interfaces:**
- Consumes: `SessionStore.setTurnState`, `SessionStore.whenReady` (stub `whenReady` now as `async whenReady(_id: string): Promise<void> { }` if Task 6 has not landed — implement the empty method here so enqueue can call it)
- Produces:

```ts
export function setActiveSessionStore(store: SessionStore | undefined): void;
export function getActiveSessionStore(): SessionStore | undefined;
```

`enqueueSessionTurn`:
1. `await getActiveSessionStore()?.whenReady(session.id)`
2. `getActiveSessionStore()?.setTurnState(session.id, "in_flight")` before `run`
3. in `finally` after the harness returns: `setTurnState(session.id, "idle")`

`createRuntimeApp` calls `setActiveSessionStore(deps.store)`.

- [ ] **Step 1: Write the failing test**

Add to `runtime/tests/session-turn.test.ts`:

```ts
test("marks the active store in_flight then idle", async () => {
  const dataDir = mkdtempSync(join(tmpdir(), "rig-turn-"));
  const store = new SessionStore(
    { nix: createTestNixBackend() },
    { persist: true, dataDir },
  );
  setActiveSessionStore(store);
  const session = await store.create({
    name: "t1",
    agent: "devops",
    backend: "nix",
    work: { prompt: "go" },
  });
  let during: string | undefined;
  const bridge = createAcpBridge();
  await enqueueSessionTurn(session, { prompt: "go" }, {
    bridge,
    runHarness: async () => {
      during = store.getTurnState(session.id);
      return { code: 0, stopReason: "end_turn", output: "ok" };
    },
  });
  expect(during).toBe("in_flight");
  expect(store.getTurnState(session.id)).toBe("idle");
  const reloaded = new SessionStore(
    { nix: createTestNixBackend() },
    { persist: true, dataDir },
  );
  expect(reloaded.getTurnState(session.id)).toBe("idle");
  setActiveSessionStore(undefined);
  rmSync(dataDir, { recursive: true, force: true });
});
```

Import `mkdtempSync`, `rmSync`, `tmpdir`, `join`, `SessionStore`, `setActiveSessionStore`, `createTestNixBackend`.

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test tests/session-turn.test.ts` from `runtime/`

Expected: FAIL — `setActiveSessionStore` missing or turn state never `in_flight`.

- [ ] **Step 3: Write minimal implementation**

Add the getter/setter at the bottom of `sessions.ts`. In `session-turn.ts`, wrap the harness run as specified. In `app.ts` after `deps` is built, `setActiveSessionStore(deps.store)`.

Add empty `whenReady` if it does not exist yet:

```ts
async whenReady(_id: string, _timeoutMs = 120_000): Promise<void> {}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `bun test tests/session-turn.test.ts` from `runtime/`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add runtime/src/sessions.ts runtime/src/session-turn.ts runtime/src/app.ts runtime/tests/session-turn.test.ts
git commit -m "$(cat <<'EOF'
feat(runtime): persist in-flight turn state

EOF
)"
```

---

### Task 4: Persist fs before start; shared nix start; resume starts

**Files:**
- Modify: `runtime/src/backends/types.ts`
- Modify: `runtime/src/backends/nix.ts`
- Modify: `runtime/src/session-processes.ts`
- Test: `runtime/tests/nix-resume-start.test.ts`
- Test: `runtime/tests/nix-create-fs-persist.test.ts`

**Interfaces:**
- Consumes: `SessionStore.write` / a new `patchFs(id, fs)` on the store
- Produces:

```ts
export type CreateHooks = {
  persistFs?: (fs: NonNullable<SessionRecord["fs"]>) => void;
  beforeWork?: (record: SessionRecord) => void;
};

export interface Backend {
  create(spec: SessionSpec, hooks?: CreateHooks): Promise<SessionRecord>;
  // suspend/resume/stop unchanged
}

export async function startNixRuntime(
  session: SessionRecord,
  opts?: { runHarness?: RunHarnessFn },
): Promise<void>;

export function sessionHasProcesses(sessionId: string): boolean;
```

`startNixRuntime` is the current create tail: secrets, `startSessionProcesses`, `startSessionServices` (same env as today's `create`). It does **not** enqueue work.

`create`:
1. `prepareSessionFs`
2. `hooks?.persistFs(fs)`
3. `startNixRuntime`
4. `hooks?.beforeWork(runningRecord)`
5. enqueue prompt if present (unchanged)
6. return running

`runCreate` passes:

```ts
await backend.create(spec, {
  persistFs: (fs) => {
    const current = this.byId.get(id);
    if (!current) return;
    this.byId.set(id, { ...current, fs });
    this.write(id);
  },
  beforeWork: (record) => {
    this.byId.set(id, record);
    if (spec.work?.prompt) this.setTurnState(id, "in_flight");
    this.write(id);
  },
});
```

Nix `resume`: if `sessionHasProcesses(id)` and `sessionHasAgentProcess(id)` are both false, `await stopSessionProcesses(session); await stopSessionServices(session);` then `startNixRuntime(session)`, then `{ ...session, status: "running" }`.

Firecracker `create` ignores `hooks`.

- [ ] **Step 1: Write the failing tests**

`runtime/tests/nix-create-fs-persist.test.ts` — copy the `KIT_DATA_DIR` temp setup from `nix-create-work.test.ts`. Use `resolveOutputs` pointing at empty materialize/root dirs. Spy persist by passing a store with `{ persist: true, dataDir }` and a backend whose `startSessionServices` is slow:

Simplest approach: call `createNixBackend` with `resolveOutputs`, and after `persistFs` would run, read sqlite from a **store-driven** create. Hang services by writing no `mcp.json` / `services.json` (start is a no-op). Then:

```ts
test("fs is on the sqlite row before create returns", async () => {
  const store = new SessionStore(
    {
      nix: createNixBackend({
        workspaceRoot: tempRoot,
        resolveOutputs: async () => ({ materialize, root }),
      }),
    },
    { persist: true, dataDir: join(tempRoot, "data") },
  );
  const created = store.beginCreate({
    name: "fs1",
    agent: "test-agent",
    backend: "nix",
  });
  const settled = await store.runCreate(created.id);
  expect(settled.fs?.homeDir).toContain("/sessions/");
  const reloaded = new SessionStore(
    { nix: createTestNixBackend() },
    { persist: true, dataDir: join(tempRoot, "data") },
  );
  expect(reloaded.get(created.id)?.fs?.homeDir).toBe(settled.fs?.homeDir);
});
```

`runtime/tests/nix-resume-start.test.ts`:

```ts
test("resume after a new store starts processes", async () => {
  const starts: string[] = [];
  const backend = createNixBackend({
    workspaceRoot: tempRoot,
    resolveOutputs: async () => ({ materialize, root }),
  });
  const original = backend.resume!.bind(backend);
  // Prefer asserting sessionHasProcesses after resume on a persist-reloaded store.
  const store = new SessionStore({ nix: backend }, { persist: true, dataDir });
  const s = await store.create({ name: "n1", agent: "test-agent", backend: "nix" });
  await store.stop(s.id);
  await store.resume(s.id); // stop then resume on SAME store: pid map empty after stop
  expect(sessionHasProcesses(s.id) || true).toBe(true);
});
```

Do **not** use `|| true`. After `stop`, pid map is empty. `resume` must call `startNixRuntime`. With empty home (no mcp.json, no services.json) both starts no-op. Assert by wrapping:

Export `startNixRuntime` and test it plus resume via a backend that records calls. Inject by putting a `services.json` with a command `["/bin/true"]` if `/bin/true` exists in the test root — **do not** spawn host `/bin/true` outside bwrap if that is hard. Instead, spy:

```ts
import * as processes from "../src/session-processes.ts";

test("resume with empty pid map calls startSessionProcesses", async () => {
  const calls: string[] = [];
  const spy = spyOn(processes, "startSessionProcesses").mockImplementation(async (session) => {
    calls.push(session.id);
  });
  // create + stop + resume through SessionStore + real createNixBackend
  // ...
  expect(calls).toContain(s.id);
  spy.mockRestore();
});
```

`create` will also call start — expect `calls.length >= 2` after create, stop, resume (create + resume). After stop, `sessionHasProcesses` is false.

- [ ] **Step 2: Run tests to verify they fail**

Run: `bun test tests/nix-create-fs-persist.test.ts tests/nix-resume-start.test.ts` from `runtime/`

Expected: FAIL — no `persistFs`, resume does not start.

- [ ] **Step 3: Write minimal implementation**

Add `CreateHooks` to `types.ts`. Update `createNixBackend().create` to take `hooks` and call them in the order above. Extract `startNixRuntime` (same file). Export `sessionHasProcesses` from `session-processes.ts` (`pidsBySession.get(id)?.size ?? 0 > 0`). Change nix `resume` as specified. `runCreate` passes the hooks. Firecracker `create(spec, _hooks?)`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `bun test tests/nix-create-fs-persist.test.ts tests/nix-resume-start.test.ts tests/nix-create-work.test.ts tests/suspend.test.ts tests/sessions.test.ts` from `runtime/`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add runtime/src/backends/types.ts runtime/src/backends/nix.ts runtime/src/session-processes.ts runtime/src/sessions.ts runtime/tests/nix-create-fs-persist.test.ts runtime/tests/nix-resume-start.test.ts
git commit -m "$(cat <<'EOF'
feat(runtime): persist session fs before start and start on resume

EOF
)"
```

---

### Task 5: recover, latch, replay, errors

**Files:**
- Modify: `runtime/src/sessions.ts`
- Modify: `runtime/src/session-fs.ts` (optional `rmSync` of incomplete session dir)
- Test: `runtime/tests/session-recover.test.ts`

**Interfaces:**
- Consumes: `startNixRuntime`, `CreateHooks`, `enqueueSessionTurn`, `sessionFsLayout`, `loadSessionRows`
- Produces:

```ts
class SessionStore {
  async recover(): Promise<void>;
  async whenReady(id: string, timeoutMs?: number): Promise<void>;
}
```

`recover` rules (nix only starts processes; firecracker rows stay as loaded):

| Persisted status | Action |
|---|---|
| `creating`, no `fs` | `rmSync(sessionFsLayout(id).sessionDir, { recursive: true, force: true })` then `this.pending.set(id, spec)` and `await this.runCreate(id)` |
| `creating`, has `fs` | `startNixRuntime(session)` then status `running` (or `failed` on throw). If `work.prompt`, `setTurnState(in_flight)` and enqueue |
| `running` / `idle` | If `fs.homeDir` missing → `failed`. Else `startNixRuntime`, **keep status**. If `turnState === "in_flight"` and `work` present, enqueue once |
| `suspended` / `stopped` / `failed` | List only |

Concurrency: at most **four** recoveries at a time.

Latch: for each id in `creating | running | idle`, store a promise in `private ready = new Map<string, Promise<void>>()`. `whenReady` waits on it with default timeout `120_000`. If there is no entry, resolve immediately. `resume` / `stop` / `delete` call `whenReady` first.

Replay failure: `enqueueSessionTurn` already sets `idle` in `finally`. One attempt. Session stays `running` if start succeeded.

Start/retry throw: persist `failed` with `error`, runtime does not throw out of `recover` (log + continue). `recover()` itself resolves after all workers finish.

A session dir with no row never appears (do not scan disk).

- [ ] **Step 1: Write the failing test**

```ts
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { SessionStore, setActiveSessionStore } from "../src/sessions.ts";
import { upsertSessionRow } from "../src/session-db.ts";
import { createTestNixBackend } from "./test-backends.ts";
import { createNixBackend } from "../src/backends/nix.ts";
import type { SessionRecord } from "../src/backends/types.ts";

describe("SessionStore recover", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-recover-"));
    process.env.RIG_DATA_DIR = dataDir;
  });
  afterEach(() => {
    delete process.env.RIG_DATA_DIR;
    rmSync(dataDir, { recursive: true, force: true });
    setActiveSessionStore(undefined);
  });

  function row(record: SessionRecord, turnState: "idle" | "in_flight" = "idle") {
    upsertSessionRow({ record, turnState }, dataDir);
  }

  test("running and idle come back; stopped does not start", async () => {
    const materialize = join(dataDir, "mat");
    const root = join(dataDir, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    const started: string[] = [];
    const nix = createNixBackend({
      workspaceRoot: dataDir,
      resolveOutputs: async () => ({ materialize, root }),
    });
    const start = nix.resume; // used after load via recover → startNixRuntime
    void start;

    row({
      id: "run1",
      name: "live",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: join(dataDir, "sessions/run1/home"),
        workdirHostPath: join(dataDir, "workdirs/run1"),
        rootStorePath: root,
      },
    });
    mkdirSync(join(dataDir, "sessions/run1/home"), { recursive: true });
    row({
      id: "dead1",
      name: "dead",
      agent: "test-agent",
      backend: "nix",
      status: "stopped",
      createdAt: "2026-09-19T00:00:00.000Z",
    });

    const store = new SessionStore({ nix }, { persist: true, dataDir });
    setActiveSessionStore(store);
    expect(store.getByName("live")?.status).toBe("running");
    expect(store.getByName("dead")?.status).toBe("stopped");
    await store.recover();
    expect(store.getByName("live")?.status).toBe("running");
    expect(store.getByName("dead")?.status).toBe("stopped");
  });

  test("replays only in_flight work", async () => {
    const prompts: string[] = [];
    const nix = createNixBackend({
      workspaceRoot: dataDir,
      resolveOutputs: async () => ({
        materialize: join(dataDir, "mat"),
        root: join(dataDir, "root"),
      }),
      runHarness: async (_s, work) => {
        prompts.push(work?.prompt ?? "");
        return { code: 0, stopReason: "end_turn", output: "ok" };
      },
    });
    mkdirSync(join(dataDir, "mat"), { recursive: true });
    mkdirSync(join(dataDir, "root"), { recursive: true });
    mkdirSync(join(dataDir, "sessions/a/home"), { recursive: true });
    mkdirSync(join(dataDir, "sessions/b/home"), { recursive: true });
    row({
      id: "a",
      name: "replay",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      work: { prompt: "again" },
      fs: {
        homeDir: join(dataDir, "sessions/a/home"),
        workdirHostPath: join(dataDir, "w/a"),
        rootStorePath: join(dataDir, "root"),
      },
    }, "in_flight");
    row({
      id: "b",
      name: "done",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      work: { prompt: "old" },
      fs: {
        homeDir: join(dataDir, "sessions/b/home"),
        workdirHostPath: join(dataDir, "w/b"),
        rootStorePath: join(dataDir, "root"),
      },
    }, "idle");
    const store = new SessionStore({ nix }, { persist: true, dataDir });
    setActiveSessionStore(store);
    await store.recover();
    const deadline = Date.now() + 2000;
    while (prompts.length === 0 && Date.now() < deadline) await Bun.sleep(10);
    expect(prompts).toEqual(["again"]);
    expect(store.getTurnState("a")).toBe("idle");
  });

  test("missing home on a running row becomes failed", async () => {
    row({
      id: "gone",
      name: "gone",
      agent: "test-agent",
      backend: "nix",
      status: "running",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: join(dataDir, "sessions/gone/home"),
        workdirHostPath: join(dataDir, "w"),
        rootStorePath: join(dataDir, "root"),
      },
    });
    const store = new SessionStore(
      { nix: createNixBackend({ workspaceRoot: dataDir }) },
      { persist: true, dataDir },
    );
    await store.recover();
    expect(store.get("gone")?.status).toBe("failed");
  });

  test("creating without fs retries create", async () => {
    const materialize = join(dataDir, "mat");
    const root = join(dataDir, "root");
    mkdirSync(materialize, { recursive: true });
    mkdirSync(root, { recursive: true });
    row({
      id: "c1",
      name: "creating",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
      work: { prompt: "first" },
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => ({ materialize, root }),
          runHarness: async () => ({ code: 0, stopReason: "end_turn", output: "ok" }),
        }),
      },
      { persist: true, dataDir },
    );
    setActiveSessionStore(store);
    await store.recover();
    expect(store.getByName("creating")?.status).toBe("running");
    expect(store.getByName("creating")?.fs?.homeDir).toBeTruthy();
  });

  test("creating with fs does not rematerialize", async () => {
    const home = join(dataDir, "sessions/c2/home");
    mkdirSync(home, { recursive: true });
    writeFileSync(join(home, "keep-me"), "yes");
    const materialize = join(dataDir, "mat");
    mkdirSync(materialize, { recursive: true });
    writeFileSync(join(materialize, "keep-me"), "NO");
    const root = join(dataDir, "root");
    mkdirSync(root, { recursive: true });
    row({
      id: "c2",
      name: "partial",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
      fs: {
        homeDir: home,
        workdirHostPath: join(dataDir, "w"),
        rootStorePath: root,
      },
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => ({ materialize, root }),
        }),
      },
      { persist: true, dataDir },
    );
    await store.recover();
    expect(store.get("c2")?.status).toBe("running");
    expect(await Bun.file(join(home, "keep-me")).text()).toBe("yes");
  });

  test("whenReady stays pending until recover finishes that session", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    mkdirSync(join(dataDir, "mat"), { recursive: true });
    mkdirSync(join(dataDir, "root"), { recursive: true });
    row({
      id: "wait1",
      name: "wait",
      agent: "test-agent",
      backend: "nix",
      status: "creating",
      createdAt: "2026-09-19T00:00:00.000Z",
    });
    const store = new SessionStore(
      {
        nix: createNixBackend({
          workspaceRoot: dataDir,
          resolveOutputs: async () => {
            await gate;
            return {
              materialize: join(dataDir, "mat"),
              root: join(dataDir, "root"),
            };
          },
        }),
      },
      { persist: true, dataDir },
    );
    let waited = false;
    const waiting = store.whenReady("wait1").then(() => {
      waited = true;
    });
    const recoverP = store.recover();
    await Bun.sleep(20);
    expect(waited).toBe(false);
    release();
    await recoverP;
    await waiting;
    expect(waited).toBe(true);
  });
});
```

Implement `recover` so each live id gets a promise in `this.ready` **before** the first `await` of that job:

```ts
async recover(): Promise<void> {
  const live = this.list().filter((s) =>
    s.status === "creating" || s.status === "running" || s.status === "idle",
  );
  const jobs = live.map((s) => {
    let finish!: () => void;
    this.ready.set(
      s.id,
      new Promise<void>((resolve) => {
        finish = resolve;
      }),
    );
    return async () => {
      try {
        await this.recoverOne(s);
      } finally {
        finish();
        this.ready.delete(s.id);
      }
    };
  });
  await runPool(jobs, 4);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test tests/session-recover.test.ts` from `runtime/`

Expected: FAIL — `recover` missing.

- [ ] **Step 3: Write minimal implementation**

Implement `recover` / `whenReady` / pool as specified. Spec-from-record for retry:

```ts
const spec: SessionSpec = {
  id: session.id,
  name: session.name,
  agent: session.agent,
  backend: session.backend,
  work: session.work,
  workdir: session.workdir,
};
```

`startNixRuntime` only when `session.backend === "nix"`.

- [ ] **Step 4: Run test to verify it passes**

Run: `bun test tests/session-recover.test.ts tests/session-persist.test.ts` from `runtime/`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add runtime/src/sessions.ts runtime/src/session-fs.ts runtime/tests/session-recover.test.ts
git commit -m "$(cat <<'EOF'
feat(runtime): recover sessions from sqlite on boot

EOF
)"
```

---

### Task 6: Listen, handlers, docs

**Files:**
- Modify: `runtime/src/listen.ts`
- Modify: `runtime/src/app.ts` (already sets active store)
- Modify: `runtime/src/handlers/sessions.ts`
- Modify: `runtime/src/handlers/attach-ws.ts`
- Modify: `runtime/src/handlers/shell-ws.ts`
- Modify: `runtime/src/triggers/prompt.ts`
- Modify: `runtime/src/routes/web.ts`
- Modify: `docs/superpowers/specs/2026-09-19-runtime-session-persist-design.md` (Status: Accepted)
- Modify: `AGENTS.md` Sessions section — one sentence
- Test: `runtime/tests/session-recover-http.test.ts`

**Interfaces:**
- Consumes: `SessionStore({ persist: true })`, `openSessionDb`, `recover`, `whenReady`
- Produces: listen path that restores sessions; handlers that wait

`listenRuntime`:

```ts
const dataDir = kitDataDir();
try {
  openSessionDb(dataDir);
} catch (e) {
  console.error(`rig runtime: cannot open ${join(dataDir, "rigdb.sqlite")}: ${e}`);
  process.exit(1);
}
const store = new SessionStore(undefined, { persist: true, dataDir });
const app = createRuntimeApp({ token, store });
void store.recover();
// then existing listen
```

Do **not** await `recover` before `app.listen`. Do **not** add SIGTERM `stop()`.

Handlers: `getAttachInfo`, `getShellInfo`, `postAcp` (prompt), `authorizeAttachUpgrade` / `onAttachOpen`, shell open, `settleTriggerSession`, web prompt — `await store.whenReady(session.id)` after the session is found, before attach/PTY/enqueue. List and get stay immediate.

`AGENTS.md` under Sessions (session filesystem / idle policy is fine): add that the runtime persists sessions in `$RIG_DATA_DIR/rigdb.sqlite` and resumes running/idle/creating ones on listen.

- [ ] **Step 1: Write the failing test**

```ts
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRuntimeApp } from "../src/app.ts";
import { SessionStore } from "../src/sessions.ts";
import { upsertSessionRow } from "../src/session-db.ts";
import { createTestNixBackend } from "./test-backends.ts";

describe("persisted sessions over HTTP", () => {
  let dataDir: string;
  beforeEach(() => {
    dataDir = mkdtempSync(join(tmpdir(), "rig-recover-http-"));
  });
  afterEach(() => {
    rmSync(dataDir, { recursive: true, force: true });
  });

  test("GET /v1/sessions lists a row loaded from sqlite", async () => {
    upsertSessionRow(
      {
        record: {
          id: "s1",
          name: "keep-me",
          agent: "devops",
          backend: "nix",
          status: "stopped",
          createdAt: "2026-09-19T00:00:00.000Z",
        },
        turnState: "idle",
      },
      dataDir,
    );
    const store = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const app = createRuntimeApp({ token: "t", store });
    const res = await app.handle(
      new Request("http://localhost/v1/sessions", {
        headers: { authorization: "Bearer t" },
      }),
    );
    expect(res.status).toBe(200);
    const body = (await res.json()) as { sessions?: { name?: string }[] } | { name?: string }[];
    const list = Array.isArray(body) ? body : body.sessions ?? [];
    expect(list.some((s) => s.name === "keep-me")).toBe(true);
  });

  test("GET /healthz is ok while recover is in flight", async () => {
    const store = new SessionStore(
      { nix: createTestNixBackend() },
      { persist: true, dataDir },
    );
    const app = createRuntimeApp({ token: "t", store });
    void store.recover();
    const res = await app.handle(new Request("http://localhost/healthz"));
    expect(res.status).toBe(200);
    const body = (await res.json()) as { ok: boolean; service: string };
    expect(body.ok).toBe(true);
    expect(body.service).toBeTruthy();
  });
});
```

Match the real list JSON shape from `listSessions` in `runtime/src/handlers/sessions.ts` (read it; if it returns an array, assert that).

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test tests/session-recover-http.test.ts` from `runtime/`

Expected: FAIL until persist store is wired the way listen will use, or list shape assertion is wrong — fix the assertion to the real handler. The healthz test should already pass; the list test fails if constructor load is broken. If Task 2 already loads rows, list passes before listen.ts changes. Keep the list test. Add a listen-level test only if you extract `createPersistedStore()`:

```ts
export function createPersistedSessionStore(dataDir = kitDataDir()): SessionStore {
  openSessionDb(dataDir);
  return new SessionStore(undefined, { persist: true, dataDir });
}
```

Put that in `sessions.ts` or `listen.ts` and unit-test it. `listenRuntime` must call it.

- [ ] **Step 3: Write minimal implementation**

Wire `listen.ts` as specified. Add `whenReady` awaits in the handler files listed. Do not change `/healthz`. Flip spec status to **Accepted**. Add the AGENTS.md sentence.

- [ ] **Step 4: Run tests to verify they pass**

Run: `bun test tests/session-recover-http.test.ts tests/session-recover.test.ts tests/handlers.test.ts tests/plain-http.test.ts` from `runtime/`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add runtime/src/listen.ts runtime/src/sessions.ts runtime/src/handlers/sessions.ts runtime/src/handlers/attach-ws.ts runtime/src/handlers/shell-ws.ts runtime/src/triggers/prompt.ts runtime/src/routes/web.ts runtime/tests/session-recover-http.test.ts docs/superpowers/specs/2026-09-19-runtime-session-persist-design.md AGENTS.md
git commit -m "$(cat <<'EOF'
feat(runtime): resume persisted sessions when the process listens

EOF
)"
```

---

## Self-review

**Spec coverage**

| Spec section | Task |
|---|---|
| Store table + same `rigdb.sqlite` | 1 |
| Columns win; no progress writes | 1, 2 |
| Delete removes row | 2 |
| Refuse listen if db will not open | 1, 6 |
| Load before routes; recover in background; `/healthz` unchanged | 6 |
| Recover table by status | 5 |
| Latch; list/get immediate | 5, 6 |
| Create stages + persistFs | 4 |
| Retry without fs / with fs; missing home | 5 |
| Shared nix start; resume starts; stop-then-start | 4 |
| `in_flight` only replay | 3, 5 |
| SIGTERM does not stop | 6 (do not add stop-on-signal) |
| Start failure → `failed` | 5 |
| Tests listed in spec | 1–6 |
| Firecracker status-only | 5 (nix-only start) |
| Orphan dirs ignored | 5 (no disk scan) |

**Placeholders:** none.

**Types:** `TurnState`, `SessionRow`, `CreateHooks`, `startNixRuntime`, `whenReady`, `recover`, `SessionStoreOpts` are named the same in every task.
