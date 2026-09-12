# Layer webhook triggers implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Layers and agents declare webhook triggers; the supervisor authenticates vendor POSTs and runs Mustache prompts or short TypeScript handlers.

**Architecture:** Provider layers own auth, kinds, and routes. Behavior layers and `agent.triggers` subscribe to kinds. Nix materializes `trigger-providers.json`, `triggers.json`, and prompt/handler files. Runtime mounts `/v1/agents/:agent/<route>` without Bearer auth, then upserts sessions for prompts.

**Tech Stack:** Nix modules, Bun/TypeScript (runtime + handlers), Mustache, secretspec SDK, Elysia, bun:sqlite for dedup, `slopkit/rig-website` for docs.

**Spec:** [`docs/superpowers/specs/2026-09-12-layer-triggers-design.md`](../specs/2026-09-12-layer-triggers-design.md)

## Global Constraints

- Nix owns composition. TypeScript does not parse `default.nix` or merge trigger files.
- Runtime has no vendor name switches (`slack`, `gitlab`, `github` never appear in runtime source except tests/fixtures).
- Webhook routes are not behind `bearerGuard`. Auth is `auth.env` via secretspec.
- HMAC of the vendor body stays valid: session/workdir only on the query string.
- Handler TypeScript is `bun <file>`, not `import()` into the supervisor.
- When supervisor HTTP changes, bump `runtime/package.json` `version`.
- Product docs go in GitLab `slopkit/rig-website`. Do not add `website/` in this repo.
- Conventional commits. Do not commit secrets or `dist/rig-*`.

## File map

| File | Responsibility |
|------|----------------|
| `modules/agent/layer.nix` | `triggerProvider` + `triggers` options |
| `modules/agent/options.nix` | `agent.triggers` |
| `modules/agent/lib.nix` | Export + collect (later name wins) |
| `modules/agent/materialize.nix` | Write catalog + prompt/handler copies |
| `modules/agent/flake.nix` | Engine check for catalog files / unknown kind |
| `layers/slack-triggers/` | Slack auth, kinds, route |
| `layers/gitlab-triggers/` | GitLab token auth, kinds, per-trigger route |
| `layers/github-triggers/` | GitHub HMAC, kinds, per-trigger route |
| `layers/slack-mention-reactions/` | `eyes.ts` handler trigger |
| `agents/support/` | Agent `triggers.mention` prompt |
| `flake.nix` | Register new layers/agent |
| `runtime/src/routes/webhooks.ts` | Unauthenticated webhook mount |
| `runtime/src/triggers/` | Catalog load, auth, match, dedup, Mustache, handler spawn, prompt enqueue |
| `runtime/package.json` | `mustache` dep + version bump |
| `rig/src/lib/nix-eval.ts` | Export types for inspect |
| `docs/superpowers/roadmap.md` | Promote the webhook-ingress bullet |
| `AGENTS.md` | List `triggers` / `triggerProvider` |
| `slopkit/rig-website` | Triggers docs page |

---

### Task 1: Nix options for providers and triggers

**Files:**
- Modify: `modules/agent/layer.nix` (after `hooks`)
- Modify: `modules/agent/options.nix`
- Test: `modules/agent/flake.nix` (eval a module that sets the new options)

**Interfaces:**
- Consumes: existing `layer.nix` submodule
- Produces: `agent.layers.<n>.triggerProvider`, `agent.layers.<n>.triggers`, `agent.triggers`

- [ ] **Step 1: Add options**

In `layer.nix`, after `hooks`:

```nix
triggerProvider = lib.mkOption {
  type = lib.types.nullOr (lib.types.submodule (import ./trigger-provider.nix { inherit lib; }));
  default = null;
  description = "Vendor webhook ingress: auth, kinds, routes. Null if this layer is not a provider.";
};

triggers = lib.mkOption {
  type = lib.types.attrsOf (lib.types.submodule (import ./trigger.nix { inherit lib; }));
  default = { };
  description = "Triggers this layer contributes. Later stack entries win on the same name.";
};
```

