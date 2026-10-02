# Rust rig CLI — Phase 5 (Remaining Commands + Analytics) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** Land `rig workspace|layer|agent new`, `rig secrets check`, `rig config analytics on|off`, `rig nuke`, `rig update`, and the plain-HTTP analytics pipeline (install id, config, sanitize, `/v1/batch` + `/v1/metrics`), wired into the lifecycle and the existing pull/build/publish/session commands.

**Architecture:** New `analytics/` module (install id, config, sanitize, event builders, HTTP). New `cli/commands/{workspace,secrets,config,nuke,update}.rs`. `core/config.rs` reads/writes the `[analytics]` TOML section. `session/secrets.rs` is upgraded to use `nix::eval` + the `secretspec` crate.

**Tech Stack:** reuses `reqwest` (rustls), `serde`, `toml`, `nix::eval`, the `secretspec` crate.

**Spec:** `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md` (§4, §9, §10 phase 5). Phase 4 complete at `3b30e5c`.

## Global Constraints

- **One crate** `rig-cli/`; Rust stable (MSRV 1.85), edition 2021; `main` synchronous (`block_on` only); no OpenSSL; never modify `rig/`/`runtime/`.
- **Nix module data only via `nix eval`; Nix source text only via `nix::source` (rnix).** `rig new` writes templates (no parsing); workspace discovery uses the existing rnix `core::root::is_workspace_root`.
- **Analytics is plain HTTP**: `POST /v1/batch` and `POST /v1/metrics` with `Authorization: Basic base64("<writeKey>:")`; no `@slopkit/analytics` dependency, no collector binary. Anonymous install id at `$XDG_DATA_HOME/rig/analytics-install-id` (UUID, mode 0600). Only aggregate/categorical properties — never paths, argv, tokens, payloads, or session names. Honor `rig config analytics off` (unreadable config ⇒ enabled).
- **CLI emits only**: `cli.command.completed`, `agent.pull.completed`, `agent.build.completed`, `agent.publish.completed`, `runtime.connected`. Do not emit session/turn/trigger events (runtime owns them).
- **`secrets check`** uses the `secretspec` crate (already a dependency) and `nix::eval` to enumerate the agent's composed layer secrets.
- `#![allow(dead_code)]` stays.

---

### Task 1: `rig workspace new` / `layer new` / `agent new`

**Files:** Create `rig-cli/src/cli/commands/new.rs`; Modify `commands/mod.rs`, `cli/dispatch.rs`; Test `tests/cli_new.rs`.

**Interfaces:** `new::{write_workspace(dir), create_artifact(cwd, kind, name) -> ArtifactResult}`.

- [ ] **Step 1: Failing tests** — `rig workspace new <dir>` writes the exact `flake.nix`; `rig layer new x` in an empty dir initializes a workspace then writes `layers/x/default.nix`; `rig agent new a` writes `agents/a/default.nix` composing existing layers; `unsafe name '<name>'` for bad names; existing artifact → `layer 'x' already exists`; `workspace '<d>' exists and is not empty`.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the exact templates from `rig/src/lib/new.ts`/`workspace.ts` (`EMPTY_WORKSPACE_TEMPLATE`; layer `{ pkgs, ... }: { description = ""; packages = [ ]; }`; agent `{ layers, ... }: { name = "..."; description = ""; compose = [ layers.… ]; }`). Destination rules: `assert_safe_name` (`^[A-Za-z0-9_][A-Za-z0-9_-]*$`, reject empty/`.`/`..`/leading `-`), `layers`/`agents` parent, both-kind existence check, agent composes sorted layer dirs containing `default.nix`. `workspace new` validates the dir stays within cwd (no `..`/absolute escape) and must not start with `-`. Prints `created workspace → <dir>` / `created <kind> <name> → <path>`.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): rig new workspace/layer/agent`.

---

### Task 2: Analytics core + `config analytics on|off`

**Files:** Create `rig-cli/src/analytics/{mod,install_id,config,sanitize,event,client}.rs`; Create `rig-cli/src/cli/commands/config.rs`; Modify `core/paths.rs` (analytics install-id path), `main.rs`, `commands/mod.rs`, `dispatch.rs`; Test inline + `tests/cli_config.rs`.

**Interfaces:**
- `analytics::install_id::load() -> String` (read/create UUID at the path, mode 0600; first creation prints the 4-line telemetry notice to stderr).
- `analytics::config::{load, set_enabled} -> bool` over `<config_dir>/config.toml` `[analytics] enabled` (preserve other sections; error strings from `analytics-config.ts`).
- `analytics::sanitize::{sanitize_command, sanitize_agent_ref, sanitize_runtime_location, sanitize_backend, sanitize_version, error_category}`.
- `analytics::event::{AnalyticsEvent, command_completed, agent_pull_completed, agent_build_completed, agent_publish_completed, runtime_connected, metrics_from_event}`.
- `analytics::client::{record_and_dispatch(event)}` → POST `/v1/batch` `{batch:[…]}` and `/v1/metrics` `{metrics:[…]}`; host/key from `COLLECTOR_ANALYTICS_INGEST_URL`/`COLLECTOR_ANALYTICS_WRITE_KEY` → config → defaults; all errors swallowed.
- `config analytics [on|off]` prints `analytics: on|off`; bad args → `usage: rig config analytics [on|off]`.

- [ ] **Step 1: Failing tests** — install id is a UUID and persisted 0600; `set_enabled` preserves other TOML sections and round-trips; `sanitize_command(["pull","--x"]) == "pull"`, unknown → `""`; `sanitize_agent_ref("https://repo.slopkit.dev/agents/deepwriter@latest")` → `deepwriter`/`latest`; `metrics_from_event` splits known metric keys; `error_category`.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** (event names/props/metric names exactly per `analytics-types.ts`/`sanitize.ts`; catalog version `1.0.0`).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): analytics core and config analytics`.

