# Workspace layer composition Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let an empty Rig workspace add published layer flakes with `rig add`, compose them with local agents and layers through `compose`, inspect local and pulled artifacts with one command, and preserve Nix as the composition engine.

**Architecture:** The image registry publishes two related payloads: the existing card and binary cache for runtime use, plus a self-contained layer flake referenced by the card for composition. `rig.lib.workspace` is the only workspace composition entry point. It supplies a named `layers` catalog to local authoring files and converts each agent or layer's `compose` module list into the engine's explicit module inputs.

**Tech Stack:** Nix flakes and modules, Bun/TypeScript CLI, SQLite pulled-image index, Bun tests, Nix flake checks.

**Spec:** `docs/superpowers/specs/2026-09-15-workspace-layer-compose-design.md`

## Global Constraints

- Nix remains the only merge/materialize engine. TypeScript must not merge modules or copy store trees into `.agent`.
- No compatibility shims for old `kit*`, `stack`, or `enable` authoring contracts.
- A dest-store NAR/session root is never imported as a Nix module.
- A published layer flake must be self-contained and export `layer`.
- `rig add` does not edit agent files and does not recursively add composed dependencies.
- One workspace may contain many layers and agents; build and push still target one named artifact.
- Do not modify the website repository in this slice.

---

### Task 1: Add the new engine contract and workspace helper

**Files:**
- Modify: `modules/agent/options.nix`
- Modify: `modules/agent/lib.nix`
- Modify: `modules/agent/default.nix`
- Modify: `modules/agent/materialize.nix`
- Modify: `modules/agent/flake.nix`
- Modify: root `flake.nix`
- Create: `modules/agent/workspace.nix`
- Test: `modules/agent/flake.nix` checks and a new Nix fixture under `modules/agent/tests/`

**Interfaces:**
- Consumes: named layer module attrsets from local workspace files and flake inputs.
- Produces: `rig.lib.workspace`, `rig.lib.eval`, `rig.layers`, and agent results with `composeDeclared` / resolved composition metadata.

- [ ] **Step 1: Write failing Nix checks** for an empty workspace, a local layer and agent, a remote-style input exposing `layer`, nested `compose`, missing modules, cycles, and duplicate names.
- [ ] **Step 2: Run `bun run test:nix`** and confirm the new checks fail because the workspace helper and `compose` contract do not exist.
- [ ] **Step 3: Replace the public engine names**: expose `lib.eval`, `lib.materializeAgent`, and `layers`; remove `kitLayers`, `kitCatalog`, and `evalKit` from the supported contract. Update root callers and in-tree checks consistently.
- [ ] **Step 4: Change the module schema** from `agent.stack` plus per-layer `enable` selection to a module-valued `compose` list. Keep implicit `base` insertion and preserve ordered merge semantics.
- [ ] **Step 5: Implement `workspace.nix`** with a typed interface that:
  - accepts the flake `self`, `rig`, `nixpkgs`, and extra inputs;
  - converts local `layers/<name>/default.nix` modules into a named catalog;
  - converts local `agents/<name>/default.nix` modules into agent outputs;
  - maps an input's `layer` output to `layers.<inputName>`;
  - rejects duplicate names, missing `layer` outputs, and invalid module values with readable messages;
  - emits `rig.catalog` and per-agent materialize/root packages.
- [ ] **Step 6: Update engine evaluation** so each module's `compose` list is expanded before validation, while retaining names for cycle, missing-layer, file-conflict, and materialize diagnostics.
- [ ] **Step 7: Run the focused Nix checks** and confirm the empty workspace, local composition, nested composition, cycle, duplicate, and invalid-input cases pass.

### Task 2: Convert bundled flakes and agent definitions

**Files:**
- Modify: root `flake.nix`
- Modify: `layers/*/flake.nix`
- Modify: `layers/*/default.nix` where the module imports outside its own tree
- Modify: `agents/*/flake.nix`
- Modify: `agents/*/default.nix`
- Test: existing `modules/agent/flake.nix` checks and root `nix flake check`

**Interfaces:**
- Consumes: the Task 1 `rig` output contract.
- Produces: bundled layers and agents that build under the new contract and do not rely on `kit` or `stack`.