Put the nested option types in `modules/agent/trigger-provider.nix` and `modules/agent/trigger.nix` so `layer.nix` stays readable.

`trigger.nix`: `provider` (str), `kind` (str), `prompt` (nullOr path, default null), `handler` (nullOr path, default null). Assert exactly one of prompt/handler in the submodule `config` assertions.

`trigger-provider.nix`: `id` (str matching `[a-z0-9][a-z0-9-]*`), `auth.env`, optional `auth.header`, optional `auth.hmac` (`header`, `algorithm` default `"sha256"`, `prefix` default `""`, `message` default `"{{body}}"`), `routes` list of `{ path }`, `kinds` attrs of `{ match.headers`, `match.payload`, `dedup.header`, `dedup.payload`, `respond` }`.

In `options.nix`:

```nix
triggers = lib.mkOption {
  type = lib.types.attrsOf (lib.types.submodule (import ./trigger.nix { inherit lib; }));
  default = { };
  description = "Agent-level triggers. Applied after the layer stack (later name wins).";
};
```

Provider assertion: `auth.header` or `auth.hmac` must be set when `triggerProvider != null`.

- [ ] **Step 2: Engine smoke still evaluates**

Run: `nix build -L .#checks.x86_64-linux.eval-empty` (or the engine check `eval-empty` via `nix flake check` path `modules/agent`).

Expected: PASS. Empty agent has no providers.

- [ ] **Step 3: Commit**

```bash
git add modules/agent/layer.nix modules/agent/options.nix modules/agent/trigger.nix modules/agent/trigger-provider.nix
git commit -m "feat(nix): add trigger and triggerProvider layer options"
```

---

### Task 2: evalKit collect and materialize

**Files:**
- Modify: `modules/agent/lib.nix` (`exportLayer`, `evalKit` agent result)
- Modify: `modules/agent/materialize.nix`
- Modify: `rig/src/lib/nix-eval.ts` (types only if inspect breaks)

**Interfaces:**
- Consumes: options from Task 1
- Produces: `agent.triggers` list, `agent.triggerProviders` attrs; files `triggers.json`, `trigger-providers.json`, `triggers/prompts/<name>.md`, `triggers/handlers/<name>.ts`

- [ ] **Step 1: Collect like skills**

Later stack layer wins on trigger name, then `cfg.triggers` overlays. Providers: later stack wins on `triggerProvider.id`. Fail eval if two providers share a `routes[].path` on the same agent. Fail if a trigger's `provider`/`kind` is missing. Fail if `files` has a path under `triggers/`.

Export provider without secret values. Export trigger with `prompt`/`handler` as store paths or null.

- [ ] **Step 2: Materialize**

Copy prompt → `$out/triggers/prompts/<name>.md`. Copy handler → `$out/triggers/handlers/<name>.ts` (keep `.ts` even if source was `.mjs`). JSON catalogs as in the spec. Do not Mustache-render at build time.

- [ ] **Step 3: Failing engine check, then implement until it passes**

In `modules/agent/flake.nix` checks, add `triggers-catalog` that materializes:

```nix
agentModule = { ... }: {
  agent.name = "trig";
  agent.stack = [ "p" "b" ];
  agent.layers.p = {
    enable = true;
    triggerProvider = {
      id = "slack";
      auth = { env = "SLACK_SIGNING_SECRET"; hmac = { header = "x-slack-signature"; }; };
      routes = [{ path = "webhooks/slack"; }];
      kinds.app_mention = { match.payload."event.type" = "app_mention"; };
    };
  };
  agent.layers.b = {
    enable = true;
    depends = [ "p" ];
    triggers.eyes = {
      provider = "slack";
      kind = "app_mention";
      handler = builtins.toFile "eyes.ts" "export {}\n";
    };
  };
  agent.triggers.mention = {
    provider = "slack";
    kind = "app_mention";
    prompt = builtins.toFile "mention.md" "hi {{payload.event.text}}";
  };
};
```

Assert with `jq`:

- `.providers.slack.auth.env == "SLACK_SIGNING_SECRET"`
- no secret material in the JSON
- `.triggers[] | select(.name=="eyes") | .handler` relative path exists on disk
- prompt file contains the raw `{{payload.event.text}}` string