---

### Task 3: Lifecycle + wire analytics into commands

**Files:** Modify `main.rs`/`cli/dispatch.rs` (wrap `run` with analytics timing/id), `cli/commands/{pull,build,publish,session}.rs`; Test inline/extend.

**Interfaces:** `analytics::lifecycle::with_analytics(args, cli_version, f) -> i32` records `cli.command.completed` with `exit_code`/`duration_ms`; helper `record_operation(event)` respects `enabled`.

- [ ] **Step 1: Failing tests** — with analytics disabled, no HTTP is attempted (inject a recording `fetch`); enabled records one `cli.command.completed` with the sanitized command.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the wrapper and emit `agent.pull.completed`/`agent.build.completed`/`agent.publish.completed`/`runtime.connected` from the corresponding commands (success and failure), sanitized.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): analytics lifecycle and command events`.

---

### Task 4: `rig secrets check`

**Files:** Modify `rig-cli/src/session/secrets.rs`; Create `rig-cli/src/cli/commands/secrets.rs`; Modify `commands/mod.rs`, `dispatch.rs`; Test `tests/cli_secrets.rs`.

**Interfaces:** `secrets::check(root, agent) -> Result<String, RigError>` — `eval_agent` (via `nix::eval`), collect `compose` layers' `secrets` (first occurrence wins), resolve values with the `secretspec` crate (`load_from(agents/<agent>/secretspec.toml)` + `resolve_named`), print:
```
secrets <agent>
  <name>\t<found|missing>[ required]
```

- [ ] **Step 1: Failing tests** — a temp workspace manifest + dotenv yields `found`/`missing` rows with the ` required` suffix for layer-required secrets; unknown agent errors.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** using `nix::eval` + the crate; require a workspace (`require_kit_root`).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): secrets check`.

---

### Task 5: `rig nuke`

**Files:** Create `rig-cli/src/cli/commands/nuke.rs`; Modify `commands/mod.rs`, `dispatch.rs`; Test `tests/cli_nuke.rs`.

**Interfaces:** `nuke::{collect_paths(env) -> Vec<PathBuf>, nuke_local(paths) -> Vec<PathBuf>}` with the exact path list and `is_nuke_safe_path` exclusions (`/`, `/nix`, `/nix/*`, `/usr`, `/usr/*`, `/etc`, `/etc/*`); requires `--confirm` else `rig nuke requires --confirm`; stop the background runtime first; prints `nothing to remove` or `removed <path>`.

- [ ] **Step 1: Failing tests** — `--confirm` with only safe temp `RIG_*` dirs removes them and prints; without `--confirm` errors; `/nix` is never removed.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the 12-path list (data/config/cache/rigBin/nix + nix-store/nix-build/nix-instantiate + `RIG_NIX_HOME`/`RIG_NIX_CACHE_DIR`/`RIG_CACHE_DIR|KIT_CACHE_DIR`/`NP_LOCATION|~/.nix-portable`).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): nuke`.

---

### Task 6: `rig update`

**Files:** Create `rig-cli/src/cli/commands/update.rs`; Modify `commands/mod.rs`, `dispatch.rs`; Test `tests/cli_update.rs`.

**Interfaces:** `update::run() -> Result<i32, RigError>`: fetch `https://rig.slopkit.dev/install.sh`; non-ok → `rig: failed to download installer (<status>)`; body must start `#!/usr/bin/env bash` else `rig: downloaded installer is not a bash script`; write to a temp dir `install.sh`; spawn `bash <path>` inheriting stdio; return the exit code.

- [ ] **Step 1: Failing tests** — the shebang validation and download-error messages (inject a fetch/exec seam).
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): update`.

---

### Task 7: Final verification

- [ ] `cargo test`, `cargo clippy --all-targets -D warnings`, `cargo fmt --check`.
- [ ] Smoke: `rig workspace new /tmp/ws && rig layer new base` (with `RIG_*` isolated); `rig config analytics off` then `on`; `rig nuke --confirm` on an isolated data dir; `rig update --help`.
- [ ] Commit only if a check required a change.

---

## Notes for the executor

- Work only inside `rig-cli/`. Phase 4 is committed; keep the analytics path off by default in tests (inject the HTTP call, or write a config with `enabled=false`).
- `secrets check` is the last place to keep the bespoke TOML+env code only if the crate cannot express it; prefer the `secretspec` crate.
