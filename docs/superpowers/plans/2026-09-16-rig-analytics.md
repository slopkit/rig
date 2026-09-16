# Rig analytics implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add transparent, anonymous rig telemetry with a bundled one-shot
collector, a local `analytics.duckdb` record, remote delivery to
`analytics.slopkit.dev`, and a separate SlopKit analytics panel repository.

**Architecture:** A global rig lifecycle wrapper creates sanitized completion
events and launches `rig-analytics-collector` as a separate process over
stdin. The collector owns a local DuckDB queue, writes before attempting a
bounded remote relay, and exits from its `--once` mode. The product-analytics
repository builds and publishes the portable collector artifact; its normal
entrypoint remains the long-running collector and generic ingest API. Rig
release CI downloads the matching collector artifact and bundles it beside
each rig binary. A new
`rig-analytics` panel repository defines the versioned SlopKit catalog and MDX
dashboard pages.

**Tech Stack:** Bun, TypeScript, DuckDB, `@duckdb/node-api`, JSON Lines/stdin
process IPC, product-analytics collector ingest API, Vite, MDX, React, ECharts,
and Nix/deploy.nix for the hosted panel.

**Spec:** `docs/superpowers/specs/2026-09-16-rig-analytics-design.md`

## Global constraints

- `rigdb.sqlite` remains the inventory/state database; analytics uses its own `$XDG_DATA_HOME/rig/analytics.duckdb`.
- The collector is a separate process launched once per event; it must not become a background daemon.
- The rig distribution bundles `rig-analytics-collector` but does not bundle the panel.
- Telemetry is enabled by default and is controlled by `rig config analytics on|off`.
- The collector writes locally before remote dispatch and leaves failed events queued.
- Collector failures never change the wrapped rig command's result.
- Do not collect prompt or response content, source, paths, arguments,
  environment variables, tokens, secrets, session names, or user identity.
- The anonymous installation UUID is sent as `anonymousId`.
- Do not add `rig analytics export`; DuckDB is the transparent local export surface.
- Do not change the runtime HTTP/API contract unless implementation proves it is required.
- Preserve portable glibc Linux and macOS rig targets and the existing FHS interpreter checks. Do not remove `rewriteLinuxInterpreterToFhs` in this plan. A later roadmap item compiles those artifacts on Ubuntu with official Bun.

---

## File map

### Rig repository

- Create `rig/src/lib/analytics-types.ts`: versioned event and property types.
- Create `rig/src/lib/analytics-config.ts`: config read/write and `rig config analytics`.
- Create `rig/src/lib/analytics-sanitize.ts`: command, agent, runtime, error,
  and property sanitizers.
- Create `rig/src/lib/analytics-client.ts`: bundled collector lookup, stdin
  invocation, timeout, and best-effort result handling.
- Create `rig/src/lib/analytics-lifecycle.ts`: global completion timing and
  event assembly.
- Modify `rig/src/index.ts`: route `config` and wrap the existing dispatcher.
- Modify `rig/src/lib/registry.ts`: preserve analytics config while parsing
  the existing user config.
- Create `rig/tests/analytics-config.test.ts`.
- Create `rig/tests/analytics-sanitize.test.ts`.
- Create `rig/tests/analytics-client.test.ts`.
- Create `rig/tests/analytics-lifecycle.test.ts`.
- Modify `rig/src/lib/compile-rig.ts`: preserve the rig target matrix and add
  collector artifact naming/validation helpers.
- Modify `scripts/compile-rig.ts`: acquire the matching collector artifact
  alongside the compiled rig output.
- Modify compile/release tests: assert all supported host targets resolve the
  matching collector artifact and that its Linux ELF uses no Nix interpreter.
- Modify `install.sh`: download and install the matching collector artifact
  beside `rig`.
- Modify `.gitlab-ci.yml`: upload collector artifacts for every supported host
  target and release tag.

### Product analytics repository

- Create `collector/src/one-shot.ts`: `--once` stdin event protocol, local
  DuckDB persistence, bounded retry, and remote relay.
