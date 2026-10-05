# Session Lifecycle (Archive / Recycle / GC) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Age `idle` sessions to `archived`, then `recycled` (home/workdir removed, declared state kept), and garbage-collect orphan session/workdir/store directories by timestamp.

**Architecture:** Two new `SessionStatus` variants drive a runtime background reaper that runs on a one-minute tick and archives/recycles due sessions through the backend trait. Per-agent timeouts and per-layer keep paths travel in the agent `runtime.json` manifest. A `gc` pass removes orphans not referenced by any row and older than a grace window.

**Tech Stack:** Rust (tokio, axum, rusqlite, chrono) under `runtime-rs/`; Nix modules under `modules/agent/`; Rust CLI under `rig-cli/`; server-rendered HTML in `runtime-rs/crates/rig-runtime/src/web.rs`.

**Spec:** `docs/superpowers/specs/2026-10-05-session-lifecycle-archive-recycle-gc-design.md`

## Global Constraints

- No SQLite schema change. New session timestamps and lifecycle config live in `record_json`; only the `status` TEXT value gains new strings.
- `is_live()` keeps its exact current meaning (`creating | running | idle | suspended`). Add `is_resumable()` = `idle | archived`.
- `recycled` is terminal — never resumes.
- `runtime.json` keeps its `path` field. Add a `lifecycle` object; never remove the file (`gitlab-agency/flake.nix:192-193` reads `.path`).
- Keep-path merge is a union of every composed layer plus the agent; nothing removes an entry.
- Runtime defaults: idle `900000` ms, recycle `82800000` ms, tick `60000` ms, GC concurrency `1`, grace `3600000` ms, retention `0` (forever).
- Rust tests run with `cargo test --manifest-path runtime-rs/Cargo.toml` from the repo root. Nix checks run with `bun run test:nix`.
- No `TODO`/placeholder comments. Commit after each task.

---

## File Structure

- `modules/agent/options.nix` — `agent.lifecycle` options.
- `modules/agent/layer.nix` — `layer.lifecycle.keepPaths` option.
- `modules/agent/lib.nix` — collect keep paths into `eval`'s agent result.
- `modules/agent/materialize.nix` — write `runtime.json` with `lifecycle`.
- `runtime-rs/crates/rig-runtime-core/src/session.rs` — statuses, record fields, helper.
- `runtime-rs/crates/rig-runtime-core/src/config.rs` — env defaults.
- `runtime-rs/crates/rig-runtime-core/src/backends/mod.rs` + `nix.rs` — `park`, resume `archived`.
- `runtime-rs/crates/rig-runtime-core/src/lifecycle.rs` (new) — pure due-action selection + apply.
- `runtime-rs/crates/rig-runtime-core/src/gc.rs` (new) — orphan scan.
- `runtime-rs/crates/rig-runtime-core/src/sessions.rs` — manifest read, archive/recycle, list filter.
- `runtime-rs/crates/rig-runtime-core/src/triggers/prompt.rs` — resumable archived.
- `runtime-rs/crates/rig-runtime/src/main.rs` — reaper spawn, `/v1/gc`, `?include`.
- `runtime-rs/crates/rig-runtime/src/web.rs` — `?archived=1`.
- `rig-cli/src/cli/args.rs`, `rig-cli/src/cli/commands/session.rs`, `rig-cli/src/cli/commands/runtime.rs`, `rig-cli/src/runtime/client.rs` — CLI surface.

---

### Task 1: Nix lifecycle options and `runtime.json` manifest

**Files:**
- Modify: `modules/agent/options.nix`
- Modify: `modules/agent/layer.nix` (after the `packages` option, ~line 250)
- Modify: `modules/agent/lib.nix` (exportLayer ~line 113, eval ~line 356)
- Modify: `modules/agent/materialize.nix` (runtimeJson ~line 130, write ~line 497)
- Test: `modules/agent/flake.nix` or the umbrella `flake.nix` check block

**Interfaces:**
- Consumes: `layer.lifecycle.keepPaths` from each composed layer.
- Produces: `eval` agent result gains `lifecycle = { idleTimeoutMs; recycleAfterMs; keepPaths; }`; `runtime.json` gains a `lifecycle` object with those fields.

- [ ] **Step 1: Add agent options**

In `modules/agent/options.nix`, add after `services` inside `options.agent`:

```nix
    lifecycle = {
      idleTimeoutMs = lib.mkOption {
        type = lib.types.ints.positive;
        default = 900000;
        description = "Archive an idle session after this many milliseconds without a turn.";
      };
      recycleAfterMs = lib.mkOption {
        type = lib.types.ints.positive;
        default = 82800000;
        description = "Recycle an archived session after this many milliseconds parked.";
      };
      keepPaths = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = "Home-relative files/dirs preserved on recycle, unioned with every layer's keepPaths.";
      };
    };
```

- [ ] **Step 2: Add layer option**

In `modules/agent/layer.nix`, add after the `packages` option block:

```nix
    lifecycle.keepPaths = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Home-relative state files/dirs this layer keeps across recycle (harness history, databases). Unioned across compose.";
    };
```

- [ ] **Step 3: Export layer keep paths**

In `exportLayer` in `modules/agent/lib.nix`, add inside the returned attrset (near `scripts`):

```nix
    lifecycle = { inherit (l) lifecycle; };
```

- [ ] **Step 4: Collect keep paths in the agent eval result**

In `modules/agent/lib.nix`, inside the `mode == "agent"` `let` block, add:

```nix
        keepPaths = lib.unique (lib.concatMap
          (n: layersExport.${n}.lifecycle.keepPaths)
          compose
          ++ cfg.lifecycle.keepPaths);
        lifecycle = {
          inherit (cfg.lifecycle) idleTimeoutMs recycleAfterMs;
          inherit keepPaths;
        };
```

Then add `inherit lifecycle;` to the returned agent attrset next to `inherit name description avatar;`.

- [ ] **Step 5: Write the manifest**

In `modules/agent/materialize.nix`, `agent` is the eval result. Replace the `runtimeJson` binding (lines 130-135) with:

