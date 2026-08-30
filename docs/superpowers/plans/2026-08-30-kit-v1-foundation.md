# kit + runtime + hub — split and kit v1 foundation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Establish the **three-project** monorepo boundary and ship **`kit` CLI** v1 foundation (compose, registry client, materialize). Scaffold **`runtime`** as a separate package (TLS API stub + `nix` backend). **`hub`** is a peer product — see hub design + hub plan (not inlined here).

**Architecture:** `kit` never embeds the supervisor; it calls `runtime` over TLS + API token. Shared Nix `modules/` + `layers/` + `agents/` feed kit and runtime. Hub is the human registry UX (own app, own plan).

**Tech Stack:** Bun/TypeScript (`kit`, `runtime`), Nix/devenv/secretspec; hub = Next.js (see hub design).

## Global Constraints

- **Three projects:** `kit/`, `runtime/`, `hub/` — clear boundaries (`AGENTS.md`).
- CLI name is **`kit`**.
- Auth to runtime: **TLS** + **API token**.
- Sandbox: **default deny**; later layers **may widen**.
- Skills: local path or **GitHub repo** (`npx skills add` model).
- Remote layer fetch in **kit** v1; hub website = **separate plan**.
- Do not commit `agent-tools/`.
- Conventional commits; push `main`.

## File map (target)

```
kit/                     # was cli/ — move/rename
  package.json
  src/index.ts
  src/lib/...
  tests/...
runtime/
  package.json
  src/server.ts
  src/backends/{types,nix,firecracker}.ts
hub/                     # placeholder README only in this plan
  README.md              # “Hub website — see docs/superpowers/plans (upcoming)”
modules/ agent/ ...
layers/ agents/
docs/superpowers/
AGENTS.md
```

---

### Task 1: Rename project to kit + Bun test harness

**Files:**
- Modify: `package.json`
- Create: `cli/src/index.ts` (replace agentfile branding)
- Create: `tests/cli/parse.test.ts`
- Modify: `README.md` (kit-focused quickstart)
- Delete/ignore: stale agentfile references

**Interfaces:**
- Produces: `kit` bin → `bun run cli/src/index.ts`; `bun test` runs tests

- [ ] **Step 1: Write failing parse test for stack extraction**

```ts
// tests/cli/parse.test.ts
import { describe, expect, test } from "bun:test";
import { parseStackFromNix } from "../../cli/src/lib/parse.ts";

describe("parseStackFromNix", () => {
  test("extracts quoted layer names", () => {
    const nix = `stack = [ "base" "gitlab" "github" ];`;
    expect(parseStackFromNix(nix)).toEqual(["base", "gitlab", "github"]);
  });
});
```

- [ ] **Step 2: Run test — expect fail or pass if parse.ts already exists**

Run: `cd /workspace && bun test tests/cli/parse.test.ts`
Expected: PASS if `parse.ts` already correct; else FAIL missing module

- [ ] **Step 3: Update package.json**

```json
{
  "name": "kit",
  "version": "0.1.0",
  "private": true,
  "type": "module",
  "bin": { "kit": "./cli/src/index.ts" },
  "scripts": {
    "kit": "bun run ./cli/src/index.ts",
    "test": "bun test",
    "supervisor": "bun run ./supervisor/src/server.ts"
  },
  "engines": { "bun": ">=1.1.0" }
}
```

- [ ] **Step 4: Rebrand CLI help to `kit`** in `cli/src/index.ts` (commands: `list-layers`, `list-agents`, `inspect`, `stack`, `compose`, `pull`, `supervisor` helpers later)

- [ ] **Step 5: Run tests + commit**

```bash
bun test
git add -A
git commit -m "feat: rename CLI to kit and add bun test harness"
git push -u origin main
```

---

### Task 2: Composition engine — depends, file merge, sandbox widen

**Files:**
- Create: `cli/src/lib/compose.ts`
- Create: `cli/src/lib/sandbox.ts`
- Create: `cli/src/lib/files.ts`
- Create: `tests/compose/files.test.ts`
- Create: `tests/compose/sandbox.test.ts`
- Create: `tests/compose/depends.test.ts`

**Interfaces:**
- Produces:
  - `resolveDepends(layers: Record<string, LayerDecl>, stack: string[]): string[]`
  - `mergeFiles(contributions: FileContribution[]): { files: Map<string, string>; errors: string[] }`
  - `mergeSandbox(policies: SandboxPolicy[]): SandboxPolicy` (union allows; later widens)

