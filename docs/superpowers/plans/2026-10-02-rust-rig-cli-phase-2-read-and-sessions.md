# Rust rig CLI — Phase 2 (Registry Read + Sessions) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the read side of the registry (workspace root discovery, image refs, `nix eval` catalog, the local pulled-image SQLite index, `inspect`, `layer/agent list`, `layer/agent remove`) and then sessions over the runtime HTTP client and attach/shell WebSockets.

**Architecture:** `core/` gains root discovery, image refs, Nix system mapping, and card types. New `nix/` shells out to `nix eval` (the only path to Nix data). New `registry/` owns the catalog and the `rigdb.sqlite` image index via `rusqlite`. New `session/` owns agent resolution; `runtime/client.rs` gains the session methods; new `cli/commands/{inspect,catalog,session,attach}.rs` render and dispatch. Attach/shell use `tokio-tungstenite` (rustls) plus `crossterm`.

**Tech Stack:** adds `rusqlite` (bundled), `tokio-tungstenite` + `rustls`/`webpki-roots`, `crossterm` (already present), `serde`/`serde_json`, `smol-toml` (or `toml`) for secretspec manifests.

**Spec:** `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md` (§7 shared state, §10 phases 2–3, §4 command surface).

**Execution order note:** This plan is written in two parts. **Part A** (Tasks 1–7) is the registry-read foundation that sessions depend on; **Part B** (Tasks 8–14) is sessions/attach/shell. Part B is appended to this file before those tasks are dispatched. Spec phase numbering is merged here by a recorded ruling because `session create` needs Part A's name resolution.

## Global Constraints

- **One crate:** `rig-cli/`. Never modify `rig/` or `runtime/`; call `nix`/`git` only as subprocesses.
- **Rust stable, edition 2021. `main` stays synchronous**; `core::async_rt::block_on` is the only tokio entry. Attach/shell may use its own tokio runtime via `block_on`.
- **No OpenSSL.** HTTP/WS TLS uses rustls only (`reqwest` and `tokio-tungstenite` rustls features).
- **Nix is only reached by shelling out to `nix eval`** (`.#rig.catalog`, `.#rig.catalog.layers.<name>`, `.#rig.catalog.agents.<name>`); never parse `default.nix` or the workspace tree to extract module data in Rust.
- **All Nix source inspection/editing lives in `nix::source`, using `rnix`** (`nix-community/rnix-parser`), a real Nix lexer/parser. Never hand-roll comment/string stripping, regexes, or substring scans over Nix source anywhere. `nix::source` currently exposes `flake_uses_workspace_api` and `flake_output_kind`. When future plans implement `rig layer add` (which edits `flake.nix` inputs) or `rig push` source discovery, they must call `nix::source` — **do not port the TypeScript regex/`indexOf("{")` editing in `rig/src/lib/add-layer.ts` or the `\bagent\s*=` regex in `rig/src/lib/push-source.ts`.** Add rnix-based helpers (e.g. `declare_flake_input`) to this module instead.
- **Read state contracts (spec §7):** `rigdb.sqlite` at `$RIG_DATA_DIR` (`Paths::data_dir()`), tables `images`/`units` with the existing schema; `runtimes.json`/`runtime.json` unchanged; env `RIG_ROOT|KIT_ROOT|AGENTFILE_ROOT`, `RIG_DATA_DIR|KIT_DATA_DIR`, `RIG_NIX_BIN`/`NIX`.
- **Output:** global `--json` emits JSON; human output matches the TS shape; errors `error: …` exit 1; usage errors exit 2. `#![allow(dead_code)]` stays for now.
- **WS wire contract (from `runtime/src/attach-resize.ts`, `runtime/src/attach.ts`):** resize frame = 5 bytes `0x1E, cols>>8, cols&0xff, rows>>8, rows&0xff`; shell ready marker `[rig-runtime] pty ready\r\n`; shell exit marker `[rig-runtime] shell exited`; attach ready `[rig-runtime] attach ready\r\n`.
- **Token/URL resolution:** reuse `runtime::endpoint::resolve`; all HTTP sends `Authorization: Bearer <token>`; attach/shell WS URL = `http→ws` + `?access_token=<token>[&raw_secrets=1]`.
- Environment note: host rustup `rustc`/`cargo-fmt` shims are broken; prepend `$HOME/.rustup/toolchains/stable-*/bin` to PATH.
- This plan continues on branch `rig-rust-rewrite` at `.worktrees/rig-rust-rewrite`; Phase 1 is complete (HEAD f468354).