- Create `collector/src/analytics-db.ts`: analytics DuckDB schema and queries.
- Create `collector/src/analytics-schema.ts`: schema version and migrations.
- Create `collector/src/analytics-validate.ts`: generic event-envelope and
  payload-limit validation. It must not contain SlopKit event names or field
  allowlists.
- Modify `collector/src/main.ts`: branch to `--once` before starting HTTP,
  Quack, or background relay services.
- Modify `collector/package.json`: expose the collector executable used in
  both normal and `--once` modes.
- Modify product-analytics release packaging: compile and publish portable
  `rig-analytics-collector-{linux-x64,linux-arm64,darwin-arm64,darwin-x64}`
  artifacts.
- Create collector tests for persistence, relay, retries, validation, and
  portable artifact naming.

### New `rig-analytics` panel repository

- Create a new repository based on the existing product-analytics panel
  template, with its own `pages/`, `catalog/`, and deploy configuration.
- Create `catalog/events/cli.command.completed.struct`.
- Create `catalog/events/agent.pull.completed.struct`.
- Create `catalog/events/session.created.struct`.
- Create `catalog/events/session.started.struct`.
- Create `catalog/events/session.completed.struct`.
- Create `catalog/events/runtime.connected.struct`.
- Create metric catalog files for command, pull, session, prompt, response,
  idle, count, and failure `rig.*` metric names.
- Create `pages/index.mdx`, `pages/agents.mdx`, `pages/pulls.mdx`,
  `pages/sessions.mdx`, `pages/runtime.mdx`, `pages/operating-systems.mdx`,
  and `pages/telemetry.mdx`.
- Create panel query helpers or named cache definitions for agent usage,
  OS/architecture breakdowns, runtime versions, and duration quantiles.
- Add deployment config for the SlopKit panel instance at
  `analytics.slopkit.dev` or its configured product-analytics panel route.

---

### Task 1: Define the rig event contract

**Files:**
- Create: `rig/src/lib/analytics-types.ts`
- Test: `rig/tests/analytics-sanitize.test.ts`

**Interfaces:**

- Produce `ANALYTICS_CATALOG_VERSION: string`.
- Produce `AnalyticsEvent` with `eventId`, `anonymousId`, `name`,
  `catalogVersion`, `timestamp`, and scalar/object `properties`.
- Produce `AnalyticsCommandResult` with `command`, `exitCode`, `durationMs`,
  `cliVersion`, `os`, and `arch`.
- Produce event builders for `cli.command.completed`,
  `agent.pull.completed`, `session.created`, `session.started`,
  `session.completed`, and `runtime.connected`. The session completion builder
  accepts prompt count, response count, prompt-to-first-response duration,
  response duration, idle duration, and local/remote runtime classification.

- [ ] **Step 1: Write failing type and serialization tests**

Assert that a command event contains only the documented fields, has a
catalog version, has a UUID event id, and serializes to one JSON object.

- [ ] **Step 2: Run the focused test**

Run: `bun test rig/tests/analytics-sanitize.test.ts`

Expected: FAIL because the event types and builders do not exist.

- [ ] **Step 3: Implement the minimal contract**

Use `crypto.randomUUID()`, ISO timestamps, integer millisecond durations, and
stable event names. Keep event properties scalar or JSON objects accepted by
the product-analytics event API.

- [ ] **Step 4: Run the focused test**