```nix
  runtimeJson = builtins.toJSON (
    { }
    // lib.optionalAttrs (packagesEnv != null) {
      path = "${packagesEnv}/bin";
    }
    // {
      lifecycle = agent.lifecycle;
    }
  );
```

- [ ] **Step 6: Add a flake check**

In the umbrella `flake.nix` checks, add a check that builds `agents-base` (or an existing example agent with a keep path) and asserts:

```bash
jq -e '.lifecycle.idleTimeoutMs == 900000' "$agent/runtime.json" >/dev/null
jq -e '.lifecycle.recycleAfterMs == 82800000' "$agent/runtime.json" >/dev/null
jq -e '.lifecycle.keepPaths | type == "array"' "$agent/runtime.json" >/dev/null
```

- [ ] **Step 7: Run the check and commit**

Run: `bun run test:nix`
Expected: PASS.

```bash
git add modules/agent
git commit -m "feat(agent): lifecycle config and keepPaths in runtime.json"
```

---

### Task 2: Session statuses, lifecycle record fields, helpers

**Files:**
- Modify: `runtime-rs/crates/rig-runtime-core/src/session.rs`
- Test: `runtime-rs/crates/rig-runtime-core/src/session.rs` (`#[cfg(test)]` mod)

**Interfaces:**
- Produces: `SessionStatus::{Archived, Recycled}`, `SessionStatus::is_resumable(self) -> bool`, `SessionLifecycle`, `SessionRecord::{last_active_at, archived_at, recycled_at, lifecycle}`.

- [ ] **Step 1: Write the failing test**

Append to the `tests` module in `session.rs`:

```rust
    #[test]
    fn archived_is_resumable_and_recycled_is_not() {
        assert!(SessionStatus::Archived.is_resumable());
        assert!(SessionStatus::Idle.is_resumable());
        assert!(!SessionStatus::Recycled.is_resumable());
        assert!(!SessionStatus::Archived.is_live());
    }

    #[test]
    fn lifecycle_fields_round_trip_camel_case() {
        let record = SessionRecord {
            id: "s1".into(),
            last_active_at: Some("2026-10-05T00:00:00.000Z".into()),
            archived_at: Some("2026-10-05T00:15:00.000Z".into()),
            lifecycle: Some(SessionLifecycle {
                idle_timeout_ms: 900000,
                recycle_after_ms: 82800000,
                keep_paths: vec!["~/.local/share/opencode".into()],
            }),
            ..Default::default()
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["lastActiveAt"], "2026-10-05T00:00:00.000Z");
        assert_eq!(json["lifecycle"]["idleTimeoutMs"], 900000);
        assert_eq!(json["lifecycle"]["keepPaths"][0], "~/.local/share/opencode");
        let back: SessionRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back.lifecycle.unwrap().keep_paths.len(), 1);
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core session::`
Expected: FAIL — `Archived`/`SessionLifecycle` not found.

- [ ] **Step 3: Add the status variants and helpers**

In `SessionStatus`, add `Archived` and `Recycled` after `Failed`. Add arms:

```rust
            Self::Archived => "archived",
            Self::Recycled => "recycled",
```

and parse arms:

```rust
            "archived" => Self::Archived,
            "recycled" => Self::Recycled,
```

Add after `is_live`:

```rust
    /// Statuses that may be woken to run another turn: idle in place, or
    /// archived (resume restarts processes on the existing home).
    pub fn is_resumable(self) -> bool {
        matches!(self, Self::Idle | Self::Archived)
    }
```

- [ ] **Step 4: Add the record struct and fields**

Before `SessionRecord`, add:

```rust
/// Resolved lifecycle policy for one session, read from the agent
/// `runtime.json` at create and frozen onto the record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLifecycle {
    pub idle_timeout_ms: u64,
    pub recycle_after_ms: u64,
    #[serde(default)]
    pub keep_paths: Vec<String>,
}
```

Add fields to `SessionRecord` before `#[serde(flatten)]`:

```rust
    /// Last turn completion (or create) — the idle clock anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recycled_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<SessionLifecycle>,
```

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core session::`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime-rs/crates/rig-runtime-core/src/session.rs
git commit -m "feat(runtime): archived/recycled statuses and lifecycle record fields"
```

---

### Task 3: Runtime config defaults

**Files:**
- Modify: `runtime-rs/crates/rig-runtime-core/src/config.rs`
- Test: `runtime-rs/crates/rig-runtime-core/src/config.rs` (`#[cfg(test)]` mod)

**Interfaces:**
- Produces: `RuntimeConfig::{session_idle_timeout_ms, session_recycle_after_ms, lifecycle_tick_ms, gc_max_concurrency, gc_grace_ms, recycle_retention_ms}`.

- [ ] **Step 1: Write the failing test**

Add to `config.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_defaults() {
        let cfg = RuntimeConfig::defaults_for_test();
        assert_eq!(cfg.session_idle_timeout_ms, 900000);
        assert_eq!(cfg.session_recycle_after_ms, 82800000);
        assert_eq!(cfg.lifecycle_tick_ms, 60000);
        assert_eq!(cfg.gc_max_concurrency, 1);
        assert_eq!(cfg.gc_grace_ms, 3600000);
        assert_eq!(cfg.recycle_retention_ms, 0);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core config::`
Expected: FAIL — field/ctor missing.

- [ ] **Step 3: Implement fields and parsing**

Add fields to `RuntimeConfig`, and a helper that parses a `u64` with a default:

```rust
pub struct RuntimeConfig {
    pub token: String,
    pub port: u16,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub plain: bool,
    pub data_dir: PathBuf,
    pub session_idle_timeout_ms: u64,
    pub session_recycle_after_ms: u64,
    pub lifecycle_tick_ms: u64,
    pub gc_max_concurrency: usize,
    pub gc_grace_ms: u64,
    pub recycle_retention_ms: u64,
}

fn env_u64(names: &[&str], default: u64) -> Result<u64, String> {
    match env_first(names) {
        Some(v) => v.parse::<u64>().map_err(|e| format!("invalid {}", names[0])),
        None => Ok(default),
    }
}
```

In `from_env`, populate:

```rust
            session_idle_timeout_ms: env_u64(&["RIG_SESSION_IDLE_TIMEOUT_MS", "KIT_SESSION_IDLE_TIMEOUT_MS"], 900000)?,
            session_recycle_after_ms: env_u64(&["RIG_SESSION_RECYCLE_AFTER_MS", "KIT_SESSION_RECYCLE_AFTER_MS"], 82800000)?,
            lifecycle_tick_ms: env_u64(&["RIG_LIFECYCLE_TICK_MS", "KIT_LIFECYCLE_TICK_MS"], 60000)?,
            gc_max_concurrency: env_u64(&["RIG_GC_MAX_CONCURRENCY", "KIT_GC_MAX_CONCURRENCY"], 1)? as usize,
            gc_grace_ms: env_u64(&["RIG_GC_GRACE_MS", "KIT_GC_GRACE_MS"], 3600000)?,
            recycle_retention_ms: env_u64(&["RIG_RECYCLE_RETENTION_MS", "KIT_RECYCLE_RETENTION_MS"], 0)?,
```

Add the test constructor:

```rust
    #[cfg(test)]
    pub fn defaults_for_test() -> Self {
        Self {
            token: "t".into(),
            port: 7443,
            tls_cert: None,
            tls_key: None,
            plain: true,
            data_dir: PathBuf::from("/tmp"),
            session_idle_timeout_ms: 900000,
            session_recycle_after_ms: 82800000,
            lifecycle_tick_ms: 60000,
            gc_max_concurrency: 1,
            gc_grace_ms: 3600000,
            recycle_retention_ms: 0,
        }
    }
```

- [ ] **Step 4: Run tests and commit**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core config::`
Expected: PASS.

```bash
git add runtime-rs/crates/rig-runtime-core/src/config.rs
git commit -m "feat(runtime): lifecycle and gc config defaults"
```

---

### Task 4: Backend `park` and archived resume

**Files:**
- Modify: `runtime-rs/crates/rig-runtime-core/src/backends/mod.rs`
- Modify: `runtime-rs/crates/rig-runtime-core/src/backends/nix.rs`
- Test: `runtime-rs/crates/rig-runtime-core/src/backends/nix.rs` (existing test module if present), else a unit test on the resume guard

**Interfaces:**
- Produces: `Backend::park(&self, record: &mut SessionRecord) -> Result<(), RigError>`; `NixBackend::resume` accepts `Archived`.

- [ ] **Step 1: Write the failing test**

In `nix.rs`, add a test that a record in `Archived` is accepted by the resume guard. Since `resume` needs processes, extract the guard:

```rust
fn resume_accepts(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Idle | SessionStatus::Suspended | SessionStatus::Archived
    )
}
```

Test:

```rust
    #[test]
    fn resume_accepts_archived() {
        assert!(resume_accepts(SessionStatus::Archived));
        assert!(!resume_accepts(SessionStatus::Recycled));
    }
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core backends::nix`
Expected: FAIL — `resume_accepts` not found.

- [ ] **Step 3: Add `park` to the trait**

In `backends/mod.rs`:

```rust
    /// Stop processes for archiving but leave the status for the caller to set
    /// (unlike `stop`, which marks the session `stopped`).
    async fn park(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
        Ok(())
    }
```

- [ ] **Step 4: Implement in nix and use the guard**

In `nix.rs`, add the `resume_accepts` helper, replace the `resume` guard with it, and add:

```rust
    async fn park(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        stop_session_processes(record);
        stop_session_services(record).await;
        stop_secret_guard_socket(&record.id);
        Ok(())
    }
```

- [ ] **Step 5: Run tests and commit**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core backends`
Expected: PASS.

```bash
git add runtime-rs/crates/rig-runtime-core/src/backends
git commit -m "feat(runtime): backend park and archived resume"
```

---

### Task 5: Manifest resolution, archive, and recycle in the registry

**Files:**
- Modify: `runtime-rs/crates/rig-runtime-core/src/sessions.rs`
- Test: `runtime-rs/crates/rig-runtime-core/src/sessions.rs`

**Interfaces:**
- Consumes: `SessionLifecycle`, `Backend::park`.
- Produces: `read_lifecycle(home: &Path, defaults: LifecycleDefaults) -> SessionLifecycle`; `SessionRegistry::archive_session(&self, id: &str, now: &str) -> Result<bool, RigError>`; `SessionRegistry::recycle_session(&self, id: &str, now: &str) -> Result<bool, RigError>`; `SessionRegistry::lifecycle_defaults()`.

- [ ] **Step 1: Write the failing tests**

Add to `sessions.rs` tests:

```rust
    fn archived_record(store: &SessionStore, home: &str, keep: Vec<String>) {
        let mut record = store.get("s1").unwrap().unwrap();
        record.status = SessionStatus::Archived;
        record.fs = Some(crate::session_fs::SessionFs {
            home_dir: home.to_string(),
            workdir_host_path: format!("{home}/../workdir"),
            root_store_path: "/nix/store/x".into(),
        });
        record.lifecycle = Some(SessionLifecycle {
            idle_timeout_ms: 1,
            recycle_after_ms: 1,
            keep_paths: keep,
        });
        store.upsert(&record).unwrap();
    }

    #[test]
    fn read_lifecycle_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let lc = read_lifecycle(dir.path(), LifecycleDefaults { idle_timeout_ms: 5, recycle_after_ms: 7 });
        assert_eq!(lc.idle_timeout_ms, 5);
        assert_eq!(lc.recycle_after_ms, 7);
        assert!(lc.keep_paths.is_empty());
    }

    #[test]
    fn read_lifecycle_reads_runtime_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("runtime.json"),
            r#"{"path":"/p","lifecycle":{"idleTimeoutMs":11,"recycleAfterMs":22,"keepPaths":["a","b"]}}"#,
        )
        .unwrap();
        let lc = read_lifecycle(dir.path(), LifecycleDefaults { idle_timeout_ms: 5, recycle_after_ms: 7 });
        assert_eq!(lc.idle_timeout_ms, 11);
        assert_eq!(lc.recycle_after_ms, 22);
        assert_eq!(lc.keep_paths, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn normalize_keep_rejects_parent_escape() {
        assert_eq!(normalize_keep("~/.local/share/x"), ".local/share/x");
        assert_eq!(normalize_keep("/etc"), "etc");
        assert!(normalize_keep("../etc").is_none());
    }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core sessions::`