---

## PART A — Registry read foundations

### Task 1: Workspace root discovery (`core::root`)

**Files:**
- Modify: `rig-cli/Cargo.toml` (`rnix = "0.14"`)
- Create: `rig-cli/src/nix/mod.rs` (`pub mod source;`)
- Create: `rig-cli/src/nix/source.rs` (all Nix-source inspection; `rnix`)
- Create: `rig-cli/src/core/root.rs`
- Modify: `rig-cli/src/core/mod.rs`
- Modify: `rig-cli/src/main.rs` (add `mod nix;`)
- Test: inline `#[cfg(test)]`

**Interfaces:**
- Consumes: `core::env::env_first`.
- Produces:
  - `core::root::is_workspace_root(dir: &Path) -> bool` — `flake.nix` whose code (comments/strings stripped) matches `rig.lib.workspace`.
  - `core::root::is_kit_root(dir: &Path) -> bool` — workspace root, or `layers/` + `agents/`, or `.git` + `AGENTS.md`.
  - `core::root::resolve_root_from(start: &Path, cwd: &Path) -> PathBuf` — env `RIG_ROOT|KIT_ROOT|AGENTFILE_ROOT` → walk up ≤8 → `cwd`.
  - `core::root::resolve_root(cwd: &Path) -> PathBuf`.
  - `core::root::require_kit_root(root: &Path, command: &str) -> Result<(), RigError>` with the exact TS message.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rig-root-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_workspace_by_flake_outputs() {
        let dir = tmp("ws");
        fs::write(dir.join("flake.nix"), "outputs = args: args.rig.lib.workspace args;\n").unwrap();
        assert!(is_workspace_root(&dir));
        // A comment mentioning the API must not count.
        fs::write(dir.join("flake.nix"), "# rig.lib.workspace\n{}").unwrap();
        assert!(!is_workspace_root(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_inside_strings_does_not_count_but_code_does() {
        assert!(!flake_uses_workspace_api("x = \"rig.lib.workspace\";"));
        assert!(flake_uses_workspace_api("outputs = a: a.rig.lib.workspace a;"));
        assert!(flake_uses_workspace_api(
            "outputs = a: a.rig . lib . workspace a;"
        ));
    }

    #[test]
    fn walks_up_at_most_eight_levels() {
        let dir = tmp("walk");
        fs::create_dir_all(dir.join("agents")).unwrap();
        fs::create_dir_all(dir.join("layers")).unwrap();
        let deep = dir.join("a/b/c/d/e/f/g/h/i");
        fs::create_dir_all(&deep).unwrap();
        // depth i->h->...->a is 9 levels up, beyond the limit of 8.
        assert_eq!(resolve_root_from(&deep, &deep), deep);
        assert_eq!(resolve_root_from(&dir.join("a"), &dir.join("a")), dir);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn require_kit_root_message_matches() {
        let dir = tmp("req");
        let err = require_kit_root(&dir, "rig list-layers").unwrap_err();
        assert!(err.message.contains("needs a rig workspace"));
        assert!(err.message.contains("rig new workspace"));
        let _ = fs::remove_dir_all(&dir);
    }
}
```

- [ ] **Step 2: Run to verify failure** — `cargo test --manifest-path rig-cli/Cargo.toml root::tests` → FAIL (types missing).

- [ ] **Step 3: Implement**

```rust
use std::path::{Path, PathBuf};

use super::env::env_first;
use super::error::RigError;

/// True when `flake.nix` uses the rig workspace API (`rig.lib.workspace`).
///
/// Uses the `rnix` Nix parser (a real lexer, not hand-rolled text munging): walk
/// the token stream, drop trivia (comments/whitespace), and look for the
/// `rig . lib . workspace` select. A mention inside a comment or a string does
/// not count — comments are trivia, and string contents are one
/// `TOKEN_STRING_CONTENT` token.
fn flake_uses_workspace_api(text: &str) -> bool {
    let significant: Vec<&str> = rnix::tokenize(text)
        .filter(|(kind, _)| !kind.is_trivia())
        .map(|(_, text)| text)
        .collect();
    significant
        .windows(5)
        .any(|window| window == ["rig", ".", "lib", ".", "workspace"])
}

pub fn is_workspace_root(dir: &Path) -> bool {
    match std::fs::read_to_string(dir.join("flake.nix")) {
        Ok(text) => flake_uses_workspace_api(&text),
        Err(_) => false,
    }
}

pub fn is_kit_root(dir: &Path) -> bool {
    is_workspace_root(dir)
        || (dir.join("layers").is_dir() && dir.join("agents").is_dir())
        || (dir.join(".git").exists() && dir.join("AGENTS.md").exists())
}

pub fn require_kit_root(root: &Path, command: &str) -> Result<(), RigError> {
    if is_kit_root(root) {
        return Ok(());
    }
    Err(RigError::new(format!(
        "{command} needs a rig workspace (flake.nix calls rig.lib.workspace, or agents/ + layers/, or RIG_ROOT). \
Create one with `rig new workspace`. Pulled images: rig agent list / rig layer list"
    )))
}

pub fn resolve_root_from(start: &Path, cwd: &Path) -> PathBuf {
    if let Some(root) = env_first(&["RIG_ROOT", "KIT_ROOT", "AGENTFILE_ROOT"]) {
        return PathBuf::from(root);
    }
    let mut dir = start.to_path_buf();
    for _ in 0..8 {
        if is_kit_root(&dir) {
            return dir;
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent.to_path_buf(),
            _ => break,
        }
    }
    cwd.to_path_buf()
}

pub fn resolve_root(cwd: &Path) -> PathBuf {
    if is_kit_root(cwd) {
        return cwd.to_path_buf();
    }
    resolve_root_from(cwd, cwd)
}
```

`core/mod.rs`: add `pub mod root;`.

- [ ] **Step 4: Run tests** — PASS (3 tests).

- [ ] **Step 5: Commit** — `git add rig-cli && git commit -m "feat(rig-cli): add workspace root discovery"`

---

### Task 2: Image refs, Nix systems, and card types (`core`)

**Files:**
- Create: `rig-cli/src/core/image_ref.rs`
- Create: `rig-cli/src/core/nix_system.rs`
- Create: `rig-cli/src/core/card.rs`
- Modify: `rig-cli/src/core/mod.rs`
- Test: inline `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `core::image_ref::{ImageKind, ImageRef, is_image_repo_ref, is_session_image_ref, parse_image_ref, format_image_ref, with_https}`
  - `core::nix_system::{NIX_SYSTEMS, NixSystem, parse_nix_system, host_nix_system}`
  - `core::card::{ArtifactCard, CardLayerRef, CardSecret, CardVersion, CardSystems, CardSystemClosure}` (serde `Deserialize`/`Serialize`, all optional where TS optional).

- [ ] **Step 1: Write failing tests**

```rust
// image_ref.rs
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_refs() {
        assert!(is_image_repo_ref("repo.slopkit.dev/deepwriter:latest"));
        assert!(is_image_repo_ref("https://host/agents/x@latest"));
        assert!(!is_image_repo_ref("local/gitlab"));
        assert!(is_session_image_ref("deepwriter@latest"));
        assert!(!is_session_image_ref("deepwriter"));
    }

    #[test]
    fn parses_host_and_slash_forms() {
        let r = parse_image_ref("repo.slopkit.dev/deepwriter:latest", None, ImageKind::Agent).unwrap();
        assert_eq!((r.repo.as_str(), r.kind, r.name.as_str(), r.tag.as_str()),
                   ("https://repo.slopkit.dev", ImageKind::Agent, "deepwriter", "latest"));
        let l = parse_image_ref("https://repo.slopkit.dev/layers/base@latest", None, ImageKind::Agent).unwrap();
        assert_eq!((l.kind, l.name.as_str(), l.tag.as_str()), (ImageKind::Layer, "base", "latest"));
        assert_eq!(format_image_ref(&l), "https://repo.slopkit.dev/layers/base@latest");
    }

    #[test]
    fn bare_name_without_repo_is_an_error() {
        assert!(parse_image_ref("deepwriter@latest", None, ImageKind::Agent).is_err());
    }
}
```

```rust
// nix_system.rs
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_rejects() {
        assert_eq!(parse_nix_system("aarch64-linux").unwrap(), NixSystem::Aarch64Linux);
        assert!(parse_nix_system("x86_64-freebsd").unwrap_err().message.contains("unknown Nix system"));
    }
}
```

- [ ] **Step 2: Run to verify failure.**

- [ ] **Step 3: Implement `image_ref.rs`** (port `rig/src/lib/image-ref.ts` exactly, including error texts `empty image name`, `invalid image '…'`, `image '…' has no repository URL`, and `assertSafeSegment` from `paths-safe.ts`: allowed `^[A-Za-z0-9._-]+$`, reject `.`/`..`). `with_https` prepends `https://` when the value matches `HOST` or `HOST/`, else errors `image repo must be s3:// or https:// (got '…')`.

- [ ] **Step 4: Implement `nix_system.rs`** — enum with `as_str`, `parse_nix_system` (error `unknown Nix system '<raw>' (supported: x86_64-linux, aarch64-linux, aarch64-darwin, x86_64-darwin)`), `host_nix_system` (map `std::env::consts::OS/ARCH`, error `unsupported host <os>/<arch>`).

- [ ] **Step 5: Implement `card.rs`** — serde structs with `#[serde(rename_all = "camelCase", default)]` and `Option<T>` for optional fields; `storePath`, `materializeStorePath`, `homeSizeBytes`, `system`, `systems`, `layers`, `avatarUrl`, `skillDetails`, `mcpServers`, `sandboxRules`.

- [ ] **Step 6: Run tests, commit** — `feat(rig-cli): add image refs, nix systems, and card types`.

---

### Task 3: Nix eval wrapper (`nix`)

**Files:**
- Modify: `rig-cli/src/nix/mod.rs` (add `pub mod bin; pub mod eval;`)
- Create: `rig-cli/src/nix/bin.rs`
- Create: `rig-cli/src/nix/eval.rs`
- Modify: `rig-cli/src/main.rs` (add `mod nix;`)
- Test: inline `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `nix::bin::resolve_nix() -> Result<PathBuf, RigError>` — `NIX` env → `which nix` on PATH → `RIG_NIX_BIN`/`~/.local/bin/nix` → error with hint to run `install.sh`/`rig update`. (Installing nix-portable is an installer concern, not the CLI's; a later packaging task may add it.)
  - `nix::eval::nix_eval_json(root: &Path, installable: &str, ctx: EvalContext) -> Result<serde_json::Value, RigError>` — runs `nix --extra-experimental-features nix-command --extra-experimental-features flakes eval --json --no-update-lock-file --no-write-lock-file [--impure] [--apply <a>] <installable>` with `cwd=root`.
  - `nix::eval::{eval_catalog, eval_layer, eval_agent}` returning typed catalog structs; exact error replacements from TS (`layer '<n>' is not in this workspace\nor create it locally: rig new layer <n>`, `agent '<n>' not found (agents/<n>). Create it: rig new agent <n>`).
  - `EvalContext { command: String, target: String, apply: Option<String>, impure: bool }`.

- [ ] **Step 1: Write the failing test** — `nix_eval_json` builds the exact argv. Factor argv construction into a pure `eval_argv(nix: &Path, installable: &str, ctx: &EvalContext) -> Vec<String>` and unit-test it (no nix process):

```rust
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builds_ts_equivalent_argv() {
        let ctx = EvalContext { command: "rig inspect".into(), target: "workspace catalog".into(), apply: None, impure: false };
        let argv = eval_argv(std::path::Path::new("/nix/bin/nix"), ".#rig.catalog", &ctx);
        assert_eq!(argv[0], "/nix/bin/nix");
        assert!(argv.windows(2).any(|w| w == ["--extra-experimental-features", "nix-command"]));
        assert!(argv.windows(2).any(|w| w == ["--extra-experimental-features", "flakes"]));
        assert!(argv.contains(&"eval".to_string()));
        assert!(argv.contains(&"--json".to_string()));
        assert!(argv.last().unwrap() == ".#rig.catalog");
    }
}
```

- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement `bin.rs` + `eval.rs`** with typed structs for the catalog (`Catalog { layers: BTreeMap<String, LayerMeta>, agents: BTreeMap<String, AgentMeta> }`, where `LayerMeta`/`AgentMeta` carry `name`, `description`, `compose`/`composeDeclared`, `dir/avatar` as needed). Use `std::process::Command` in `block_on`? `nix eval` is blocking; run it directly with `std::process::Command` (no async needed) via `Command::output()`.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): add nix eval wrapper`.

---

### Task 4: Local pulled-image index (`registry::local_images`)

**Files:**
- Modify: `rig-cli/Cargo.toml` (`rusqlite = { version = "0.32", features = ["bundled"] }`)
- Create: `rig-cli/src/registry/mod.rs`
- Create: `rig-cli/src/registry/local_images.rs`
- Modify: `rig-cli/src/main.rs` (add `mod registry;`)
- Test: inline `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `registry::local_images::open_rig_db(data_dir: &Path) -> Result<Connection, RigError>` (creates `images`/`units` schema + `PRAGMA foreign_keys=ON`).
  - `LocalAgent { id, name, tag, repo, image, store_path: Option<String>, compose: Vec<String>, size_bytes, pulled_at }`, `LocalLayer { id: Option<i64>, name, tag, image, store_path: Option<String>, used_by: Vec<String> }`, `LocalInspectImage { id, kind, name, tag, image, store_path: Option<String>, card: String }`.
  - `list_local_agents`, `list_local_layers`, `list_local_inspect_images`, `find_local_agent`, `record_pulled_image` (needed by Phase 4; include now).
  - `realized_store_path(dest_store: &Path, store_path: &str) -> PathBuf`.
  - `remove_local_agent`, `remove_local_layer` (with `force`/session-check callback).

- [ ] **Step 1: Write the failing test** — open a temp DB, insert an image row + units via a small test helper, then assert `list_local_agents`/`list_local_layers`/`find_local_agent` behavior (exact-match, `name@tag`, ambiguous, not-found). Use `tempfile`-style pid dirs.

- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the schema verbatim (from `rig/src/lib/local-images.ts:18-39`) and the read/removal queries. For `card_json` compose extraction use `serde_json::Value` defensively. `remove_*` take `list_sessions: Option<&dyn Fn() -> Result<Vec<SessionRef>, RigError>>` and `remove_path: &dyn Fn(&Path)`; implement the session-check and store-path deletion semantics from TS.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): add local pulled-image index (rusqlite)`.

---

### Task 5: Catalog list + `rig layer/agent list`

**Files:**
- Create: `rig-cli/src/registry/catalog.rs`
- Modify: `rig-cli/src/registry/mod.rs`
- Create: `rig-cli/src/cli/commands/catalog.rs`
- Modify: `rig-cli/src/cli/commands/mod.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Test: `rig-cli/tests/cli_catalog_list.rs`

**Interfaces:**
- Produces:
  - `registry::catalog::{list_layers(root) -> Vec<LayerInfo>, list_agents(root) -> Vec<AgentInfo>}` (`LayerInfo { name, description, path }`, `AgentInfo { name, compose, path }`).
  - `cli::commands::catalog::dispatch(kind: ArtifactKind, cmd: &LayerCmd|&AgentCmd, out: &Output) -> i32` for `list`, and `--json` shapes `{ catalog: [...], pulled: [...] }`. Default shows both sections; `--catalog`/`--pulled` narrow.

- [ ] **Step 1: Write the failing test** — with `RIG_CONFIG_DIR` and `RIG_DATA_DIR` in a temp dir and no workspace, `rig layer list --pulled` succeeds and prints `No pulled layers.` (the TypeScript reference's empty text); `rig layer list --json` parses to an object with `catalog`/`pulled` arrays. (Catalog requires a workspace/nix, so only the pulled path is integration-tested.)
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** catalog (uses `nix::eval::eval_catalog`, `join(root,"layers",name)`) and the command; when not in a workspace, omit the catalog section with a short note instead of erroring. Add `--json`/`--catalog`/`--pulled` handling and wire `Layer`/`Agent` list arms in `dispatch.rs` (keep the stub catch-all until all subcommands are ported).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): list catalog and pulled layers/agents`.

---

### Task 6: `rig inspect`

**Files:**
- Create: `rig-cli/src/cli/commands/inspect.rs`
- Modify: `rig-cli/src/cli/commands/mod.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Test: `rig-cli/tests/cli_inspect.rs`

**Interfaces:**
- Produces: `cli::commands::inspect::run(root: &Path, name: &str, cwd: &Path, out: &Output) -> i32` implementing the lookup order (explicit path → local catalog → pulled → error `unknown layer or agent '<raw>'`), printing the TS human format, and `--json` emitting the resolved target.

- [ ] **Step 1: Write the failing test** — `rig inspect <absent>` exits 1 with `unknown layer or agent`; a pulled image inserted into a temp DB prints `=== agent: … ===` / `source: pulled image`.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** by porting `inspectTarget` and the `printLayer`/`printAgent`/`formatPulledInspect` renderers. Pulled refs short-circuit before touching the workspace (per TS).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): implement rig inspect`.

---

### Task 7: `rig layer/agent remove`

**Files:**
- Modify: `rig-cli/src/cli/commands/catalog.rs`
- Test: `rig-cli/tests/cli_remove.rs`

**Interfaces:**
- Produces: `remove` arms for `LayerCmd`/`AgentCmd`, using `local_images::{remove_local_agent, remove_local_layer}` with `dest_store = paths.data_dir().join("store")` and, unless `--force`, `list_sessions = runtime client list`.

- [ ] **Step 1: Write the failing test** — insert a pulled agent with a unit under `RIG_DATA_DIR`, run `rig agent remove <name> --force --runtime https://127.0.0.1:1`, assert exit 0 and `removed <image>` and that the image row is gone; running without `--force` against a dead runtime exits 1 with `cannot list sessions`.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the remove flow and output (`removed <image>`, `  dropped <name>`, `  kept <name> (used by other images)`).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): remove pulled layers and agents`.

---

## PART B — Sessions, attach, shell

### Task 8: Session types and HTTP client methods

**Files:**
- Modify: `rig-cli/src/runtime/client.rs`
- Create: `rig-cli/src/runtime/session.rs` (types)
- Modify: `rig-cli/src/runtime/mod.rs`
- Test: `rig-cli/tests/cli_session_status.rs` + inline unit tests

**Interfaces:**
- Produces: `runtime::session::{RuntimeSession, SessionStatus, WorkdirSpec, TransferState}` (serde camelCase; `RuntimeSession` has `id, name?, agent, backend, status, progress?, transfer?, error?, attach_url?, acp_url?, work?, workdir?, fs?`), and on `RuntimeClient`: `async create_session(&CreateSession) -> Result<RuntimeSession>`, `async list() -> Result<Vec<RuntimeSession>>`, `async get(&str)`, `async get_by_name(&str)`, `async suspend(&str)`, `async resume(&str)`, `async wait_for_session(&str, on_progress)`, `async attach_info(&str)`, `async shell_info(&str)`, `async create_login_ticket() -> Result<Option<String>>`.

- [ ] **Step 1: Write the failing unit test** — pure request/response mapping: parse a `RuntimeSession` from the documented JSON (with `attachUrl`/`acpUrl`/`fs`/`transfer`); `get` tries `/v1/sessions/<id>` then `/v1/sessions/by-name/<name>` (assert via a tiny in-process test server? no — just assert URL construction from a pure `session_paths()` helper).
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the methods with `authorization: Bearer`, `content-type: application/json` when a body exists, and the exact error texts (`create session failed: <status> <body>`, `session not found: <name>`, `list sessions failed: …`, `suspend failed: …`).
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): add runtime session HTTP client`.

---

### Task 9: `--runtime` flag application and `session list|get|suspend|resume`

**Files:**
- Create: `rig-cli/src/cli/commands/session.rs`
- Modify: `rig-cli/src/cli/commands/mod.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Modify: `rig-cli/src/runtime/endpoint.rs` (add `apply_runtime_flag` — sets `RIG_RUNTIME_URL`/`KIT_RUNTIME_URL` in-process before resolving)
- Test: `rig-cli/tests/cli_session_basic.rs`

**Interfaces:**
- Produces: `cli::commands::session::{dispatch, apply_runtime_flag}`; `format_session_rows(&[RuntimeSession]) -> String` matching TS (`<id>  <name|->  <agent>  <backend>  <status>[  <progress>]`).

- [ ] **Step 1: Write the failing test** — `rig session get x --runtime https://127.0.0.1:1` exits 1 with `session not found` or a connection error (not the not-implemented stub); `rig session list --json --runtime https://127.0.0.1:1` exits 1.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the four handlers; `get` prints pretty JSON of the session (TS does); `list` prints rows or `(no sessions)`, `--json` emits `{ sessions: [...] }`; `suspend`/`resume` print the returned session JSON. Auto-start is not required for these read commands beyond resolving the endpoint.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): session list/get/suspend/resume`.

---

### Task 10: Session agent resolution and required-secrets assertion

**Files:**
- Create: `rig-cli/src/session/mod.rs`
- Create: `rig-cli/src/session/agent.rs`
- Create: `rig-cli/src/session/secrets.rs`
- Modify: `rig-cli/src/main.rs` (add `mod session;`)
- Test: inline tests + `rig-cli/tests/cli_session_agent.rs`

**Interfaces:**
- Produces:
  - `session::agent::{resolve_session_agent(root: &Path, data_dir: &Path, raw: &str) -> Result<ResolvedSessionAgent>}` with `ResolvedSessionAgent { source: SessionSource, agent: String, image: String }`, `SessionSource::{Image, Catalog, Pulled}`. Precedence: image ref → catalog (if `flake.nix`) → pulled DB → error `pulled agent not found: <raw>`; empty → `agent name is empty`; catalog miss → `unknown agent '<x>'. known agents: …`.
  - `session::secrets::{load_agent_secrets_sync(root, agent) -> AgentSecrets, assert_required_secrets(&AgentSecrets) -> Result<(), RigError>}` with the exact `format_missing_required` string from TS.

- [ ] **Step 1: Write the failing tests** — `resolve_session_agent` classifies `deepwriter@latest` as image without touching the DB; a pulled row resolves by name; missing name errors.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement `agent.rs`** using `core::image_ref::is_session_image_ref`, `registry::local_images::find_local_agent`, and `nix::eval::eval_catalog` + name matching. **Secrets:** implement `required_secret_names` and descriptions by parsing `agents/<agent>/secretspec.toml` (and `project.extends`) with `toml`, and load values from the environment plus `<root>/.env` / `<cwd>/.env`; `format_missing_required` exact:
  `missing required secrets: <names> — copy .env.example to .env (or export them) for the layers on this agent[. <hints>]`.
  Prefer the native `secretspec` Rust crate when its API matches `SecretSpec.builder().withPath(...).withProfile("default").withProvider("env").withNoValues(true).report()`; if the crate's API diverges, use the TOML+env implementation and note the divergence in the report. The runtime still performs real secret injection.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): resolve session agents and check required secrets`.

---

### Task 11: `rig session create`

**Files:**
- Modify: `rig-cli/src/cli/commands/session.rs`
- Modify: `rig-cli/src/runtime/client.rs` (if needed)
- Test: `rig-cli/tests/cli_session_create.rs`

**Interfaces:**
- Produces: `session create` handling: workdir flag mutual exclusion (`session create accepts exactly one of --workdir-host, --workdir-clone, or --workdir-persistent`), `--workdir-ref requires --workdir-clone`, POST body `{ name?, image, agent, backend: "nix"|"firecracker", work?: {prompt}, workdir? }`, `wait_for_session` with a stderr progress line, failure `error: session failed: <error|"unknown error">` exit 1, best-effort login ticket, then `format_session_started`.

- [ ] **Step 1: Write the failing test** — with `--agent x@latest` and an unreachable `--runtime`, exit 1; with mutually exclusive workdir flags, exit 1 with the exact message; usage without `--agent` exits 2 (clap) or 1.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** create, `format_session_started` (exact 5-line output and `<origin>/sessions/<name>[?login=…]` URL), and progress rendering: if `transfer` present render a compact line/state to stderr; else `rig: session <name|id> <progress|status>`.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): session create`.

---

### Task 12: Attach/shell non-TTY info and interactive WebSocket

**Files:**
- Modify: `rig-cli/Cargo.toml` (`tokio-tungstenite = { version = "0.24", default-features = false, features = ["rustls-tls-webpki-roots"] }`, `futures-util = "0.3"`)
- Create: `rig-cli/src/runtime/attach.rs`
- Modify: `rig-cli/src/runtime/mod.rs`
- Create: `rig-cli/src/cli/commands/attach.rs`
- Modify: `rig-cli/src/cli/commands/mod.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Test: `rig-cli/tests/cli_attach_info.rs` + inline resize-frame test