Run: `bun test rig/tests/analytics-sanitize.test.ts`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rig/src/lib/analytics-types.ts rig/tests/analytics-sanitize.test.ts
git commit -m "feat: define rig analytics event contract"
```

### Task 2: Add analytics configuration

**Files:**
- Create: `rig/src/lib/analytics-config.ts`
- Modify: `rig/src/lib/registry.ts`
- Modify: `rig/src/index.ts`
- Create: `rig/tests/analytics-config.test.ts`

**Interfaces:**

- `loadAnalyticsConfig(path?: string): AnalyticsConfig`
- `setAnalyticsEnabled(path: string, enabled: boolean): void`
- `analyticsConfigPath(): string`
- `parseAnalyticsConfig(text: string): AnalyticsConfig`
- `runConfigCommand(args: string[]): Promise<void>`

- [ ] **Step 1: Write failing config tests**

Test missing config defaults to `{ enabled: true }`, `analytics on|off`
round-trips in the existing TOML file, `rig config analytics` prints the
current state, and an unknown key or value exits with a usage error.

- [ ] **Step 2: Run the focused test**

Run: `bun test rig/tests/analytics-config.test.ts`

Expected: FAIL because config support is absent.

- [ ] **Step 3: Implement config parsing and writing**

Preserve existing repository and registry fields when writing TOML. Store:

```toml
[analytics]
enabled = true
collector_command = "rig-analytics-collector"
```

Use the existing user-config override rules and avoid creating a project-local
analytics setting.

- [ ] **Step 4: Add CLI routing**

Recognize `rig config analytics`, `rig config analytics on`, and
`rig config analytics off` before normal command dispatch. Keep the command
path available to the lifecycle wrapper.

- [ ] **Step 5: Run the focused test**

Run: `bun test rig/tests/analytics-config.test.ts`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add rig/src/lib/analytics-config.ts rig/src/lib/registry.ts rig/src/index.ts rig/tests/analytics-config.test.ts
git commit -m "feat: add analytics config command"
```

### Task 3: Implement sanitization and lifecycle-specific builders

**Files:**
- Create: `rig/src/lib/analytics-sanitize.ts`
- Modify: `rig/src/lib/analytics-types.ts`
- Create: `rig/tests/analytics-sanitize.test.ts`

**Interfaces:**

- `sanitizeCommand(args: string[]): string`
- `sanitizeAgentRef(ref: string): { name: string; tag: string } | null`
- `sanitizeRuntimeUrl(url: string | undefined): string | null`
- `errorCategory(error: unknown): AnalyticsErrorCategory`
- `buildCommandCompleted(input: CommandLifecycleInput): AnalyticsEvent`

- [ ] **Step 1: Add redaction tests**

Test that prompt content, response content, `--runtime` URLs, clone URLs, workdir paths, session names,
tokens, arbitrary error messages, and unknown flags do not appear in output.
Test fixed error categories only.

- [ ] **Step 2: Run the focused test**

Run: `bun test rig/tests/analytics-sanitize.test.ts`

Expected: FAIL for each missing sanitizer.

- [ ] **Step 3: Implement allowlist-based sanitization**

Use command-path allowlists and parsed image refs. Never redact by replacing
known substrings in raw argv. Unknown command arguments must be discarded.

- [ ] **Step 4: Add operation event builders**

Build pull, session, and runtime events from already-available typed results.
Do not add a second parser for Nix or image metadata.

- [ ] **Step 5: Run the focused test**