- [ ] **Step 1: Failing tests**

```ts
// tests/compose/files.test.ts
import { describe, expect, test } from "bun:test";
import { mergeFiles } from "../../cli/src/lib/files.ts";

test("merges AGENTS.md in stack order", () => {
  const r = mergeFiles([
    { path: "AGENTS.md", content: "from base\n", layer: "base" },
    { path: "AGENTS.md", content: "from gitlab\n", layer: "gitlab" },
  ], { mergeable: ["AGENTS.md"] });
  expect(r.errors).toEqual([]);
  expect(r.files.get("AGENTS.md")).toContain("from base");
  expect(r.files.get("AGENTS.md")).toContain("from gitlab");
  expect(r.files.get("AGENTS.md")!.indexOf("from base")).toBeLessThan(
    r.files.get("AGENTS.md")!.indexOf("from gitlab"),
  );
});

test("conflicts on differing non-mergeable paths", () => {
  const r = mergeFiles([
    { path: "config.yml", content: "a", layer: "a" },
    { path: "config.yml", content: "b", layer: "b" },
  ], { mergeable: ["AGENTS.md"] });
  expect(r.errors.length).toBe(1);
});

test("identical content is ok", () => {
  const r = mergeFiles([
    { path: "config.yml", content: "same", layer: "a" },
    { path: "config.yml", content: "same", layer: "b" },
  ], { mergeable: [] });
  expect(r.errors).toEqual([]);
  expect(r.files.get("config.yml")).toBe("same");
});
```

```ts
// tests/compose/sandbox.test.ts
import { describe, expect, test } from "bun:test";
import { mergeSandbox, emptySandbox } from "../../cli/src/lib/sandbox.ts";

test("default empty deny", () => {
  expect(mergeSandbox([])).toEqual(emptySandbox());
});

test("later layers widen network allows", () => {
  const m = mergeSandbox([
    { networkAllow: [{ domain: "gitlab.com" }], fsWriteAllow: ["/workspace"] },
    { networkAllow: [{ domain: "github.com" }], fsWriteAllow: ["/tmp/kit"] },
  ]);
  expect(m.networkAllow.map((x) => x.domain).sort()).toEqual(["github.com", "gitlab.com"]);
  expect(m.fsWriteAllow.sort()).toEqual(["/tmp/kit", "/workspace"]);
});
```

```ts
// tests/compose/depends.test.ts
import { describe, expect, test } from "bun:test";
import { resolveDepends } from "../../cli/src/lib/compose.ts";

test("inserts depends before depender", () => {
  const layers = {
    base: { depends: [] },
    git: { depends: ["base"] },
    gitlab: { depends: ["git"] },
  };
  expect(resolveDepends(layers, ["gitlab"])).toEqual(["base", "git", "gitlab"]);
});

test("rejects cycles", () => {
  expect(() => resolveDepends({ a: { depends: ["b"] }, b: { depends: ["a"] } }, ["a"])).toThrow(/cycle/i);
});
```

- [ ] **Step 2: Run tests — expect FAIL**

Run: `bun test tests/compose/`

- [ ] **Step 3: Implement `files.ts`, `sandbox.ts`, `compose.ts` until green**

- [ ] **Step 4: Commit**

```bash
git add cli/src/lib tests/compose
git commit -m "feat: layer compose engine for files, sandbox, and depends"
git push origin main
```

---

### Task 3: Extend Nix layer options + git layer + sandbox on gitlab/github

**Files:**
- Modify: `modules/agent/layer.nix`
- Modify: `modules/agent/default.nix` (if needed)
- Create: `layers/git/default.nix`, `layers/git/SKILL.md`
- Modify: `layers/gitlab/default.nix`, `layers/github/default.nix`, `layers/base/default.nix`
- Modify: `agents/devops/default.nix` stack to include `git` via depends

**Interfaces:**
- Layer options add: `depends`, `sandbox.network.allow`, `sandbox.fs.writeAllow`, `skills[].repo` / `skills[].skill`, `files` with mergeable flag support documented in comments

- [ ] **Step 1: Extend `layer.nix` with depends + sandbox + skill repo fields** (full option block in file)

- [ ] **Step 2: Add `layers/git` and set `gitlab.depends = [ "git" ]`, github similarly if needed; sandbox allows for forge domains**

- [ ] **Step 3: `kit stack devops` / inspect shows resolved order base→git→gitlab→github**