- [ ] **Step 1: Add failing conversion coverage** for one representative bundled layer, one nested composition, and one agent using `compose`.
- [ ] **Step 2: Convert each layer flake** to export its module as `layer`; keep any umbrella-only convenience attrset under the new `rig.layers` name.
- [ ] **Step 3: Convert layer dependencies** from string `depends` declarations to explicit `compose = [ layers.<name> ]` modules.
- [ ] **Step 4: Convert agent definitions** to `{ layers, ... }: { name = ...; compose = [ layers.<name> ... ]; }` and remove `stack` / `enable` selection.
- [ ] **Step 5: Make bundled layer flakes self-contained**, starting with `layers/opencode/default.nix`; move or duplicate the small helper it needs into the layer tree instead of importing `../../modules`.
- [ ] **Step 6: Run `nix flake check`** and the focused composition tests; fix all remaining old public names rather than adding aliases.

### Task 3: Implement empty workspace scaffolding

**Files:**
- Modify: `rig/src/index.ts`
- Modify: `rig/src/lib/help.ts`
- Modify: `rig/src/lib/workspace.ts`
- Modify: `rig/src/lib/root.ts`
- Create: `rig/src/lib/new.ts`
- Test: `rig/tests/cli/workspace.test.ts`
- Test: new `rig/tests/cli/new.test.ts`

**Interfaces:**
- Consumes: `rig.lib.workspace` and the existing workspace detection utilities.
- Produces: `rig new workspace [dir]`, `rig new layer <name>`, and `rig new agent <name>`.

- [ ] **Step 1: Write failing CLI tests** for an empty workspace, new layer, new agent, automatic initialization outside a workspace, refusal of an existing artifact, and refusal of a non-empty destination.
- [ ] **Step 2: Run the focused Bun tests** and confirm the commands are unknown or produce the old workspace behavior.
- [ ] **Step 3: Change the workspace template** to only contain the `rig` and `nixpkgs` inputs and `outputs = args: args.rig.lib.workspace args;`; do not create a sample layer or agent.
- [ ] **Step 4: Implement safe name and path validation** for `new`, including preventing `-`, path traversal, duplicate layer/agent names, and writing outside the requested workspace.
- [ ] **Step 5: Implement automatic initialization** when `rig new layer|agent` runs outside a workspace, then write the requested module under `layers/<name>/default.nix` or `agents/<name>/default.nix`.
- [ ] **Step 6: Update help and workspace detection** so an empty workspace is recognized by its flake contract, not by requiring both `agents/` and `layers/` directories.
- [ ] **Step 7: Run the focused CLI tests** and verify generated files use `compose` and explicit `layers.<name>` references.

### Task 4: Publish and pull the composition flake

**Files:**
- Modify: `rig/src/lib/card.ts`
- Modify: `rig/src/lib/publish.ts`
- Modify: `rig/src/lib/pull-image.ts`
- Modify: `rig/src/lib/registry.ts`
- Modify: `rig/src/index.ts`
- Test: `rig/tests/repo/publish-all.test.ts`
- Test: `rig/tests/repo/pull-dedup.test.ts`
- Test: `rig/tests/registry/registry.test.ts`
- Test: `rig/tests/registry/push.test.ts`

**Interfaces:**
- Consumes: a layer flake with `layer` output and the existing card/cache publisher.
- Produces: `ArtifactCard.flake`, pull-time archive prefetch, and `rig add` input installation.

- [ ] **Step 1: Extend card fixtures** with a `flake` object containing the archive URL and lock hash; add failing tests for publish, pull, and cards without a flake.
- [ ] **Step 2: Implement archive publication** alongside the layer card and binary cache. Store a self-contained flake archive and write its URL plus content lock into the card.
- [ ] **Step 3: Validate the published flake** before upload: require `flake.nix`, require `layer`, reject paths outside the source tree, and report the layer name in errors.
- [ ] **Step 4: Extend image pull** to fetch and prefetch the archive while preserving existing NAR deduplication and SQLite recording.
- [ ] **Step 5: Add `rig add`** for published layer refs. Resolve the same card as `rig pull`, reject cards without `flake`, add the named input to the workspace flake, lock it, and do not edit agent files or recursively add dependencies.
- [ ] **Step 6: Run registry and pull tests** with a fake filesystem/HTTP registry and verify the existing run-only pull path still works for cards without `flake`.