Second check `triggers-unknown-kind` must fail `evalKit` when `kind = "nope"`.

- [ ] **Step 4: Commit**

```bash
git add modules/agent/lib.nix modules/agent/materialize.nix modules/agent/flake.nix rig/src/lib/nix-eval.ts
git commit -m "feat(nix): materialize trigger catalogs and prompt files"
```

---

### Task 3: First-party provider layers

**Files:**
- Create: `layers/slack-triggers/default.nix`, `flake.nix`, `secretspec` via the current secrets Nix options (follow `layers/gitlab` after secret-guard lands, or `secretspec.toml` if HEAD still uses files)
- Create: `layers/gitlab-triggers/` (token header `x-gitlab-token`, kinds from spec, route `webhooks/gitlab/:trigger`, dedup `x-gitlab-event-uuid`)
- Create: `layers/github-triggers/` (HMAC `x-hub-signature-256`, prefix `sha256=`, kinds from spec, route `webhooks/github/:trigger`, dedup `x-github-delivery`)
- Modify: `flake.nix` `kitLayers` / `kitLayerMeta`

**Interfaces:**
- Consumes: Task 1 options
- Produces: three layers with `enable = mkDefault false` and **no** default `triggers`

Kinds (GitLab header values):

| id | `match.headers.x-gitlab-event` |
|----|----------------------------------|
| `merge_request` | `Merge Request Hook` |
| `push` | `Push Hook` |
| `issue` | `Issue Hook` |
| `note` | `Note Hook` |
| `pipeline` | `Pipeline Hook` |

GitHub kinds match `x-github-event` to `pull_request`, `push`, `issues`, `issue_comment`.

Slack `url_verification` has `respond.body = ''{"challenge":"{{payload.challenge}}"}''`. Slack HMAC `message = "v0:{{headers.x-slack-request-timestamp}}:{{body}}"`, prefix `v0=`.

- [ ] **Step 1: Add layers and umbrella wiring**
- [ ] **Step 2: `nix eval .#kitCatalog.layers --json` includes the three ids**
- [ ] **Step 3: Commit**

```bash
git add layers/slack-triggers layers/gitlab-triggers layers/github-triggers flake.nix
git commit -m "feat(layers): add slack, gitlab, and github trigger providers"
```

---

### Task 4: Eyes behavior layer and support agent

**Files:**
- Create: `layers/slack-mention-reactions/default.nix`, `flake.nix`, `eyes.ts`
- Create: `agents/support/default.nix`, `flake.nix`, `prompts/mention.md`
- Modify: `flake.nix` packages/checks like `gitlab-only`

**Interfaces:**
- Consumes: `slack-triggers` kinds
- Produces: handler trigger `eyes`; agent trigger `mention`

`eyes.ts` reads stdin JSON, POSTs `https://slack.com/api/reactions.add` with `Bearer ${SLACK_BOT_TOKEN}`, body `{ channel: payload.event.channel, timestamp: payload.event.ts, name: "eyes" }`. Exit 1 if the API `ok` is false.

`prompts/mention.md`:

```
A Slack mention arrived.

Channel: {{payload.event.channel}}
User: {{payload.event.user}}
Text: {{payload.event.text}}

Reply in that channel. Be brief.
```

`agents/support/flake.nix` imports layer modules with relative `import ../../layers/...` like `agents/devops/flake.nix`. No `lib.triggers` import.

- [ ] **Step 1: Implement layer + agent**
- [ ] **Step 2: Flake check that support materialize has both triggers and `webhooks/slack` on the slack provider**
- [ ] **Step 3: Commit**

```bash
git add layers/slack-mention-reactions agents/support flake.nix
git commit -m "feat: add slack mention eyes layer and support agent"
```

---

### Task 5: Webhook HTTP auth and routing