**Interfaces:**
- Produces:
  - `runtime::attach::{encode_attach_resize(cols: u16, rows: u16) -> [u8;5], read_local_terminal_size() -> (u16,u16), attach(id, opts) -> Result<String>}` with `AttachOptions { surface: Surface::{Attach,Shell}, script_lines: Option<Vec<String>>, timeout_ms: u64, raw_secrets: bool }`.
  - `cli::commands::attach::{attach, shell}` — non-TTY prints the info JSON + `hint:` line; TTY runs `attach`; `--script` splits on `;`, trims, drops empties, appends `exit`, writes the captured output.

- [ ] **Step 1: Write the failing tests** — `encode_attach_resize(80,24)` equals `[0x1E,0,80,0,24]`; `rig attach x --runtime https://127.0.0.1:1` non-TTY exits 1 (connect failure), not the stub; `rig shell x --runtime https://127.0.0.1:1` likewise.
- [ ] **Step 2: Run to verify failure.**
- [ ] **Step 3: Implement** the WS client on a `block_on` runtime:
  - Resolve endpoint; if `!info.live` error `cannot <surface>: session status is '<status>' (<surface> requires running or idle)`.
  - URL: `ws(s)://…/v1/sessions/<id>/(attach|shell)/ws?access_token=<token>[&raw_secrets=1]`.
  - TLS: for insecure localhost, build a `rustls::ClientConfig` with a no-verify verifier and pass `tungstenite::Connector::Rustls`; else default.
  - Interactive: `crossterm::terminal::enable_raw_mode`, spawn a stdin-reader task forwarding bytes as `Message::Binary`, a SIGWINCH/`crossterm::event::Event::Resize` task sending `encode_attach_resize`, and write incoming binary frames to stdout. Restore raw mode on every exit path (RAII guard).
  - Script mode: send each line after seeing `[rig-runtime] pty ready`; resolve on `[rig-runtime] shell exited`; 15 s timeout; return accumulated output.
  - Attach surface has no script lines (per TS) and waits for close or the 24 h default.