Expected: FAIL — functions missing.

- [ ] **Step 3: Add imports and defaults type**

At the top of `sessions.rs`, extend the session import:

```rust
use crate::session::{PendingTurn, SessionLifecycle, SessionRecord, SessionSpec, SessionStatus, SessionWork};
```

Add:

```rust
#[derive(Debug, Clone, Copy)]
pub struct LifecycleDefaults {
    pub idle_timeout_ms: u64,
    pub recycle_after_ms: u64,
}
```

Add a field `lifecycle_defaults: LifecycleDefaults` to `SessionRegistry` and accept it in `new`:

```rust
    pub fn new(
        data_dir: &Path,
        workspace_root: &Path,
        lifecycle_defaults: LifecycleDefaults,
    ) -> Result<Arc<Self>, RigError> {
```

and set `lifecycle_defaults` in the constructed struct.

- [ ] **Step 4: Implement manifest read and keep-path normalization**

Add free functions near `spec_from_record`:

```rust
pub fn read_lifecycle(home: &Path, defaults: LifecycleDefaults) -> SessionLifecycle {
    let mut lc = SessionLifecycle {
        idle_timeout_ms: defaults.idle_timeout_ms,
        recycle_after_ms: defaults.recycle_after_ms,
        keep_paths: Vec::new(),
    };
    let Ok(text) = std::fs::read_to_string(home.join("runtime.json")) else {
        return lc;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return lc;
    };
    let Some(lifecycle) = value.get("lifecycle") else {
        return lc;
    };
    if let Some(n) = lifecycle.get("idleTimeoutMs").and_then(Value::as_u64) {
        lc.idle_timeout_ms = n;
    }
    if let Some(n) = lifecycle.get("recycleAfterMs").and_then(Value::as_u64) {
        lc.recycle_after_ms = n;
    }
    if let Some(arr) = lifecycle.get("keepPaths").and_then(Value::as_array) {
        lc.keep_paths = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    }
    lc
}

/// Home-relative path for a keep entry, or `None` if it escapes `$HOME`.
pub fn normalize_keep(raw: &str) -> Option<String> {
    let trimmed = raw.strip_prefix("~/").unwrap_or_else(|| raw.strip_prefix('/').unwrap_or(raw));
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.split('/').any(|c| c == ".." || c == ".") {
        return None;
    }
    Some(trimmed.to_string())
}
```

In `run_create`, after `backend.create(&spec)` succeeds and before `self.db.upsert(&record)`, resolve the manifest:

```rust
            Ok(mut record) => {
                if let Some(fs) = &record.fs {
                    let lc = read_lifecycle(
                        Path::new(&fs.home_dir),
                        self.lifecycle_defaults,
                    );
                    record.lifecycle = Some(lc);
                }
                record.last_active_at = Some(now_rfc3339());
                if let Err(err) = self.db.upsert(&record) {
```

(replace the existing `Ok(record)` arm and its `let _ = ...upsert`; keep the rest). Add:

```rust
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
```

Also set `record.last_active_at` at the end of a turn: in `run_and_settle`, after `set_live_status(..., Idle)`, call a helper:

```rust
fn touch_last_active(db: &SessionStore, id: &str) {
    if let Ok(Some(mut record)) = db.get(id) {
        record.last_active_at = Some(now_rfc3339());
        let _ = db.upsert(&record);
    }
}
```

and invoke `touch_last_active(&status_db, &session_for_run.id);` right after the idle `set_live_status` inside the closure.

- [ ] **Step 5: Implement archive and recycle**

Add methods to `SessionRegistry`:

```rust
    /// Stop a due idle session's processes and park it as `archived`.
    pub async fn archive_session(&self, id: &str, now: &str) -> Result<bool, RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let Some(mut fresh) = self.db.get(id)? else {
            return Ok(false);
        };
        if fresh.status != SessionStatus::Idle {
            return Ok(false);
        }
        if let Some(backend) = self.backends.get(fresh.backend.as_str()) {
            backend.park(&mut fresh).await?;
        }
        fresh.status = SessionStatus::Archived;
        fresh.archived_at = Some(now.to_string());
        self.db.upsert(&fresh)?;
        Ok(true)
    }

    /// Preserve declared state, remove home + workdir, mark `recycled`.
    pub async fn recycle_session(&self, id: &str, now: &str) -> Result<bool, RigError> {
        let lock = self.runtime_lock(id);
        let _guard = lock.lock().await;
        let Some(mut fresh) = self.db.get(id)? else {
            return Ok(false);
        };
        if fresh.status != SessionStatus::Archived {
            return Ok(false);
        }
        self.preserve_state(&fresh)?;
        self.remove_session_dirs(&fresh);
        fresh.status = SessionStatus::Recycled;
        fresh.recycled_at = Some(now.to_string());
        self.db.upsert(&fresh)?;
        Ok(true)
    }

    fn preserve_state(&self, record: &SessionRecord) -> Result<(), RigError> {
        let Some(fs) = &record.fs else {
            return Ok(());
        };
        let home = Path::new(&fs.home_dir);
        let Some(session_dir) = home.parent() else {
            return Ok(());
        };
        let state_dir = session_dir.join("state");
        let mut keep: Vec<String> = record
            .lifecycle
            .as_ref()
            .map(|l| l.keep_paths.clone())
            .unwrap_or_default();
        keep.push("context.json".to_string());
        for raw in keep {
            let Some(rel) = normalize_keep(&raw) else {
                continue;
            };
            let src = home.join(&rel);
            if !src.exists() {
                continue;
            }
            let dst = state_dir.join(&rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
            }
            copy_tree(&src, &dst)?;
        }
        Ok(())
    }

    fn remove_session_dirs(&self, record: &SessionRecord) {
        let Some(fs) = &record.fs else {
            return;
        };
        let home = Path::new(&fs.home_dir);
        if let Some(session_dir) = home.parent() {
            for name in ["home", "workdir", "root-path", "meta.json", "secretGuard.sock"] {
                let path = session_dir.join(name);
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        if let Some(crate::schemas::WorkdirSpec::Persistent { name }) = &record.workdir {
            if name == &record.id {
                let _ = std::fs::remove_dir_all(self.data_dir.join("workdirs").join(name));
            }
        }
    }
```