Run: `bun test rig/tests/analytics-sanitize.test.ts`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add rig/src/lib/analytics-types.ts rig/src/lib/analytics-sanitize.ts rig/tests/analytics-sanitize.test.ts
git commit -m "feat: sanitize rig analytics events"
```

### Task 4: Add the one-shot collector protocol in product-analytics

**Files:**
- Create: `/home/wito/Projects/product-analytics/collector/src/analytics-schema.ts`
- Create: `/home/wito/Projects/product-analytics/collector/src/analytics-db.ts`
- Create: `/home/wito/Projects/product-analytics/collector/src/analytics-validate.ts`
- Create: `/home/wito/Projects/product-analytics/collector/src/one-shot.ts`
- Modify: `/home/wito/Projects/product-analytics/collector/src/main.ts`
- Modify: `/home/wito/Projects/product-analytics/collector/package.json`
- Create: `/home/wito/Projects/product-analytics/collector/tests/one-shot.test.ts`

**Interfaces:**

- `openAnalyticsDb(path: string): Promise<AnalyticsDb>`
- `ensureAnalyticsSchema(db: AnalyticsDb): Promise<void>`
- `validateAnalyticsEvent(value: unknown): AnalyticsEvent`
- `recordAnalyticsEvent(db: AnalyticsDb, event: AnalyticsEvent): Promise<void>`
- `relayPendingAnalytics(db: AnalyticsDb, opts: RelayOptions): Promise<RelayResult>`
- `runOneShot(input: ReadableStream, opts: OneShotOptions): Promise<OneShotResult>`

- [ ] **Step 1: Write persistence tests**

Feed one JSON event over stdin and assert that the collector creates
`analytics.duckdb`, writes the installation and event rows before networking,
and exits with a success result.

- [ ] **Step 2: Run the focused test**

Run from `/home/wito/Projects/product-analytics`:

```bash
bun test collector/tests/one-shot.test.ts
```

Expected: FAIL because one-shot mode and the analytics schema do not exist.

- [ ] **Step 3: Implement the DuckDB schema**

Create installation, event, and delivery-state tables with an explicit schema
version. Use a transaction for local insertion and delivery-state updates.
Keep this database separate from the deployed collector DuckDB path.

- [ ] **Step 4: Implement validation**

Require the generic event id, anonymous id, catalog version, event name,
timestamp, and scalar-safe properties. Enforce generic payload limits only.
Do not reject field names because they mention prompts, responses, agents, or
runtime details. The collector must not know SlopKit event names or privacy
allowlists.

- [ ] **Step 5: Implement stdin one-shot mode**

Read exactly one JSON object from stdin, persist it, attempt a bounded batch of
pending events, update sent/failed state, print diagnostics to stderr only,
and exit. Never start HTTP or Quack listeners in this mode.

- [ ] **Step 6: Add the executable script**

Add `--once` handling to the existing collector executable. It accepts the
local database path, remote ingest URL, and write key through the existing
environment configuration, reads one event from stdin, performs bounded work,
and exits. Without `--once`, the existing HTTP/Quack collector behavior is
unchanged.

- [ ] **Step 7: Run the focused test**

Run:

```bash
bun test collector/tests/one-shot.test.ts
```

Expected: PASS.

- [ ] **Step 8: Build and publish collector artifacts**

Add the product-analytics release job that compiles the one-shot entrypoint
for the four supported host targets and publishes the four exact artifact
names consumed by rig release CI. The job must publish the collector without
the panel and must apply the same portable loader checks required for rig.

- [ ] **Step 9: Commit in the product-analytics repository**

```bash
git add collector/src collector/tests/one-shot.test.ts collector/package.json .gitlab-ci.yml
git commit -m "feat: add one-shot analytics collector"
```

### Task 5: Test remote relay and bounded retries

**Files:**
- Modify: `/home/wito/Projects/product-analytics/collector/src/one-shot.ts`
- Create: `/home/wito/Projects/product-analytics/collector/tests/one-shot-relay.test.ts`

- [ ] **Step 1: Write relay tests**

Test successful POST marks an event sent, HTTP failure keeps it pending,
retrying a later invocation sends pending rows, duplicate event ids are
idempotent, and the event-count/time budgets stop the drain.

- [ ] **Step 2: Run the focused test**

Run:

```bash
bun test collector/tests/one-shot-relay.test.ts
```

Expected: FAIL until delivery state and retry limits are implemented.

- [ ] **Step 3: Implement relay**

Use the product-analytics `/v1/batch` event shape, `anonymousId`, a configured
write key, and a short abortable timeout. Do not include the local database
path or internal delivery fields in the remote payload.

- [ ] **Step 4: Run the focused test**

Run:

```bash
bun test collector/tests/one-shot-relay.test.ts
```

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add collector/src/one-shot.ts collector/tests/one-shot-relay.test.ts
git commit -m "feat: retry analytics delivery"
```

### Task 6: Launch the collector from rig

**Files:**
- Create: `rig/src/lib/analytics-client.ts`
- Create: `rig/tests/analytics-client.test.ts`

**Interfaces:**

- `collectorPath(argv0?: string, configured?: string): string`
- `recordAndDispatch(event: AnalyticsEvent, opts: AnalyticsClientOptions): Promise<void>`

- [ ] **Step 1: Write process tests**

Use a temporary fake collector to assert JSON is written to stdin, the
collector receives the expected environment, timeout is enforced, missing
collector is tolerated, and collector failure does not throw.

- [ ] **Step 2: Run the focused test**

Run: `bun test rig/tests/analytics-client.test.ts`

Expected: FAIL because the launcher does not exist.

- [ ] **Step 3: Implement bundled lookup**

Resolve the collector beside the running rig executable, with
`analytics.collector_command` as a development override. Keep the child
process detached from the command’s stdin/stdout and route diagnostics to a
debug-only sink.