- [ ] **Step 4: Run tests, commit** — `feat(rig-cli): attach and shell over WebSockets`.

---

### Task 13: Final verification

**Files:** none expected; fix only if a check fails. Update `AGENTS.md`? No — that is Phase 6.

- [ ] **Step 1:** `cargo test`, `cargo clippy --all-targets -D warnings`, `cargo fmt --check` (PATH with the stable toolchain).
- [ ] **Step 2:** Manual smoke: `rig layer list`, `rig agent list --pulled`, `rig inspect <absent>` (exit 1), `rig session list --runtime https://127.0.0.1:1` (exit 1 with a connection error, not the stub). If a local runtime and workspace are available, `rig session create --agent <image>`, `rig attach`, `rig shell --script 'echo hi'`.
- [ ] **Step 3:** Commit only if a check required a change.

---

## Notes for the executor

- Work only inside `rig-cli/` and `rig-cli/tests/`.
- Tasks are strictly ordered. Add `tokio-tungstenite` only at Task 12.
- `nix eval` is the only Nix interface; never parse `default.nix`. `rusqlite` (bundled) is the only SQLite interface.
- Keep `main` synchronous; `block_on` is the only tokio entry.
- **Local auto-start:** when the resolved runtime target is local and no `--runtime` was passed, `session list|get|suspend|resume`, `session create`, and `rig shell` call `runtime::supervisor::background` first (TS behavior). `rig attach` does **not** auto-start. If auto-start fails, exit 1 with the error.
- **JSON convention:** `rig session get` prints the session JSON (as TS does); `rig session list --json` emits `{ "sessions": [...] }`; `inspect`/`list` follow their task specs.

---

## Notes for the executor

- Work only inside `rig-cli/` and `rig-cli/tests/`.
- Tasks are ordered; each depends on the previous.
- `nix eval` and `rusqlite` are the only new native concerns; both are pure-Rust or bundled.
- Do not add `tokio-tungstenite` until Part B Task 14.