Add the recursive copy helper:

```rust
fn copy_tree(src: &Path, dst: &Path) -> Result<(), RigError> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dst.display())))?;
        for entry in std::fs::read_dir(src)
            .map_err(|e| RigError::new(format!("cannot read {}: {e}", src.display())))?
            .flatten()
        {
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(src, dst)
            .map_err(|e| RigError::new(format!("cannot copy {}: {e}", src.display())))?;
    }
    Ok(())
}
```

- [ ] **Step 6: Update the `SessionRegistry::new` call site**

In `runtime-rs/crates/rig-runtime/src/main.rs`, pass defaults:

```rust
    let registry = match SessionRegistry::new(
        &config.data_dir,
        &workspace_root,
        rig_runtime_core::sessions::LifecycleDefaults {
            idle_timeout_ms: config.session_idle_timeout_ms,
            recycle_after_ms: config.session_recycle_after_ms,
        },
    ) {
```

- [ ] **Step 7: Run tests and commit**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core sessions::`
Expected: PASS.

```bash
git add runtime-rs/crates/rig-runtime-core/src/sessions.rs runtime-rs/crates/rig-runtime/src/main.rs
git commit -m "feat(runtime): read lifecycle manifest, archive and recycle sessions"
```

---

### Task 6: Reaper pass and background task

**Files:**
- Create: `runtime-rs/crates/rig-runtime-core/src/lifecycle.rs`
- Modify: `runtime-rs/crates/rig-runtime-core/src/lib.rs` (module declaration)
- Modify: `runtime-rs/crates/rig-runtime/src/main.rs` (spawn)
- Test: `runtime-rs/crates/rig-runtime-core/src/lifecycle.rs`

**Interfaces:**
- Consumes: `SessionRegistry::archive_session` / `recycle_session`, `LifecycleDefaults`.
- Produces: `LifecycleAction`, `due_actions(records, now, defaults) -> Vec<LifecycleAction>`, `SessionRegistry::run_lifecycle_pass(&self, now: DateTime<Utc>) -> LifecycleReport`.

- [ ] **Step 1: Write the failing test**

Create `lifecycle.rs`:

```rust
//! Idle → archived → recycled aging.

use chrono::{DateTime, Duration, Utc};

use crate::session::{SessionRecord, SessionStatus};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleAction {
    Archive(String),
    Recycle(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LifecycleReport {
    pub archived: usize,
    pub recycled: usize,
}

/// Pure selection of sessions due for a lifecycle transition at `now`.
pub fn due_actions(
    records: &[SessionRecord],
    now: DateTime<Utc>,
    idle_default_ms: u64,
    recycle_default_ms: u64,
) -> Vec<LifecycleAction> {
    let mut actions = Vec::new();
    for record in records {
        match record.status {
            SessionStatus::Idle => {
                let anchor = record
                    .last_active_at
                    .as_deref()
                    .and_then(parse_time)
                    .unwrap_or(now);
                let timeout = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.idle_timeout_ms)
                    .unwrap_or(idle_default_ms);
                if now - anchor >= Duration::milliseconds(timeout as i64) {
                    actions.push(LifecycleAction::Archive(record.id.clone()));
                }
            }
            SessionStatus::Archived => {
                let anchor = record
                    .archived_at
                    .as_deref()
                    .and_then(parse_time)
                    .unwrap_or(now);
                let after = record
                    .lifecycle
                    .as_ref()
                    .map(|l| l.recycle_after_ms)
                    .unwrap_or(recycle_default_ms);
                if now - anchor >= Duration::milliseconds(after as i64) {
                    actions.push(LifecycleAction::Recycle(record.id.clone()));
                }
            }
            _ => {}
        }
    }
    actions
}

pub fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionLifecycle;

    fn record(status: SessionStatus, last: Option<&str>, archived: Option<&str>) -> SessionRecord {
        SessionRecord {
            id: "s1".into(),
            status,
            last_active_at: last.map(str::to_string),
            archived_at: archived.map(str::to_string),
            lifecycle: Some(SessionLifecycle {
                idle_timeout_ms: 900000,
                recycle_after_ms: 82800000,
                keep_paths: vec![],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn idle_within_timeout_is_not_due() {
        let now = parse_time("2026-10-05T00:10:00.000Z").unwrap();
        let records = vec![record(SessionStatus::Idle, Some("2026-10-05T00:00:00.000Z"), None)];
        assert!(due_actions(&records, now, 900000, 82800000).is_empty());
    }

    #[test]
    fn idle_past_timeout_archives() {
        let now = parse_time("2026-10-05T00:16:00.000Z").unwrap();
        let records = vec![record(SessionStatus::Idle, Some("2026-10-05T00:00:00.000Z"), None)];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000),
            vec![LifecycleAction::Archive("s1".into())]
        );
    }

    #[test]
    fn archived_past_recycle_after_recycles() {
        let now = parse_time("2026-10-06T00:00:00.000Z").unwrap();
        let records = vec![record(SessionStatus::Archived, None, Some("2026-10-05T00:00:00.000Z"))];
        assert_eq!(
            due_actions(&records, now, 900000, 82800000),
            vec![LifecycleAction::Recycle("s1".into())]
        );
    }

    #[test]
    fn running_and_recycled_are_ignored() {
        let now = parse_time("2026-10-06T00:00:00.000Z").unwrap();
        let records = vec![
            record(SessionStatus::Running, Some("2020-01-01T00:00:00.000Z"), None),
            record(SessionStatus::Recycled, None, Some("2020-01-01T00:00:00.000Z")),
        ];
        assert!(due_actions(&records, now, 900000, 82800000).is_empty());
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core lifecycle::`
Expected: FAIL — module not declared.

- [ ] **Step 3: Declare the module and wire the pass**

In `runtime-rs/crates/rig-runtime-core/src/lib.rs`, add `pub mod lifecycle;`.

In `sessions.rs`, add:

```rust
    /// One reaper pass: archive then recycle everything due at `now`.
    pub async fn run_lifecycle_pass(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<crate::lifecycle::LifecycleReport, RigError> {
        let records = self.db.list()?;
        let actions = crate::lifecycle::due_actions(
            &records,
            now,
            self.lifecycle_defaults.idle_timeout_ms,
            self.lifecycle_defaults.recycle_after_ms,
        );
        let mut report = crate::lifecycle::LifecycleReport::default();
        for action in actions {
            match action {
                crate::lifecycle::LifecycleAction::Archive(id) => {
                    if self.archive_session(&id, &now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)).await? {
                        report.archived += 1;
                    }
                }
                crate::lifecycle::LifecycleAction::Recycle(id) => {
                    if self.recycle_session(&id, &now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)).await? {
                        report.recycled += 1;
                    }
                }
            }
        }
        Ok(report)
    }
```

- [ ] **Step 4: Spawn the reaper with a concurrency cap**

In `runtime-rs/crates/rig-runtime/src/main.rs`, after the recovery spawn:

```rust
    let reaper = registry.clone();
    let tick = config.lifecycle_tick_ms;
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(tick.max(1000)));
        loop {
            interval.tick().await;
            match reaper.run_lifecycle_pass(chrono::Utc::now()).await {
                Ok(report) if report.archived > 0 || report.recycled > 0 => {
                    tracing::info!(
                        "lifecycle pass: archived={} recycled={}",
                        report.archived,
                        report.recycled
                    );
                }
                Ok(_) => {}
                Err(err) => tracing::warn!("lifecycle pass failed: {}", err.message),
            }
        }
    });