- [ ] **Step 4: Commit**

```bash
git commit -m "feat: nix layer options for depends, sandbox, and git layer"
git push origin main
```

---

### Task 4: Named registry client + layer pull cache

**Files:**
- Create: `kit.toml.example`
- Create: `cli/src/lib/registry.ts`
- Create: `cli/src/lib/skills-github.ts`
- Create: `tests/registry/registry.test.ts`
- Modify: `cli/src/index.ts` — `kit pull`, `kit compose`

**Interfaces:**
- `loadKitConfig(path): KitConfig` with `registries: Record<string, { nix?: { cache: string }; oci?: { repo: string }; layers?: { baseUrl: string } }>`
- `pullLayer(ref: string, cfg: KitConfig, cacheDir: string): Promise<string>` — resolves `registry/name@tag` or path into cache dir
- `fetchGithubSkill(repo: string, skill?: string, dest: string): Promise<void>` — thin wrapper documenting `npx skills add` invocation or git sparse checkout

- [ ] **Step 1: Test config parse + local path pull**

```ts
test("pullLayer copies local path refs into cache", async () => {
  // create temp layer dir + kit.toml pointing local registry root
  // expect cache contains layer files
});
```

- [ ] **Step 2: Implement registry + `kit pull <ref>`**

- [ ] **Step 3: Document tags `name@latest` in kit.toml.example**

- [ ] **Step 4: Commit**

```bash
git commit -m "feat: named registry client and layer pull cache"
git push origin main
```

---

### Task 5: Supervisor TLS API + nix backend + sessions

**Files:**
- Create: `supervisor/src/server.ts`
- Create: `supervisor/src/auth.ts`
- Create: `supervisor/src/sessions.ts`
- Create: `supervisor/src/backends/types.ts`
- Create: `supervisor/src/backends/nix.ts`
- Create: `supervisor/src/backends/firecracker.ts` (throws / notImplemented for run)
- Create: `tests/supervisor/sessions.test.ts`
- Create: `scripts/gen-dev-certs.ts` or openssl one-liner in README

**Interfaces:**
- `Backend` interface: `create(session)`, `suspend?`, `resume?`, `attachTtyInfo(session)`
- `POST /v1/sessions` body `{ name?, agent, backend, work? }` → `{ id, name, acpUrl?, attachUrl, status }`
- `GET /v1/sessions/by-name/:name`
- Auth middleware: `Authorization: Bearer <token>`
- Listen HTTPS only (dev self-signed)

- [ ] **Step 1: Unit test session store create-with-work + by-name**

- [ ] **Step 2: Implement in-memory session store + nix backend that records agent/stack (no real devenv required in unit test)**

- [ ] **Step 3: HTTPS server with token auth; integration test with `curl -k`**

- [ ] **Step 4: `kit serve` / `bun run supervisor` documented**

- [ ] **Step 5: Commit**

```bash
git commit -m "feat: supervisor HTTPS API with nix backend and named sessions"
git push origin main
```

---

### Task 6: OpenCode hooks materializer (minimal) + README polish

**Files:**
- Create: `cli/src/lib/hooks/opencode.ts`
- Create: `tests/hooks/opencode.test.ts`
- Modify: `README.md`

**Interfaces:**
- `materializeOpenCodeHooks(hooks: PortableHook[], outDir: string): void` writes a stub plugin exporting `tool.execute.before` / `event` mappings

- [ ] **Step 1: Test writes plugin file containing tool.execute.before when portable `tool.before` present**

- [ ] **Step 2: Implement + wire `kit compose --harness opencode`**

- [ ] **Step 3: Update README with architecture pointer to AGENTS.md**

- [ ] **Step 4: Commit + push**

```bash
git commit -m "feat: OpenCode hooks materializer and README for kit v1"
git push origin main
```

---

## Spec coverage (self-check)

| Spec item | Task |
|---|---|
| kit CLI Bun | 1 |
| Layer compose files/sandbox/depends | 2 |
| Nix layer options + examples | 3 |
| Remote registry fetch | 4 |
| Supervisor TLS+token, named sessions, create+work | 5 |
| nix backend; firecracker stub | 5 |
| OpenCode hooks | 6 |
| Firecracker real VMM / ACP bridge / warm snapshots | roadmap (not this plan) |

## Execution

Proceeding with **inline execution** of Tasks 1→6 on branch `main` (user: "let's go").