**Files:**
- Create: `runtime/src/triggers/catalog.ts` (read JSON from a directory)
- Create: `runtime/src/triggers/auth.ts` (token header + HMAC)
- Create: `runtime/src/routes/webhooks.ts`
- Modify: `runtime/src/routes/index.ts` (register **without** bearer)
- Modify: `runtime/src/app/deps.ts` (optional `agentHomeFor: (agent: string) => string | null` for tests)
- Modify: `runtime/package.json` version `0.3.35` → `0.3.36`, add `mustache` if used this task or next
- Test: `runtime/tests/webhooks.test.ts`

**Interfaces:**
- Consumes: materialized catalogs
- Produces: `POST /v1/agents/:agent/*` that 401s on bad HMAC, 404 if agent home missing

Resolve agent home in v1 from the realized materialize path of a pulled image (`local-images` name match, `latest` if untagged). Tests inject a temp dir via deps.

HMAC: `createHmac("sha256", secret).update(message).digest("hex")`, then `prefix + hex`, `timingSafeEqual`. Token: same helper as `tokensEqual` on header vs secret.

- [ ] **Step 1: Failing test**

```ts
test("webhook HMAC failure is 401 and is not Bearer-gated", async () => {
  const home = writeFixtureHome(); // trigger-providers.json slack hmac
  const app = createRuntimeApp({
    token: "runtime-token",
    agentHomeFor: () => home,
  });
  const res = await app.handle(
    new Request("http://x/v1/agents/support/webhooks/slack", {
      method: "POST",
      headers: { "x-slack-signature": "v0=dead", "x-slack-request-timestamp": "1" },
      body: "{}",
    }),
  );
  expect(res.status).toBe(401);
});
```

A second test: valid Slack signature (compute with `SLACK_SIGNING_SECRET` in the test secrets stub) and `url_verification` payload returns 200 `{"challenge":"abc"}` once Task 6 lands. For this task, valid HMAC with no matching kind can return 202/204; keep the test focused on 401 vs Bearer.

Also: `Authorization: Bearer runtime-token` is **not** required. A request with only the Slack signature succeeds auth.

- [ ] **Step 2: Implement until PASS** (`bun test runtime/tests/webhooks.test.ts`)
- [ ] **Step 3: Commit**

```bash
git add runtime/src/triggers runtime/src/routes runtime/src/app/deps.ts runtime/package.json runtime/tests/webhooks.test.ts
git commit -m "feat(runtime): accept provider-authenticated webhook POSTs"
```

---

### Task 6: Match, respond, dedup

**Files:**
- Create: `runtime/src/triggers/match.ts`
- Create: `runtime/src/triggers/dedup.ts` (`bun:sqlite` table `webhook_dedup(agent, kind, key, at)` under `$RIG_DATA_DIR/rigdb.sqlite` or a sibling file)
- Create: `runtime/src/triggers/mustache.ts` (wrap `mustache` package; context `{ payload, headers, query, body }`)
- Modify: webhook handler to run kind match / respond / dedup before 202
- Test: `runtime/tests/webhooks.test.ts`

**Interfaces:**
- Consumes: catalog kinds
- Produces: 200 respond, 204 no match or duplicate, else continue

JSON paths: split on `.`, walk objects only. Arrays not indexed in v1.

Header match is case-insensitive on the header name.

- [ ] **Step 1: Tests**

```ts
test("kind match miss is 204", async () => { /* push event vs app_mention only */ });
test("url_verification returns challenge and does not prompt", async () => { /* */ });
test("duplicate dedup key is 204", async () => {
  // two POSTs with same event_id
});
```

- [ ] **Step 2: Implement until PASS**
- [ ] **Step 3: Commit**

```bash
git add runtime/src/triggers runtime/tests/webhooks.test.ts runtime/package.json
git commit -m "feat(runtime): match, respond, and dedup webhook kinds"
```

---

### Task 7: Handler spawn

**Files:**
- Create: `runtime/src/triggers/handler.ts`
- Modify: webhook handler to spawn matching `handler` triggers
- Test: `runtime/tests/webhooks-handler.test.ts`

**Interfaces:**
- Consumes: `triggers.json` `handler` relative path
- Produces: `bun` child, stdin JSON, 10s timeout, secrets in env