```

The concurrency cap of `gc_max_concurrency` is applied in Task 8 when the pass also runs GC; archive/recycle are already serialized by per-session runtime locks. Add `RIG_GC_MAX_CONCURRENCY` to the reaper in Task 8.

`main.rs` needs the `chrono` dependency; add `chrono = "0.4"` to `runtime-rs/crates/rig-runtime/Cargo.toml` if not present, matching `rig-runtime-core`.

- [ ] **Step 5: Run tests and commit**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core lifecycle::`
Expected: PASS.

```bash
git add runtime-rs/crates/rig-runtime-core/src/lifecycle.rs runtime-rs/crates/rig-runtime-core/src/lib.rs runtime-rs/crates/rig-runtime-core/src/sessions.rs runtime-rs/crates/rig-runtime/src/main.rs runtime-rs/crates/rig-runtime/Cargo.toml
git commit -m "feat(runtime): lifecycle reaper pass on a one-minute tick"
```

---

### Task 7: List filters, prompt acceptance, website archived view

**Files:**
- Modify: `runtime-rs/crates/rig-runtime-core/src/triggers/prompt.rs`
- Modify: `runtime-rs/crates/rig-runtime/src/main.rs`
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs`

**Interfaces:**
- Produces: `GET /v1/sessions?include=archived|recycled|all`; archived accepted by `/acp` prompt; `GET /?archived=1`.

- [ ] **Step 1: Write the failing test**

In `triggers/prompt.rs`, add:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_is_live_for_triggers() {
        assert!(live_status(SessionStatus::Archived));
        assert!(!is_dead(&SessionRecord {
            status: SessionStatus::Archived,
            ..Default::default()
        }));
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core triggers::prompt`
Expected: FAIL.

- [ ] **Step 3: Accept archived in triggers and prompt guards**

In `prompt.rs`, add `SessionStatus::Archived` to `live_status`. In `settle_trigger_session`, change the resume check to `session.status.is_resumable() || session.status == SessionStatus::Suspended`:

```rust
    if session.status.is_resumable() || session.status == SessionStatus::Suspended {
        if let Ok(resumed) = registry.resume(&session.id).await {
            session = resumed;
        }
    }
```

In `main.rs`, update the `acp_request` status guard (around line 425) to accept `SessionStatus::Archived` alongside `Running | Idle`.

- [ ] **Step 4: Add the `include` filter to list**

In `main.rs`, change `list_sessions`:

```rust
async fn list_sessions(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let include = params.get("include").map(String::as_str).unwrap_or("");
    match state.registry.list() {
        Ok(sessions) => {
            let sessions: Vec<_> = sessions
                .into_iter()
                .filter(|s| match include {
                    "all" => true,
                    "archived" => s.status != SessionStatus::Recycled,
                    "recycled" => s.status == SessionStatus::Recycled,
                    _ => !matches!(s.status, SessionStatus::Archived | SessionStatus::Recycled),
                })
                .collect();
            Json(json!({ "sessions": sessions })).into_response()
        }
        Err(err) => internal(err),
    }
}
```

- [ ] **Step 5: Add `?archived=1` to the website**

In `web.rs`, change `summary` to accept a query extractor and include archived when set:

```rust
async fn summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let show_archived = params.get("archived").is_some_and(|v| v == "1" || v == "true");
    let sessions: Vec<SessionRecord> = state
        .registry
        .list()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| match s.status {
            SessionStatus::Running | SessionStatus::Idle | SessionStatus::Creating => true,
            SessionStatus::Archived => show_archived,
            _ => false,
        })
        .collect();
```

Add a link in the rendered summary page to `?archived=1` when not set and `?` when set. Find `render_summary_page` and add an anchor:

```rust
<a class="chip" href="{?archived=1/}">Show archived</a>
```

using the existing page's formatting style (mirror how other links are built).

- [ ] **Step 6: Run tests and commit**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core triggers::prompt`
Expected: PASS. Then `cargo build --manifest-path runtime-rs/Cargo.toml`.

```bash
git add runtime-rs/crates/rig-runtime-core/src/triggers/prompt.rs runtime-rs/crates/rig-runtime/src/main.rs runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "feat(runtime): archived sessions in list filters, triggers, website"
```

---

### Task 8: Garbage collection pass and `POST /v1/gc`

**Files:**
- Create: `runtime-rs/crates/rig-runtime-core/src/gc.rs`
- Modify: `runtime-rs/crates/rig-runtime-core/src/lib.rs`
- Modify: `runtime-rs/crates/rig-runtime/src/main.rs`
- Test: `runtime-rs/crates/rig-runtime-core/src/gc.rs`

**Interfaces:**
- Consumes: `SessionRegistry`, `RuntimeConfig::{gc_grace_ms, recycle_retention_ms, gc_max_concurrency}`.
- Produces: `GcReport`, `stale_entries(entries, now, grace) -> Vec<String>`, `SessionRegistry::gc_pass(&self, grace: Duration, retention: Duration) -> GcReport`.

- [ ] **Step 1: Write the failing test**

Create `gc.rs`:

```rust
//! Orphan session / workdir / store cleanup by timestamp.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    pub sessions: usize,
    pub workdirs: usize,
    pub store_paths: usize,
    pub recycled: usize,
}