### Task 5: Remove `rig stack` and unify `rig inspect`

**Files:**
- Modify: `rig/src/index.ts`
- Modify: `rig/src/lib/help.ts`
- Modify: `rig/src/lib/inspect.ts`
- Modify: `rig/src/lib/nix-eval.ts`
- Modify: `rig/src/lib/root.ts`
- Modify: `rig/src/lib/local-images.ts`
- Test: existing inspect tests or `rig/tests/cli/inspect.test.ts`

**Interfaces:**
- Consumes: local `rig.catalog`, pulled SQLite card rows, and filesystem paths.
- Produces: `rig inspect <name|path>` for local and pulled layers/agents; no `rig stack` command.

- [ ] **Step 1: Write failing tests** for local names, pulled names, `name@tag`, image URLs, no-workspace pulled inspection, `./layers/lol`, `./lol`, absolute paths, and missing paths.
- [ ] **Step 2: Run the focused tests** and confirm `rig stack` still exists and inspect requires a workspace.
- [ ] **Step 3: Remove the `stack` command**, its import, help entry, tests, and exported `stackOf` helper.
- [ ] **Step 4: Add lookup precedence**: explicit paths first, local catalog names next, then pulled image references. Treat `name@tag` and URLs as pulled references, not filesystem paths.
- [ ] **Step 5: Format pulled cards with the same inspect headings** as local metadata, including image, store path, compose/stack metadata, skills, MCP, secrets, and sandbox information.
- [ ] **Step 6: Run inspect tests** with and without a workspace and verify `rig build` remains workspace-only.

### Task 6: Add readable error translation and finish public cleanup

**Files:**
- Create: `rig/src/lib/errors.ts`
- Modify: `rig/src/index.ts`
- Modify: `rig/src/lib/nix-eval.ts`
- Modify: `rig/src/lib/workspace.ts`
- Modify: `rig/src/lib/help.ts`
- Modify: `README.md`
- Modify: `AGENTS.md` only if accepted architecture wording is stale
- Test: `rig/tests/cli/errors.test.ts`
- Test: `rig/tests/cli/help.test.ts`

**Interfaces:**
- Consumes: Nix stderr and registry/CLI errors from Tasks 1–5.
- Produces: consistent actionable messages for missing layers, cycles, duplicate names, invalid flakes, lock mismatches, missing workspaces, 404/network failures, unfree packages, and unsupported systems.

- [ ] **Step 1: Write failing message tests** for each known Nix/CLI failure class in the spec, including available layer names and the relevant `rig add` / `rig new` remedy.
- [ ] **Step 2: Implement structured engine errors** for errors owned by Rig; preserve original Nix logs for compiler/linker failures and unknown errors.
- [ ] **Step 3: Implement narrow Nix stderr mapping** only for known `undefined variable`, missing attribute, missing input, lock mismatch, and missing flake patterns; prefix unknown errors with command and target.
- [ ] **Step 4: Update all user-facing help and README references** from `kit`, `stack`, and old commands to `rig`, `compose`, `rig new`, `rig add`, and `rig inspect`.
- [ ] **Step 5: Run all CLI tests and `bun run test:rig`**; confirm no stale `rig stack` command or supported `kit*` public name remains.

### Task 7: Full verification

**Files:**
- No new source files.
- Review: all files changed by Tasks 1–6.

- [ ] **Step 1: Run `bun run test:rig`** and record the full result.
- [ ] **Step 2: Run `bun run test:nix`** and record the full result.
- [ ] **Step 3: Run `bun test`** for the repository-wide regression suite.
- [ ] **Step 4: Run `ReadLints`** on every edited TypeScript file and resolve introduced diagnostics.
- [ ] **Step 5: Verify the requirements checklist** against the spec: empty workspace, `rig new`, one workspace/many artifacts, `rig add`, dual payload, explicit `compose`, local/pulled/path inspect, removed stack, friendly failures, and no website changes.