- [ ] **Step 4: Implement bounded invocation**

Spawn the collector, send one JSON object plus newline, enforce the timeout,
close stdin, and await exit. Return a best-effort result without throwing into
the command path.

- [ ] **Step 5: Run the focused test**

Run: `bun test rig/tests/analytics-client.test.ts`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add rig/src/lib/analytics-client.ts rig/tests/analytics-client.test.ts
git commit -m "feat: launch bundled analytics collector"
```

### Task 7: Add the global CLI lifecycle handler

**Files:**
- Create: `rig/src/lib/analytics-lifecycle.ts`
- Modify: `rig/src/index.ts`
- Create: `rig/tests/analytics-lifecycle.test.ts`

**Interfaces:**

- `withAnalyticsLifecycle<T>(ctx: AnalyticsLifecycleContext, run: () => Promise<T>): Promise<T>`
- `recordOperationEvent(event: AnalyticsEvent): Promise<void>`

- [ ] **Step 1: Write lifecycle tests**

Test successful and throwing commands both produce one completion event, the
duration is positive, the original value or error is preserved, config opt-out
prevents collector launch, and `rig config analytics off` applies after its
own final enabled-state event.

- [ ] **Step 2: Run the focused test**

Run: `bun test rig/tests/analytics-lifecycle.test.ts`

Expected: FAIL because the global wrapper is absent.

- [ ] **Step 3: Wrap dispatch in `index.ts`**

Move the existing command dispatch into a callable function. Place the
analytics wrapper around it at the process boundary, including help/version
and failures. Preserve `process.exitCode`, thrown errors, and current output.

- [ ] **Step 4: Add lifecycle-specific hooks**

Instrument pull, runtime request, and session create/run boundaries using
existing result types and timestamps. Do not add raw request payloads to event
properties.

- [ ] **Step 5: Run focused and package tests**

Run:

```bash
bun test rig/tests/analytics-lifecycle.test.ts rig/tests/analytics-client.test.ts rig/tests/analytics-config.test.ts
bun test rig/tests
```

Expected: focused tests pass. Existing unrelated baseline failures remain
unchanged and are recorded separately.

- [ ] **Step 6: Commit**

```bash
git add rig/src/index.ts rig/src/lib/analytics-lifecycle.ts rig/tests/analytics-lifecycle.test.ts
git commit -m "feat: record rig command telemetry"
```

### Task 8: Bundle the collector with portable rig binaries

**Files:**
- Modify: `rig/src/lib/compile-rig.ts`
- Modify: `scripts/compile-rig.ts`
- Modify: `rig/tests/cli/compile-portable.test.ts`
- Modify: `install.sh`
- Modify: `.gitlab-ci.yml`

- [ ] **Step 1: Add compile tests**

Assert that each supported target produces `rig-<target>` and resolves
`rig-analytics-collector-<target>`, with the expected Bun target for rig and
no `/nix/store` interpreter in either Linux ELF artifact.

- [ ] **Step 2: Run the focused test**

Run:

```bash
bun test rig/tests/cli/compile-portable.test.ts
```

Expected: FAIL because only rig is compiled.

- [ ] **Step 3: Add collector artifact acquisition**

Add a release helper that downloads the matching
`rig-analytics-collector-<target>` artifact published by product-analytics.
Validate its executable magic and Linux FHS interpreter before packaging it.
Do not import product-analytics source or compile the collector in the rig
checkout.

- [ ] **Step 4: Package both binaries**

Update `install.sh` to select and download both host artifacts into the same
binary directory. Update the `publish-cli` job in `.gitlab-ci.yml` to fetch
the four product-analytics collector artifacts, then upload them as
`rig-analytics-collector-linux-x64`, `rig-analytics-collector-linux-arm64`,
`rig-analytics-collector-darwin-arm64`, and
`rig-analytics-collector-darwin-x64` for every rig release tag. Do not include
panel files or product-analytics source in the rig distribution.

- [ ] **Step 5: Run compile and artifact tests**

Run:

```bash
bun test rig/tests/cli/compile-portable.test.ts
```

Expected: PASS with fixture collector artifacts.

- [ ] **Step 6: Commit**

```bash
git add rig/src/lib/compile-rig.ts scripts/compile-rig.ts install.sh .gitlab-ci.yml rig/tests/cli/compile-portable.test.ts
git commit -m "build: bundle analytics collector"
```

### Task 9: Create the SlopKit analytics panel repository

**Files:**
- Create repository: `/home/wito/Projects/rig-analytics`
- Base from: `/home/wito/Projects/product-analytics/template`
- Create: `catalog/events/*.struct`
- Create: `catalog/metrics/*.struct`
- Create: `pages/index.mdx`
- Create: `pages/agents.mdx`
- Create: `pages/pulls.mdx`
- Create: `pages/sessions.mdx`
- Create: `pages/runtime.mdx`
- Create: `pages/operating-systems.mdx`
- Create: `pages/telemetry.mdx`
- Create: deployment config and panel tests

- [ ] **Step 1: Scaffold the panel repository**

Copy the panel template into its own git repository without copying runtime
data, generated cache files, or collector secrets. Set the panel instance to
the SlopKit instance name and configure the remote collector Quack token
through deployment secrets.

- [ ] **Step 2: Add versioned catalogs**

Define the six event structs and the complete metric catalog using the
product-analytics catalog format. Include fields for agent and layer pull
counts, session counts, command counts, failure counts, prompt and response
counts, local/remote runtime classification, runtime versions, OS and
architecture, and all documented duration metrics. Keep field names aligned
with the rig event contract and include catalog version fields.

- [ ] **Step 3: Add queries and pages**

Build pages for unique anonymous installations, agent and layer usage, pull
volume and duration, command volume, session volume and status, launch/run
duration, prompt/response counts and timing, idle time, local versus remote
runtime use, runtime versions, OS/architecture, failure rates, and telemetry
transparency. Use generic panel components and safe query outputs.

- [ ] **Step 4: Add empty/error state tests**

Test page routes, empty collector data, missing metric fields, and quantile
queries against seeded DuckDB rows. Ensure row values cannot inject HTML or
script into MDX-rendered output.

- [ ] **Step 5: Add deployment**

Configure the panel as its own product-analytics instance without creating a
second collector. Use the existing shared collector, a dedicated instance
write/read configuration, and the hosted `analytics.slopkit.dev` routing
convention.

- [ ] **Step 6: Run panel tests**

Run from `/home/wito/Projects/rig-analytics`:

```bash
bun test
```

Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add .
git commit -m "feat: add SlopKit analytics panel"
```

### Task 10: Verify the integrated flow

**Files:**
- Modify: `docs/rig.config.toml.example`
- Modify: `rig/src/index.ts` help text
- Create: `rig/tests/analytics/integration.test.ts`

- [ ] **Step 1: Document telemetry**

Document the fields collected, fields excluded, default enabled state,
`rig config analytics on|off`, the local DuckDB path, direct DuckDB inspection,
and the remote panel URL. Do not document an export command.

- [ ] **Step 2: Run rig tests**

Run:

```bash
bun test rig/tests
```

Expected: all analytics tests pass. Compare any remaining failures with the
known baseline before this feature.

- [ ] **Step 3: Run product-analytics tests**

Run:

```bash
cd /home/wito/Projects/product-analytics
bun test
```

Expected: existing collector/panel tests and one-shot collector tests pass.

- [ ] **Step 4: Run the one-shot smoke test**

Start a temporary fake remote collector, invoke the bundled collector with a
fixture event, inspect `analytics.duckdb` with DuckDB, and verify the remote
collector receives the same sanitized event.

- [ ] **Step 5: Test the complete CLI path**

Run `rig pull` and a failing `rig session create` in a temporary XDG data and
config directory. Assert that the command result is unchanged, one local
DuckDB event exists for each invocation, and the fake remote collector
receives no forbidden fields.

- [ ] **Step 6: Run lints**

Run IDE diagnostics on every changed rig file and every changed
product-analytics collector/panel file. Fix introduced diagnostics.

- [ ] **Step 7: Commit documentation and integration tests**

```bash
git add docs/rig.config.toml.example rig/src/index.ts rig/tests/analytics
git commit -m "docs: document rig analytics"
```