/// Names from `(name, mtime)` whose mtime is older than `grace`.
pub fn stale_entries(
    entries: &[(String, SystemTime)],
    now: SystemTime,
    grace: Duration,
) -> Vec<String> {
    entries
        .iter()
        .filter(|(_, mtime)| {
            now.duration_since(*mtime)
                .map(|age| age >= grace)
                .unwrap_or(false)
        })
        .map(|(name, _)| name.clone())
        .collect()
}

pub fn mtime(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

pub fn list_dir(path: &std::path::Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_entries_respects_grace() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let entries = vec![
            ("old".to_string(), now - Duration::from_secs(7200)),
            ("new".to_string(), now - Duration::from_secs(60)),
        ];
        assert_eq!(
            stale_entries(&entries, now, Duration::from_secs(3600)),
            vec!["old".to_string()]
        );
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core gc::`
Expected: FAIL — module not declared.

- [ ] **Step 3: Declare the module and implement the pass**

Add `pub mod gc;` to `lib.rs`.

Add `gc_pass` to `SessionRegistry`:

```rust
    /// Remove orphan session dirs, unreferenced workdirs, unreferenced store
    /// paths older than `grace`, and expired recycled state when `retention`
    /// is non-zero.
    pub fn gc_pass(
        &self,
        grace: std::time::Duration,
        retention: std::time::Duration,
    ) -> crate::gc::GcReport {
        use crate::gc::{list_dir, mtime, stale_entries, GcReport};
        let now = std::time::SystemTime::now();
        let records = self.db.list().unwrap_or_default();
        let known: std::collections::HashSet<String> =
            records.iter().map(|r| r.id.clone()).collect();
        let referenced_store: std::collections::HashSet<String> = records
            .iter()
            .filter_map(|r| r.fs.as_ref().map(|fs| fs.root_store_path.clone()))
            .collect();
        let referenced_workdirs: std::collections::HashSet<String> = records
            .iter()
            .filter_map(|r| r.fs.as_ref().map(|fs| fs.workdir_host_path.clone()))
            .collect();
        let mut report = GcReport::default();

        let sessions_dir = self.data_dir.join("sessions");
        let session_entries: Vec<(String, std::time::SystemTime)> = list_dir(&sessions_dir)
            .into_iter()
            .filter(|(name, path)| path.is_dir() && !known.contains(name))
            .filter_map(|(name, path)| mtime(&path).map(|m| (name, m)))
            .collect();
        for name in stale_entries(&session_entries, now, grace) {
            if std::fs::remove_dir_all(sessions_dir.join(&name)).is_ok() {
                report.sessions += 1;
            }
        }

        let workdirs_dir = self.data_dir.join("workdirs");
        let workdir_entries: Vec<(String, std::time::SystemTime)> = list_dir(&workdirs_dir)
            .into_iter()
            .filter(|(name, path)| {
                let host = path.to_string_lossy().to_string();
                path.is_dir() && !referenced_workdirs.contains(&host) && !known.contains(name)
            })
            .filter_map(|(name, path)| mtime(&path).map(|m| (name, m)))
            .collect();
        for name in stale_entries(&workdir_entries, now, grace) {
            if std::fs::remove_dir_all(workdirs_dir.join(&name)).is_ok() {
                report.workdirs += 1;
            }
        }

        let store_dir = self.data_dir.join("store/nix/store");
        let store_entries: Vec<(String, std::time::SystemTime)> = list_dir(&store_dir)
            .into_iter()
            .filter(|(name, _)| !referenced_store.iter().any(|p| p.ends_with(name)))
            .filter_map(|(name, path)| mtime(&path).map(|m| (name, m)))
            .collect();
        for name in stale_entries(&store_entries, now, grace) {
            rig_core::registry::local_images::remove_store_path(&store_dir.join(&name));
            report.store_paths += 1;
        }

        if !retention.is_zero() {
            let old: Vec<String> = records
                .iter()
                .filter(|r| r.status == SessionStatus::Recycled)
                .filter(|r| {
                    r.recycled_at
                        .as_deref()
                        .and_then(crate::lifecycle::parse_time)
                        .map(|t| {
                            let age = now.duration_since(
                                std::time::SystemTime::UNIX_EPOCH
                                    + std::time::Duration::from_millis(t.timestamp_millis().max(0) as u64),
                            );
                            age.map(|a| a >= retention).unwrap_or(false)
                        })
                        .unwrap_or(false)
                })
                .map(|r| r.id.clone())
                .collect();
            for id in old {
                let state = sessions_dir.join(&id).join("state");
                let _ = std::fs::remove_dir_all(&state);
                let _ = self.db.delete(&id);
                report.recycled += 1;
            }
        }
        report
    }
```

`SessionRegistry.data_dir` is currently marked `#[allow(dead_code)]`; remove that attribute since `gc_pass` uses it. The store-path reference check is deliberately a filename-suffix match; the image index is not consulted because pulled images are re-pullable and the grace window protects an in-flight realize.

- [ ] **Step 4: Add the endpoint and run GC in the reaper**

In `main.rs`, register the route inside the bearer-protected `api` router:

```rust
        .route("/gc", post(run_gc))
```

Add the handler:

```rust
async fn run_gc(State(state): State<AppState>) -> Response {
    let registry = state.registry.clone();
    let grace = std::time::Duration::from_millis(state.gc_grace_ms);
    let retention = std::time::Duration::from_millis(state.recycle_retention_ms);
    match tokio::task::spawn_blocking(move || registry.gc_pass(grace, retention)).await {
        Ok(report) => Json(json!(report)).into_response(),
        Err(err) => internal(RigError::new(format!("gc task failed: {err}"))),
    }
}
```

Add `gc_grace_ms`, `recycle_retention_ms`, and `gc_max_concurrency` to `AppState`, set from `config` where `AppState` is built. In the reaper loop from Task 6, run GC after the lifecycle pass, bounded by a semaphore created once:

```rust
        let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(
            config.gc_max_concurrency.max(1),
        ));
```

Move this before the spawn and clone into it; inside the loop:

```rust
            let permit = permits.clone().acquire_owned().await;
            let registry = reaper.clone();
            let grace = std::time::Duration::from_millis(gc_grace_ms);
            let retention = std::time::Duration::from_millis(recycle_retention_ms);
            tokio::spawn(async move {
                let _permit = permit;
                let _ = tokio::task::spawn_blocking(move || registry.gc_pass(grace, retention)).await;
            });
```

- [ ] **Step 5: Run tests and commit**

Run: `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime-core gc::` then `cargo build --manifest-path runtime-rs/Cargo.toml`.
Expected: PASS.

```bash
git add runtime-rs/crates/rig-runtime-core/src/gc.rs runtime-rs/crates/rig-runtime-core/src/lib.rs runtime-rs/crates/rig-runtime-core/src/sessions.rs runtime-rs/crates/rig-runtime/src/main.rs
git commit -m "feat(runtime): timestamp GC pass and POST /v1/gc"
```

---

### Task 9: CLI `rig session list` filters and `rig runtime gc`

**Files:**
- Modify: `rig-cli/src/cli/args.rs`
- Modify: `rig-cli/src/cli/commands/session.rs`
- Modify: `rig-cli/src/cli/commands/runtime.rs`
- Modify: `rig-cli/src/runtime/client.rs`
- Test: `rig-cli` unit tests

**Interfaces:**
- Consumes: `POST /v1/gc`, `GET /v1/sessions?include=`.
- Produces: `SessionCmd::List { archived: bool, all: bool }`; `RuntimeCmd::Gc`; `RuntimeClient::list_include(&self, include: Option<&str>)`, `RuntimeClient::gc(&self) -> Result<serde_json::Value, RigError>`.

- [ ] **Step 1: Write the failing test**

Add to `rig-cli/src/runtime/client.rs` tests (or `#[cfg(test)]` at the bottom):

```rust
    #[test]
    fn include_query_params() {
        assert_eq!(include_query(None), "");
        assert_eq!(include_query(Some("all")), "?include=all");
    }
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --manifest-path rig-cli/Cargo.toml runtime::client`
Expected: FAIL.

- [ ] **Step 3: Add client methods**

In `client.rs`:

```rust
pub fn include_query(include: Option<&str>) -> String {
    match include {
        Some(value) if !value.is_empty() => format!("?include={value}"),
        _ => String::new(),
    }
}
```

Change `list` to delegate:

```rust
    pub async fn list(&self) -> Result<Vec<RuntimeSession>, RigError> {
        self.list_include(None).await
    }

    pub async fn list_include(&self, include: Option<&str>) -> Result<Vec<RuntimeSession>, RigError> {
        let path = format!("/v1/sessions{}", include_query(include));
        let response = self
            .authed(reqwest::Method::GET, &path)
            .send()
            .await
            .map_err(connect_error)?;
        // ... existing status/body handling unchanged ...
    }

    pub async fn gc(&self) -> Result<serde_json::Value, RigError> {
        let response = self
            .authed(reqwest::Method::POST, "/v1/gc")
            .send()
            .await
            .map_err(connect_error)?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(RigError::new(format!("gc failed: {status} {body}")));
        }
        response
            .json::<serde_json::Value>()
            .await
            .map_err(|e| RigError::new(format!("invalid gc response: {e}")))
    }
```

- [ ] **Step 4: Add CLI flags and dispatch**

In `args.rs`:

```rust
    /// List sessions.
    List {
        #[arg(long)]
        archived: bool,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
```

and under `RuntimeCmd`:

```rust
    /// Run garbage collection now.
    Gc,
```

In `commands/session.rs`, change `list` signature to `fn list(out: &Output, runtime: Option<&str>, include: Option<&str>) -> i32` and call `client.list_include(include)`. Update the dispatch (around lines 86-119) to pass:

```rust
        SessionCmd::List { archived, all, runtime } => {
            let include = if all { Some("all") } else if archived { Some("archived") } else { None };
            list(out, runtime.as_deref(), include)
        }
```

In `commands/runtime.rs`, add a `Gc` arm that resolves the current runtime (reuse the same client construction `runtime login/status` use) and prints the JSON report on success, `0`; on error `out.error` and `1`.

- [ ] **Step 5: Run tests and commit**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: PASS.

```bash
git add rig-cli/src/cli/args.rs rig-cli/src/cli/commands/session.rs rig-cli/src/cli/commands/runtime.rs rig-cli/src/runtime/client.rs
git commit -m "feat(cli): session list filters and rig runtime gc"
```

---

## Self-Review

**Spec coverage:** statuses (Task 2), timestamps/anchors (Tasks 2, 5), agent/layer config + manifest (Task 1), runtime env defaults (Task 3), reaper tick + concurrency (Tasks 6, 8), backend park/resume (Task 4), keep-path preservation + trim (Task 5), re-trigger (Task 7), list/API/CLI/website (Tasks 7, 9), GC + `rig runtime gc` (Tasks 8, 9), tiered retention (Task 8). All spec sections map to a task.

**Placeholder scan:** no `TODO`/`TBD`; every code step carries real code. The two prose steps that say "mirror how other links are built" (Task 7) and "reuse the same client construction" (Task 9) point at concrete existing code in the named file rather than inventing an unverified API.

**Type consistency:** `SessionLifecycle` fields (`idle_timeout_ms`, `recycle_after_ms`, `keep_paths`) are used identically in Tasks 2, 5, 6, 8. `LifecycleDefaults` fields match the `RuntimeConfig` fields passed in Task 5. `due_actions` takes two `u64` defaults (matching `LifecycleDefaults`), not a struct, to stay pure. `GcReport` fields (`sessions`, `workdirs`, `store_paths`, `recycled`) are returned by `gc_pass` and rendered as JSON in Task 8.