- [ ] **Step 1: Failing test** with a fixture `handler.ts` that writes stdin to a temp file and exits 0. POST `app_mention`. Assert file contents include `payload.event.channel`. A failing handler (exit 1) still yields HTTP 202.

- [ ] **Step 2: Implement `Bun.spawn(["bun", join(home, handler)], { stdin: "pipe", env, cwd: home })`, write JSON, wait, kill on timeout**
- [ ] **Step 3: Commit**

```bash
git add runtime/src/triggers/handler.ts runtime/tests/webhooks-handler.test.ts
git commit -m "feat(runtime): run trigger handlers as bun processes"
```

---

### Task 8: Session upsert and prompt delivery

**Files:**
- Create: `runtime/src/triggers/prompt.ts`
- Modify: `runtime/src/sessions.ts` if a public `enqueuePrompt(name, text)` is cleaner than going through `createSession` + ACP
- Test: `runtime/tests/webhooks-prompt.test.ts`

**Interfaces:**
- Consumes: Mustache-rendered prompt string, `SessionStore`
- Produces: existing harness delivery; queue per session id

- [ ] **Step 1: Tests**

```ts
test("missing session is created then prompted", async () => { /* mock backend */ });
test("existing running session is prompted", async () => { /* */ });
test("in-flight prompt queues the webhook prompt", async () => { /* */ });
test("query session and workdirHost are honored on create", async () => { /* */ });
```

Render `hi {{payload.event.text}}` with payload `{ event: { text: "ping" } }` → `hi ping`.

Create uses `store.beginCreate` + `runCreate` like `createSession`. If the session already exists and is `running`, call `runSessionHarness` (or ACP `session/prompt`) with `{ prompt }`. If `suspended`, `resumeSession` then prompt. `stopped`/`failed` → 409.

Queue: a per-session `Promise` chain on the supervisor (in-memory is enough for v1).

- [ ] **Step 2: Implement until PASS**
- [ ] **Step 3: Commit**

```bash
git add runtime/src/triggers/prompt.ts runtime/src/sessions.ts runtime/tests/webhooks-prompt.test.ts
git commit -m "feat(runtime): upsert sessions and deliver trigger prompts"
```

---

### Task 9: Docs in this repo

**Files:**
- Modify: `AGENTS.md` (capabilities list: `triggers`, `triggerProvider`; sessions bullet that webhooks upsert named sessions)
- Modify: `docs/superpowers/roadmap.md` — replace “Webhook ingress packs as installable layers…” with a pointer to this spec (done, not deferred)
- Modify: `docs/superpowers/specs/2026-08-30-agentfile-design.md` capabilities line if it still lists layer fields without triggers

- [ ] **Step 1: Edit the three docs**
- [ ] **Step 2: Commit**

```bash
git add AGENTS.md docs/superpowers/roadmap.md docs/superpowers/specs/2026-08-30-agentfile-design.md
git commit -m "docs: record triggerProvider and webhook ingress"
```

---

### Task 10: Product website

**Files:** (GitLab `slopkit/rig-website`, not this monorepo)

**Interfaces:**
- Consumes: this spec’s Examples + HTTP table
- Produces: a Triggers docs page linked from the existing docs nav, same family header/footer

- [ ] **Step 1: Clone `gitlab.techtailors.net/slopkit/rig-website` and match how other docs pages are registered**
- [ ] **Step 2: Add a page covering provider vs behavior vs `agent.triggers`, Slack Request URL, query params, secretspec keys, GitLab/GitHub same pattern, no vendor switch in the runtime**
- [ ] **Step 3: Open an MR on that project. Do not add `website/` here.**

---

### Spec coverage

| Spec section | Task |
|--------------|------|
| Nix schema / collect / materialize | 1, 2 |
| slack/gitlab/github providers | 3 |
| eyes + support agent | 4 |
| HTTP auth, routes, no Bearer | 5 |
| Match, respond, dedup | 6 |
| Handlers | 7 |
| Session upsert, Mustache, queue | 8 |
| AGENTS/roadmap | 9 |
| Website | 10 |
| Runtime version bump | 5 |
