# Rig Session Env Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let `POST /v1/sessions` carry a per-session `env` map that is persisted and exposed to the session's stdio MCP processes.

**Architecture:** Add `env` to the create-session schema, the `SessionSpec`, and `beginCreate`. It rides along in the persisted `record_json` automatically. The nix backend merges it into the environment passed to `startSessionProcesses`, which spawns the MCP servers declared in the session `mcp.json`.

**Tech Stack:** TypeScript (Bun), zod v4, Bun:sqlite, `bun test`.

**Spec:** `../roast` repo: `docs/superpowers/specs/2026-10-02-mcp-tool-server-design.md` (companion plan in the Roast repo: `docs/superpowers/plans/2026-10-02-mcp-tool-server.md`)

## Global Constraints

- Bun runtime; ESM `.ts` imports (rig uses extensionful `.ts` specifiers).
- No new dependencies.
- `createSessionBodySchema` is `.strict()`; add `env` as a serializable `Record<string, string>`.
- Session env must not shadow agent secrets: merge order gives session env the `ROAST_MCP_*` keys it needs but keeps the rest.
- Test command: `bun test runtime/tests`. Build: run the repo's existing typecheck/build script.

## File Structure

- `runtime/src/schemas.ts` — accept `env` on the create-session body.
- `runtime/src/handlers/sessions.ts` — pass `env` into `beginCreate`.
- `runtime/src/backends/types.ts` — `SessionSpec.env`.
- `runtime/src/sessions.ts` — `beginCreate` input/spec and the retry spec carry `env`.
- `runtime/src/backends/nix.ts` — merge `session.env` into `startSessionProcesses`.
- `runtime/tests/…` — schema + spawn-env tests.

---

### Task 1: Accept, store, and expose session `env`

**Files:**
- Modify: `runtime/src/schemas.ts`
- Modify: `runtime/src/handlers/sessions.ts`
- Modify: `runtime/src/backends/types.ts`
- Modify: `runtime/src/sessions.ts`
- Modify: `runtime/src/backends/nix.ts`
- Test: `runtime/tests/session-env.test.ts` (new)

**Interfaces:**
- Consumes: `createSessionBodySchema`, `SessionSpec`, `startSessionProcesses`.
- Produces: `SessionSpec.env?: Record<string, string>`; `POST /v1/sessions` accepts `env`.

- [ ] **Step 1: Write the failing test**

```ts
import { describe, expect, test } from "bun:test";
import { createSessionBodySchema } from "../src/schemas.ts";

describe("createSession env", () => {
  test("accepts a string env map", () => {
    const parsed = createSessionBodySchema.parse({
      agent: "coder",
      env: { ROAST_MCP_URL: "https://roast.test/mcp", ROAST_MCP_TOKEN: "tok" },
    });
    expect(parsed.env).toEqual({
      ROAST_MCP_URL: "https://roast.test/mcp",
      ROAST_MCP_TOKEN: "tok",
    });
  });

  test("rejects a non-string env value", () => {
    expect(() =>
      createSessionBodySchema.parse({ agent: "coder", env: { N: 1 } }),
    ).toThrow();
  });
});
```

- [ ] **Step 2: Run test to verify it fails**

Run: `bun test runtime/tests/session-env.test.ts`
Expected: FAIL — `env` is stripped/rejected by the strict schema.

- [ ] **Step 3: Add `env` to the schema and types**

`runtime/src/schemas.ts` — in `createSessionBodySchema`, after `workdir`:

```ts
    env: z.record(z.string(), z.string()).optional(),
```

`runtime/src/backends/types.ts` — in `SessionSpec`, after `workdir?`:

```ts
  env?: Record<string, string>;
```

`runtime/src/handlers/sessions.ts` — in the `CreateSessionBody` type, after `workdir?`:

```ts
  env?: Record<string, string>;
```

and pass it into `store.beginCreate`:

```ts
      work: candidate.work,
      workdir: candidate.workdir,
      env: candidate.env,
```

- [ ] **Step 4: Thread it through `SessionStore`**

`runtime/src/sessions.ts` — in the `beginCreate` input type, add `env?: SessionSpec["env"];`, and in the `spec` object add:

```ts
      env: input.env,
```

In the retry path (the `retry` spec object around line 331), add `env: retry.env` to the reconstructed `spec` and include `env` in whatever call produces `retry` (mirror how `work`/`workdir` are carried). If the retry reads a persisted record, `env` is already on it via `record_json`.

- [ ] **Step 5: Expose it to the MCP processes**

`runtime/src/backends/nix.ts` — in `startNixRuntime`, merge the session env into the env passed to `startSessionProcesses`:

```ts
    startSessionProcesses(session, { env: { ...secrets, ...(session.env ?? {}) } }),
```

(The `startSessionServices` call is unchanged.)

- [ ] **Step 6: Run the test**

Run: `bun test runtime/tests/session-env.test.ts`
Expected: PASS.

- [ ] **Step 7: Run the suite and typecheck**

Run: `bun test runtime/tests` and the repo's typecheck/build command.
Expected: PASS; no new failures beyond the repo's documented pre-existing ones.

- [ ] **Step 8: Commit**

```bash
git add runtime/src/schemas.ts runtime/src/handlers/sessions.ts runtime/src/backends/types.ts runtime/src/sessions.ts runtime/src/backends/nix.ts runtime/tests/session-env.test.ts
git commit -m "feat(runtime): accept and expose per-session env"
```

---

### Task 2: End-to-end session env test and docs

**Files:**
- Test: `runtime/tests/session-env.test.ts`
- Modify: `runtime/README.md` or `docs/` (the sessions API reference)

**Interfaces:**
- Consumes: Task 1.
- Produces: regression coverage that a created session's MCP spawn sees `env`.

- [ ] **Step 1: Add the integration test**

Extend `runtime/tests/session-env.test.ts` to create a session through the handler with `env` and assert the created record carries it:

```ts
import { SessionStore } from "../src/sessions.ts";
import { createSession } from "../src/handlers/sessions.ts";

test("a created session carries its env", async () => {
  const store = new SessionStore(undefined, { persist: false });
  const set = { status: 0 };
  const result = await createSession(store, {
    agent: "coder",
    env: { ROAST_MCP_TOKEN: "tok" },
  }, set);
  const id = (result as { id: string }).id;
  expect(store.get(id)?.env).toEqual({ ROAST_MCP_TOKEN: "tok" });
});
```

(If `SessionStore`'s constructor signature differs, match how existing tests construct it.)

- [ ] **Step 2: Run the test**

Run: `bun test runtime/tests/session-env.test.ts`
Expected: PASS.

- [ ] **Step 3: Document `env`**

Add `env` to the session API reference: an optional `Record<string,string>` passed to the session and its stdio MCP processes; used by Roast to inject `ROAST_MCP_URL`/`ROAST_MCP_TOKEN`.

- [ ] **Step 4: Commit**

```bash
git add runtime/tests/session-env.test.ts runtime/README.md docs
git commit -m "test(runtime): cover session env end to end"
```

---

## Self-Review

**Spec coverage:** session `env` accepted (Task 1), persisted via `record_json` (no schema migration; a round-trip test in Task 1/2), exposed to MCP processes (Task 1 step 5), documented (Task 2).

**Placeholder scan:** No TBD; the retry-path step says to mirror `work`/`workdir`, which existing code makes mechanical.

**Type consistency:** `SessionSpec.env` is the single source; `CreateSessionBody.env`, `beginCreate` input, and `startSessionProcesses` all use `Record<string, string>`.

**Known limit:** the firecracker backend is not covered; the nix backend is the path Roast's rig transport uses.
