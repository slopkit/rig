# Rust rig CLI — Phase 1 (Runtime) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement `rig runtime start|restart|stop|status|login|switch|list` in Rust: endpoint resolution, an HTTPS client with a `/healthz` probe, dev TLS cert generation, the saved-runtimes book, runtime-binary acquisition, and a supervisor that spawns/recycles the TypeScript runtime.

**Architecture:** Add async only where needed: a current-thread tokio runtime built on demand by `core::async_rt::block_on`, `reqwest` (rustls) for HTTP. `core/` gains XDG/env path resolution. `runtime/` gains `endpoint` (connection resolution), `client` (healthz), `certs` (rcgen), `book` (runtimes.json), `pick` (interactive switch), `binary` (runtime artifact acquisition), and `supervisor` (spawn/health/recycle). `main` stays synchronous; each command that needs HTTP calls `block_on`.

**Tech Stack:** Rust stable (edition 2021), tokio (current-thread), reqwest 0.12 (rustls-tls, no OpenSSL), rcgen 0.13, crossterm 0.28, sha2 0.10 + hex 0.4, clap 4, serde/serde_json.

**Spec:** `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md` (§6 runtime integration, §7 shared state, §10 phase 1).

## Global Constraints

- **One crate:** `rig-cli/`. Do not touch the existing `rig/` Bun tree or `runtime/`.
- **Rust stable, edition 2021. `main` stays synchronous.** Build a tokio current-thread runtime inside `block_on` only for commands that need it.
- **No OpenSSL.** `reqwest` must use `default-features = false, features = ["rustls-tls", "json"]`.
- **Nix is only reached by shelling out** (not this phase); never parse `default.nix`.
- **Runtime-consumed contracts are unchanged:** `$XDG_CONFIG_HOME/rig` (`RIG_CONFIG_DIR`), `certs/`, `runtimes.json`, `runtime.json`, `runtime.pid`, `runtime.log`; `$XDG_DATA_HOME/rig` (`RIG_DATA_DIR`); `RIG_CACHE_DIR`; `RIG_RUNTIME_URL/TOKEN/INSECURE_TLS` and `KIT_*` aliases.
- **Version recycle contract:** `GET /healthz` returns `{ ok, service, version }`; a background runtime is recycled when `version` ≠ the CLI's baked `RIG_RUNTIME_VERSION` (`runtime/package.json`). Bump `runtime/package.json` version to invalidate.
- **Runtime stays TypeScript.** Spawn `bun run runtime/src/server.ts` in a checkout, else a downloaded `rig-runtime-<target>` binary. The supervisor execs a runtime launcher only; it never imports runtime code.
- **Output:** global `--json` emits machine JSON; human output matches the current shape; errors `error: …` exit 1; usage errors exit 2. `#![allow(dead_code)]` stays for now.
- **This plan continues on branch `rig-rust-rewrite`** at `.worktrees/rig-rust-rewrite`. Phase 0 is complete.
- Environment note: host rustup `rustc`/`cargo-fmt` shims are broken; prepend `$HOME/.rustup/toolchains/stable-*/bin` to `PATH`.

---

### Task 1: XDG/env path resolution (`core`)

**Files:**
- Create: `rig-cli/src/core/env.rs`
- Create: `rig-cli/src/core/paths.rs`
- Modify: `rig-cli/src/core/mod.rs`
- Test: inline `#[cfg(test)]` modules

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `core::env::env_first(keys: &[&str]) -> Option<String>`
  - `core::paths::{config_dir, data_dir, cache_dir, cert_dir, runtime_connect_path, runtimes_path, runtime_pid_path, runtime_log_path, runtime_bin_cache_dir}`
  - `core::paths::Paths` struct with explicit base dirs, plus `Paths::from_env()` and `Paths::with_home(config, data, cache)` for tests.

- [ ] **Step 1: Write the failing tests**

`rig-cli/src/core/paths.rs` (test module first; production types added in Step 3):

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_paths_from_explicit_bases() {
        let p = Paths::with_home("/cfg", "/data", "/cache");
        assert_eq!(p.cert_dir(), std::path::Path::new("/cfg/certs"));
        assert_eq!(p.runtimes_path(), std::path::Path::new("/cfg/runtimes.json"));
        assert_eq!(p.runtime_connect_path(), std::path::Path::new("/cfg/runtime.json"));
        assert_eq!(p.runtime_pid_path(), std::path::Path::new("/cfg/runtime.pid"));
        assert_eq!(p.runtime_log_path(), std::path::Path::new("/cfg/runtime.log"));
        assert_eq!(
            p.runtime_bin_cache_dir("1.2.3"),
            std::path::Path::new("/cache/runtime/1.2.3")
        );
    }
}
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml paths::tests`
Expected: FAIL to compile — `cannot find type Paths`.

- [ ] **Step 3: Implement `Paths` and helpers**

`rig-cli/src/core/env.rs`:

```rust
//! Environment lookup helpers shared across the crate.

/// Return the first key that is set to a non-empty value.
pub fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}
```

`rig-cli/src/core/paths.rs`:

```rust
use std::path::{Path, PathBuf};

use super::env::env_first;

#[derive(Debug, Clone)]
pub struct Paths {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    /// Resolved once from `RIG_RUNTIME_CONNECT` in `from_env`; `None` for `with_home`.
    connect_override: Option<PathBuf>,
}

fn home() -> PathBuf {
    env_first(&["HOME"]).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(env: &str, fallback: &str) -> PathBuf {
    env_first(&[env])
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(fallback))
}

impl Paths {
    pub fn with_home(config: impl Into<PathBuf>, data: impl Into<PathBuf>, cache: impl Into<PathBuf>) -> Self {
        Self {
            config: config.into(),
            data: data.into(),
            cache: cache.into(),
            connect_override: None,
        }
    }

    pub fn from_env() -> Self {
        let config = env_first(&["RIG_CONFIG_DIR", "KIT_CONFIG_DIR"])
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg("XDG_CONFIG_HOME", ".config").join("rig"));
        let data = env_first(&["RIG_DATA_DIR", "KIT_DATA_DIR"])
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg("XDG_DATA_HOME", ".local/share").join("rig"));
        let cache = env_first(&["RIG_CACHE_DIR", "KIT_CACHE_DIR"])
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache").join("rig"));
        let connect_override = env_first(&["RIG_RUNTIME_CONNECT", "KIT_RUNTIME_CONNECT"])
            .map(PathBuf::from);
        Self { config, data, cache, connect_override }
    }

    pub fn config_dir(&self) -> &Path { &self.config }
    pub fn data_dir(&self) -> &Path { &self.data }
    pub fn cache_dir(&self) -> &Path { &self.cache }
    pub fn cert_dir(&self) -> PathBuf { self.config.join("certs") }
    pub fn runtimes_path(&self) -> PathBuf { self.config.join("runtimes.json") }
    pub fn runtime_connect_path(&self) -> PathBuf {
        self.connect_override
            .clone()
            .unwrap_or_else(|| self.config.join("runtime.json"))
    }
    pub fn runtime_pid_path(&self) -> PathBuf { self.config.join("runtime.pid") }
    pub fn runtime_log_path(&self) -> PathBuf { self.config.join("runtime.log") }
    pub fn runtime_bin_cache_dir(&self, version: &str) -> PathBuf {
        self.cache.join("runtime").join(version)
    }
}

/// Process-wide paths resolved from the environment. Later phases read this.
pub fn paths() -> Paths { Paths::from_env() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_paths_from_explicit_bases() {
        let p = Paths::with_home("/cfg", "/data", "/cache");
        assert_eq!(p.cert_dir(), std::path::Path::new("/cfg/certs"));
        assert_eq!(p.runtimes_path(), std::path::Path::new("/cfg/runtimes.json"));
        assert_eq!(p.runtime_connect_path(), std::path::Path::new("/cfg/runtime.json"));
        assert_eq!(p.runtime_pid_path(), std::path::Path::new("/cfg/runtime.pid"));
        assert_eq!(p.runtime_log_path(), std::path::Path::new("/cfg/runtime.log"));
        assert_eq!(
            p.runtime_bin_cache_dir("1.2.3"),
            std::path::Path::new("/cache/runtime/1.2.3")
        );
    }
}
```

`rig-cli/src/core/mod.rs`:

```rust
pub mod env;
pub mod error;
pub mod output;
pub mod paths;
pub mod version;
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path rig-cli/Cargo.toml paths::tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add rig-cli/src/core
git commit -m "feat(rig-cli): add XDG/env path resolution"
```

---

### Task 2: Runtime endpoint resolution

**Files:**
- Modify: `rig-cli/Cargo.toml`
- Create: `rig-cli/src/runtime/mod.rs`
- Create: `rig-cli/src/runtime/endpoint.rs`
- Create: `rig-cli/src/runtime/connect.rs`
- Create: `rig-cli/src/runtime/book.rs`
- Modify: `rig-cli/src/main.rs` (add `mod runtime;`)
- Test: inline `#[cfg(test)]`

**Interfaces:**
- Consumes: `core::paths`, `core::env`.
- Produces:
  - `runtime::endpoint::RuntimeEndpoint { base_url: String, token: String, insecure_tls: bool }`
  - `runtime::endpoint::is_local_url(&str) -> bool`
  - `runtime::endpoint::resolve(&Paths) -> RuntimeEndpoint` (env precedence: `RIG_RUNTIME_URL` → runtimes.json `current` → `runtime.json` → `https://127.0.0.1:7443`, token likewise → `dev`; insecure TLS when explicit or localhost, unless explicitly off). Pure decision logic lives in a private `resolution(&ResolveInputs, default_url)`.

- [ ] **Step 1: Add the `url` dependency**

`rig-cli/Cargo.toml` — add under `[dependencies]`:

```toml
url = "2"
```

- [ ] **Step 2: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_localhost_hosts() {
        assert!(is_local_url("https://127.0.0.1:7443"));
        assert!(is_local_url("https://localhost:7443"));
        assert!(is_local_url("https://[::1]:7443"));
        assert!(!is_local_url("https://rig-runtime.slopkit.dev"));
        // Unparseable URLs are treated as local, matching the TypeScript fallback.
        assert!(is_local_url("not a url"));
    }
}
```

- [ ] **Step 3: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml endpoint::tests`
Expected: FAIL to compile.

- [ ] **Step 4: Implement endpoint resolution**

`rig-cli/src/runtime/endpoint.rs`:

```rust
use crate::core::env::env_first;
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEndpoint {
    pub base_url: String,
    pub token: String,
    pub insecure_tls: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ResolveInputs {
    pub url_env: Option<String>,
    pub token_env: Option<String>,
    pub insecure_env: Option<String>,
    pub saved: Option<(String, String)>, // (url, token) from the current book entry
    pub connect: Option<(String, String, Option<bool>)>, // (url, token, insecure)
}

pub fn is_local_url(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(parsed) => match parsed.host() {
            Some(url::Host::Domain(domain)) => domain == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => true,
        },
        // Match the TypeScript fallback: an unparseable URL is treated as local.
        Err(_) => true,
    }
}

fn resolution(inputs: &ResolveInputs, default_url: &str) -> RuntimeEndpoint {
    let base_url = inputs
        .url_env
        .clone()
        .or_else(|| inputs.saved.as_ref().map(|(u, _)| u.clone()))
        .or_else(|| inputs.connect.as_ref().map(|(u, _, _)| u.clone()))
        .unwrap_or_else(|| default_url.to_string());
    let token = inputs
        .token_env
        .clone()
        .or_else(|| inputs.saved.as_ref().map(|(_, t)| t.clone()))
        .or_else(|| inputs.connect.as_ref().map(|(_, t, _)| t.clone()))
        .unwrap_or_else(|| "dev".to_string());

    let flag = inputs.insecure_env.as_deref();
    let insecure_off = matches!(flag, Some("0") | Some("false"));
    let insecure_explicit = matches!(flag, Some("1") | Some("true"))
        || inputs.connect.as_ref().and_then(|(_, _, i)| *i).unwrap_or(false);
    let insecure_tls = !insecure_off && (insecure_explicit || is_local_url(&base_url));
    RuntimeEndpoint { base_url, token, insecure_tls }
}

pub fn resolve(paths: &Paths) -> RuntimeEndpoint {
    let book = crate::runtime::book::load(paths);
    let saved = crate::runtime::book::current(&book).map(|entry| (entry.url, entry.token));
    let connect = crate::runtime::connect::read(paths)
        .map(|c| (c.url, c.token, c.insecure_tls));
    let inputs = ResolveInputs {
        url_env: env_first(&["RIG_RUNTIME_URL", "KIT_RUNTIME_URL"]),
        token_env: env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]),
        insecure_env: env_first(&["RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS"]),
        saved,
        connect,
    };
    resolution(&inputs, "https://127.0.0.1:7443")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_localhost_hosts() {
        assert!(is_local_url("https://127.0.0.1:7443"));
        assert!(is_local_url("https://localhost:7443"));
        assert!(is_local_url("https://[::1]:7443"));
        assert!(!is_local_url("https://rig-runtime.slopkit.dev"));
        // Unparseable URLs are treated as local, matching the TypeScript fallback.
        assert!(is_local_url("not a url"));
    }

    #[test]
    fn env_url_wins_and_localhost_is_insecure() {
        let inputs = ResolveInputs {
            url_env: Some("https://example.test".into()),
            ..Default::default()
        };
        let ep = resolution(&inputs, "https://127.0.0.1:7443");
        assert_eq!(ep.base_url, "https://example.test");
        assert_eq!(ep.token, "dev");
        assert!(!ep.insecure_tls);
    }

    #[test]
    fn insecure_env_off_disables_local_insecure() {
        let inputs = ResolveInputs {
            insecure_env: Some("false".into()),
            ..Default::default()
        };
        assert!(!resolution(&inputs, "https://127.0.0.1:7443").insecure_tls);
    }
}
```

This task also needs `runtime/connect.rs` and `runtime/book.rs` to exist. To keep Task 2 compile-clean and ordered, Task 2 introduces **minimal stubs** for `connect::read` (returns `Option<RuntimeConnectFile>`) and `book::{load, current}` that Task 5 replaces with the full implementation. Define them here so later tasks build on stable names.

`rig-cli/src/runtime/mod.rs`:

```rust
pub mod book;
pub mod connect;
pub mod endpoint;
```

`rig-cli/src/runtime/connect.rs`:

```rust
use serde::{Deserialize, Serialize};

use crate::core::paths::Paths;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConnectFile {
    pub url: String,
    pub token: String,
    #[serde(default, rename = "insecureTls")]
    pub insecure_tls: Option<bool>,
    #[serde(default)]
    pub port: Option<u16>,
}

pub fn read(paths: &Paths) -> Option<RuntimeConnectFile> {
    let text = std::fs::read_to_string(paths.runtime_connect_path()).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write(paths: &Paths, connect: &RuntimeConnectFile) -> std::io::Result<()> {
    let path = paths.runtime_connect_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(connect).expect("serialize connect file");
    std::fs::write(path, format!("{text}\n"))
}
```
(Note: `serde` must gain the `derive` feature — already enabled in Phase 0. `Path` import unused; drop it.)

`rig-cli/src/runtime/book.rs` (minimal stub for Task 2; full in Task 5):

```rust
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRuntime {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeBook {
    pub current: Option<String>,
    pub runtimes: Vec<SavedRuntime>,
}

pub fn load(_paths: &Paths) -> RuntimeBook { RuntimeBook::default() }
pub fn current(book: &RuntimeBook) -> Option<SavedRuntime> {
    book.runtimes.iter().find(|e| Some(&e.name) == book.current.as_ref()).cloned()
}
```

`rig-cli/src/main.rs`: add `mod runtime;` beside `mod cli; mod core;`.

- [ ] **Step 5: Run tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml endpoint::tests`
Expected: PASS (3 tests).

- [ ] **Step 6: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): add runtime endpoint resolution"
```

---

### Task 3: HTTP client, `healthz`, and `rig runtime status`

**Files:**
- Modify: `rig-cli/Cargo.toml`
- Create: `rig-cli/src/core/async_rt.rs`
- Create: `rig-cli/src/runtime/client.rs`
- Modify: `rig-cli/src/runtime/mod.rs`
- Modify: `rig-cli/src/core/mod.rs`
- Create: `rig-cli/src/cli/commands/mod.rs`
- Create: `rig-cli/src/cli/commands/runtime.rs`
- Modify: `rig-cli/src/cli/mod.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Create: `rig-cli/tests/cli_runtime_status.rs`

**Interfaces:**
- Consumes: `runtime::endpoint`, `core::paths`.
- Produces:
  - `core::async_rt::block_on<F: Future>(F) -> F::Output`
  - `runtime::client::{RuntimeClient, Health}`; `RuntimeClient::new(RuntimeEndpoint) -> Result<Self, RigError>`, `async healthz() -> Result<Health, RigError>`
  - `cli::commands::runtime::status(out: &Output) -> i32`, and `pub fn dispatch(cmd: &RuntimeCmd, out: &Output) -> i32` (extended across Tasks 5/7)
  - `runtime status` prints `runtime: up <url>` + `service:` + `version:` or `runtime: down (<url>) — <err>` and exits 1 when down.

- [ ] **Step 1: Add dependencies**

`rig-cli/Cargo.toml` — add under `[dependencies]`:

```toml
tokio = { version = "1", features = ["rt", "time", "macros"] }
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json"] }
```

- [ ] **Step 2: Write the failing tests**

`rig-cli/tests/cli_runtime_status.rs`:

```rust
use assert_cmd::Command;

#[test]
fn status_down_reports_failure() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "status", "--color", "never"])
        .env("RIG_RUNTIME_URL", "https://127.0.0.1:1")
        .assert()
        .failure()
        .code(1);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&assert.get_output().stdout),
        String::from_utf8_lossy(&assert.get_output().stderr)
    );
    assert!(combined.contains("runtime: down"), "got: {combined}");
}
```

- [ ] **Step 3: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml --test cli_runtime_status`
Expected: FAIL — `runtime status` currently hits the not-implemented stub (exit 1) with the stub text, so the `runtime: down` assertion fails.

- [ ] **Step 4: Implement `block_on` and the client**

`rig-cli/src/core/async_rt.rs`:

```rust
use std::future::Future;

/// Run a future on a fresh current-thread runtime. Called only by commands
/// that need I/O so trivial commands never pay tokio startup.
pub fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(future)
}
```

`rig-cli/src/runtime/client.rs`:

```rust
use std::time::Duration;

use serde::Deserialize;

use crate::core::error::RigError;
use crate::runtime::endpoint::RuntimeEndpoint;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Health {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub service: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

pub struct RuntimeClient {
    http: reqwest::Client,
    endpoint: RuntimeEndpoint,
}

impl RuntimeClient {
    pub fn new(endpoint: RuntimeEndpoint) -> Result<Self, RigError> {
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(endpoint.insecure_tls)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| RigError::new(format!("cannot build HTTP client: {e}")))?;
        Ok(Self { http, endpoint })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.endpoint.base_url.trim_end_matches('/'), path)
    }

    pub async fn healthz(&self) -> Result<Health, RigError> {
        let response = self
            .http
            .get(self.url("/healthz"))
            .send()
            .await
            .map_err(|e| RigError::with_hint(
                e.to_string(),
                "is the runtime up? run `rig runtime start`",
            ))?;
        if !response.status().is_success() {
            return Err(RigError::new(format!("/healthz returned HTTP {}", response.status())));
        }
        response
            .json::<Health>()
            .await
            .map_err(|e| RigError::new(format!("invalid /healthz response: {e}")))
    }
}
```

Update `rig-cli/src/core/mod.rs` to add `pub mod async_rt;`, and `rig-cli/src/runtime/mod.rs` to add `pub mod client;`.

- [ ] **Step 5: Implement the `runtime status` command and route it**

`rig-cli/src/cli/commands/runtime.rs`:

```rust
use serde::Serialize;

use crate::cli::args::RuntimeCmd;
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::resolve;

#[derive(Serialize)]
struct StatusJson {
    up: bool,
    url: String,
    service: Option<String>,
    version: Option<String>,
}

pub fn dispatch(cmd: &RuntimeCmd, out: &Output) -> i32 {
    match cmd {
        RuntimeCmd::Status => status(out),
        _ => {
            out.error(&RigError::new("this runtime subcommand is not implemented yet"));
            1
        }
    }
}

fn status(out: &Output) -> i32 {
    let paths = Paths::from_env();
    let endpoint = resolve(&paths);
    let base_url = endpoint.base_url.clone();
    let client = match RuntimeClient::new(endpoint) {
        Ok(client) => client,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    match block_on(client.healthz()) {
        Ok(health) => {
            if out.json {
                out.print_json(&StatusJson {
                    up: true,
                    url: base_url,
                    service: health.service,
                    version: health.version,
                });
            } else {
                out.human(&format!("runtime: up {base_url}"));
                out.human(&format!("  service: {}", health.service.as_deref().unwrap_or("?")));
                out.human(&format!("  version: {}", health.version.as_deref().unwrap_or("(none)")));
            }
            0
        }
        Err(err) => {
            if out.json {
                out.print_json(&StatusJson {
                    up: false,
                    url: base_url,
                    service: None,
                    version: None,
                });
            } else {
                out.error(&RigError::new(format!(
                    "runtime: down ({base_url}) — {}",
                    err.message
                )));
            }
            1
        }
    }
}
```

`rig-cli/src/cli/commands/mod.rs`:

```rust
pub mod runtime;
```

`rig-cli/src/cli/mod.rs`: add `mod commands;` (keep `pub mod args; mod completion; mod dispatch; mod help;`).

`rig-cli/src/cli/dispatch.rs`: in the `Some(_)` catch-all, before returning the stub error, route runtime:

```rust
        Some(Command::Runtime { cmd }) => crate::cli::commands::runtime::dispatch(&cmd, &out),
        Some(_) => {
            out.error(&RigError::new(format!(
                "'rig {invoked}' is not implemented yet in the Rust CLI"
            )));
            1
        }
```

- [ ] **Step 6: Run tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: all Phase 0 tests still pass; `status_down_reports_failure` PASS.

- [ ] **Step 7: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): add runtime status over the healthz client"
```

---

### Task 4: Dev TLS certificate generation

**Files:**
- Modify: `rig-cli/Cargo.toml`
- Create: `rig-cli/src/runtime/certs.rs`
- Modify: `rig-cli/src/runtime/mod.rs`

**Interfaces:**
- Consumes: nothing (pure filesystem + rcgen).
- Produces:
  - `runtime::certs::CertPaths { cert: PathBuf, key: PathBuf, dir: PathBuf }`
  - `runtime::certs::generate_dev_certs(dir: &Path, force: bool) -> Result<CertPaths, RigError>` — writes `dev.crt`/`dev.key`, reuses them when both exist and `!force`.

- [ ] **Step 1: Add dependency**

`rig-cli/Cargo.toml`:

```toml
rcgen = "0.13"
```

- [ ] **Step 2: Write the failing test**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_reuses_dev_certs() {
        let dir = std::env::temp_dir().join(format!("rig-certs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = generate_dev_certs(&dir, false).expect("generate");
        let cert_pem = std::fs::read_to_string(&first.cert).unwrap();
        let key_pem = std::fs::read_to_string(&first.key).unwrap();
        assert!(cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(key_pem.contains("PRIVATE KEY"));

        let second = generate_dev_certs(&dir, false).expect("reuse");
        assert_eq!(
            std::fs::read_to_string(&second.cert).unwrap(),
            cert_pem,
            "existing certs must be reused"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
```

- [ ] **Step 3: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml certs::tests`
Expected: FAIL to compile.

- [ ] **Step 4: Implement cert generation**

`rig-cli/src/runtime/certs.rs`:

```rust
use std::path::{Path, PathBuf};

use crate::core::error::RigError;

#[derive(Debug, Clone)]
pub struct CertPaths {
    pub cert: PathBuf,
    pub key: PathBuf,
    pub dir: PathBuf,
}

/// Write a self-signed localhost cert pair, reusing an existing pair unless `force`.
pub fn generate_dev_certs(dir: &Path, force: bool) -> Result<CertPaths, RigError> {
    let cert = dir.join("dev.crt");
    let key = dir.join("dev.key");
    if !force && cert.exists() && key.exists() {
        return Ok(CertPaths { cert, key, dir: dir.to_path_buf() });
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;

    let names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    let generated = rcgen::generate_simple_self_signed(names)
        .map_err(|e| RigError::new(format!("cannot generate cert: {e}")))?;

    std::fs::write(&cert, generated.cert.pem())
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", cert.display())))?;
    std::fs::write(&key, generated.key_pair.serialize_pem())
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", key.display())))?;
    Ok(CertPaths { cert, key, dir: dir.to_path_buf() })
}
```

`rig-cli/src/runtime/mod.rs`: add `pub mod certs;`.

- [ ] **Step 5: Run tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml certs::tests`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): generate dev TLS certs with rcgen"
```

---

### Task 5: Saved runtimes book and `login`/`switch`/`list`

**Files:**
- Modify: `rig-cli/src/runtime/book.rs` (replace stub)
- Create: `rig-cli/src/runtime/pick.rs`
- Modify: `rig-cli/src/runtime/mod.rs`
- Modify: `rig-cli/src/cli/commands/runtime.rs`
- Modify: `rig-cli/Cargo.toml`
- Create: `rig-cli/tests/cli_runtime_book.rs`

**Interfaces:**
- Consumes: `core::paths`, `core::env`.
- Produces:
  - `runtime::book::{SavedRuntime, RuntimeBook, load, save, current, login, switch, format_list, default_name_for_url}`
  - `runtime::pick::{render_picker, pick_label}`
  - `runtime login|switch|list` wired in `cli::commands::runtime::dispatch`.

- [ ] **Step 1: Add dependency and write the failing tests**

`rig-cli/Cargo.toml`:

```toml
crossterm = "0.28"
```

`rig-cli/tests/cli_runtime_book.rs`:

```rust
use assert_cmd::Command;
use serde_json::Value;
use std::path::PathBuf;

fn config_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rig-book-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn login_then_list_marks_current() {
    let dir = config_dir("login");
    Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "login", "https://one.example", "--token", "t1"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .success();
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "list", "--json"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .success();
    let value: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert_eq!(value["current"], "one.example");
    assert_eq!(value["runtimes"][0]["url"], "https://one.example");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switch_unknown_name_fails() {
    let dir = config_dir("switch");
    Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "switch", "nope"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .failure()
        .code(1);
    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml --test cli_runtime_book`
Expected: FAIL — `runtime login|list|switch` currently return the not-implemented stub.

- [ ] **Step 3: Implement the book**

`rig-cli/src/runtime/book.rs` (full replacement):

```rust
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::error::RigError;
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRuntime {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeBook {
    pub current: Option<String>,
    pub runtimes: Vec<SavedRuntime>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BookFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<String>,
    #[serde(default)]
    runtimes: BTreeMap<String, SavedEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedEntry {
    #[serde(default)]
    url: String,
    #[serde(default)]
    token: String,
}

pub fn default_name_for_url(url: &str) -> String {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty() { "runtime".to_string() } else { host.to_string() }
}

pub fn load(paths: &Paths) -> RuntimeBook {
    let text = match std::fs::read_to_string(paths.runtimes_path()) {
        Ok(text) => text,
        Err(_) => return RuntimeBook::default(),
    };
    let file: BookFile = serde_json::from_str(&text).unwrap_or_default();
    let runtimes = file
        .runtimes
        .into_iter()
        .filter(|(_, entry)| !entry.url.is_empty() && !entry.token.is_empty())
        .map(|(name, entry)| SavedRuntime { name, url: entry.url, token: entry.token })
        .collect();
    RuntimeBook { current: file.current, runtimes }
}

pub fn save(paths: &Paths, book: &RuntimeBook) -> Result<(), RigError> {
    let path = paths.runtimes_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    let mut runtimes = BTreeMap::new();
    for entry in &book.runtimes {
        runtimes.insert(
            entry.name.clone(),
            SavedEntry { url: entry.url.clone(), token: entry.token.clone() },
        );
    }
    let file = BookFile { current: book.current.clone(), runtimes };
    let text = serde_json::to_string_pretty(&file).expect("serialize runtimes.json");
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

pub fn current(book: &RuntimeBook) -> Option<SavedRuntime> {
    book.runtimes.iter().find(|e| Some(&e.name) == book.current.as_ref()).cloned()
}

pub fn login(paths: &Paths, url: &str, token: &str, name: Option<&str>) -> Result<SavedRuntime, RigError> {
    let url = url.trim_end_matches('/').to_string();
    let name = name.map(str::to_string).unwrap_or_else(|| default_name_for_url(&url));
    let mut book = load(paths);
    let entry = SavedRuntime { name: name.clone(), url, token: token.to_string() };
    book.runtimes.retain(|e| e.name != name);
    book.runtimes.push(entry.clone());
    book.current = Some(name);
    save(paths, &book)?;
    Ok(entry)
}

pub fn switch(paths: &Paths, name: &str) -> Result<SavedRuntime, RigError> {
    let mut book = load(paths);
    let entry = book.runtimes.iter().find(|e| e.name == name).cloned();
    let known = book.runtimes.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join(", ");
    let known = if known.is_empty() { "(none)".to_string() } else { known };
    let entry = entry.ok_or_else(|| RigError::new(format!("unknown runtime '{name}' — saved: {known}")))?;
    book.current = Some(name.to_string());
    save(paths, &book)?;
    Ok(entry)
}

pub fn format_list(book: &RuntimeBook) -> String {
    if book.runtimes.is_empty() {
        return "(no runtimes)".to_string();
    }
    book.runtimes
        .iter()
        .map(|e| {
            let mark = if Some(&e.name) == book.current.as_ref() { "*" } else { " " };
            format!("{mark} {}  {}", e.name, e.url)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::paths::Paths;

    #[test]
    fn round_trips_and_marks_current() {
        let dir = std::env::temp_dir().join(format!("rig-book-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::with_home(&dir, &dir, &dir);
        let one = login(&paths, "https://one.example/", "t1", None).unwrap();
        assert_eq!(one.name, "one.example");
        let two = login(&paths, "https://two.example", "t2", Some("prod")).unwrap();
        assert_eq!(two.name, "prod");
        assert_eq!(current(&load(&paths)).unwrap().name, "prod");
        switch(&paths, "one.example").unwrap();
        assert_eq!(current(&load(&paths)).unwrap().name, "one.example");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
```

- [ ] **Step 4: Implement the picker**

`rig-cli/src/runtime/pick.rs`:

```rust
use std::io::{self, Write};

use crossterm::event::{read, Event, KeyCode};
use crossterm::terminal;

pub fn render_picker(labels: &[String], index: usize) -> String {
    labels
        .iter()
        .enumerate()
        .map(|(i, label)| format!("{} {label}", if i == index { "▸" } else { " " }))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Interactive arrow-key picker on stderr. Returns the chosen label or None.
pub fn pick_label(labels: &[String]) -> io::Result<Option<String>> {
    if labels.is_empty() {
        return Ok(None);
    }
    let mut index = 0usize;
    let paint = |index: usize| {
        eprint!("\r{}\n", render_picker(labels, index));
        let _ = io::stderr().flush();
    };
    paint(index);
    terminal::enable_raw_mode()?;
    // Always restore the terminal, even if `read()` errors or a signal fires.
    let result = (|| -> io::Result<Option<String>> {
        loop {
            match read()? {
                Event::Key(key) => match key.code {
                    KeyCode::Char('c') | KeyCode::Char('q') | KeyCode::Esc => break Ok(None),
                    KeyCode::Enter => break Ok(labels.get(index).cloned()),
                    KeyCode::Up | KeyCode::Char('k') => {
                        index = (index + labels.len() - 1) % labels.len();
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        index = (index + 1) % labels.len();
                    }
                    _ => continue,
                },
                _ => continue,
            }
            eprint!("\x1b[{}A", labels.len());
            paint(index);
        }
    })();
    let _ = terminal::disable_raw_mode();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_the_selected_row() {
        let labels = vec!["a".to_string(), "b".to_string()];
        assert_eq!(render_picker(&labels, 1), "  a\n▸ b");
    }
}
```

`rig-cli/src/runtime/mod.rs`: add `pub mod pick;`.

- [ ] **Step 5: Wire `login`/`switch`/`list`**

In `rig-cli/src/cli/commands/runtime.rs`, extend `dispatch`'s match (add `Paths` and book imports):

```rust
        RuntimeCmd::List => list(out),
        RuntimeCmd::Login { url, name, token } => login(out, url, name.as_deref(), token.as_deref()),
        RuntimeCmd::Switch { name } => switch(out, name.as_deref()),
```

and the handlers:

```rust
#[derive(Serialize)]
struct RuntimeListJson<'a> {
    current: Option<&'a str>,
    runtimes: Vec<RuntimeListEntry<'a>>,
}

#[derive(Serialize)]
struct RuntimeListEntry<'a> {
    name: &'a str,
    url: &'a str,
}

fn list(out: &Output) -> i32 {
    let paths = Paths::from_env();
    let book = crate::runtime::book::load(&paths);
    if out.json {
        out.print_json(&RuntimeListJson {
            current: book.current.as_deref(),
            runtimes: book.runtimes.iter().map(|e| RuntimeListEntry { name: &e.name, url: &e.url }).collect(),
        });
    } else {
        out.human(&crate::runtime::book::format_list(&book));
    }
    0
}

fn login(out: &Output, url: &str, name: Option<&str>, token: Option<&str>) -> i32 {
    let token = token
        .map(str::to_string)
        .or_else(|| crate::core::env::env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]));
    let token = match token {
        Some(token) => token,
        None => {
            out.error(&RigError::new("runtime login requires --token or RIG_RUNTIME_TOKEN"));
            return 1;
        }
    };
    let paths = Paths::from_env();
    match crate::runtime::book::login(&paths, url, &token, name) {
        Ok(saved) => {
            if out.json {
                out.print_json(&serde_json::json!({ "name": saved.name, "url": saved.url }));
            } else {
                eprintln!("rig: runtime {} → {} (current)", saved.name, saved.url);
            }
            0
        }
        Err(err) => { out.error(&err); 1 }
    }
}

fn switch(out: &Output, name: Option<&str>) -> i32 {
    let paths = Paths::from_env();
    let book = crate::runtime::book::load(&paths);
    let name = match name {
        Some(name) => name.to_string(),
        None => {
            let labels: Vec<String> = book.runtimes.iter().map(|e| e.name.clone()).collect();
            if labels.is_empty() {
                out.error(&RigError::new("no saved runtimes — use `rig runtime login <url>`"));
                return 1;
            }
            match crate::runtime::pick::pick_label(&labels) {
                Ok(Some(label)) => label,
                _ => {
                    out.error(&RigError::new("cancelled"));
                    return 1;
                }
            }
        }
    };
    match crate::runtime::book::switch(&paths, &name) {
        Ok(selected) => {
            eprintln!("rig: current runtime: {} ({})", selected.name, selected.url);
            0
        }
        Err(err) => { out.error(&err); 1 }
    }
}
```

- [ ] **Step 6: Run tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: book unit test, `login_then_list_marks_current`, `switch_unknown_name_fails`, and all prior tests PASS.

- [ ] **Step 7: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): add saved runtimes book, login/switch/list"
```

---

### Task 6: Runtime binary acquisition

**Files:**
- Modify: `rig-cli/Cargo.toml`
- Create: `rig-cli/src/runtime/binary.rs`
- Modify: `rig-cli/src/runtime/mod.rs`

**Interfaces:**
- Consumes: `core::paths`, `core::env`, `core::error`, `core::async_rt` (for download).
- Produces:
  - `runtime::binary::artifact_name() -> String` (e.g. `rig-runtime-linux-x64`)
  - `runtime::binary::RuntimeLauncher { program: PathBuf, args: Vec<String>, source: RuntimeSource }`
  - `runtime::binary::RuntimeSource { EnvOverride, DevCheckout, Cache }`
  - `runtime::binary::resolve(cfg: &ResolveConfig) -> Result<RuntimeLauncher, RigError>` with an explicit `ResolveConfig` for testability
  - `runtime::binary::default_download_base(version: &str) -> String`
  - `runtime::binary::download_url(base: &str, version: &str) -> String` (appends `/${artifact_name()}`)
  - `runtime::binary::download(url: &str, dest: &Path) -> Result<(), RigError>` (`async`, writes bytes; creates parent dirs)
  - `runtime::binary::verify_sha256(path: &Path, expected_hex: &str) -> Result<(), RigError>`

- [ ] **Step 1: Add dependency and write the failing tests**

`rig-cli/Cargo.toml`:

```toml
sha2 = "0.10"
hex = "0.4"
```

`rig-cli/src/runtime/binary.rs` test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn names_artifact_per_os_arch() {
        let name = artifact_name_for("linux", "x86_64");
        assert_eq!(name, "rig-runtime-linux-x64");
        assert_eq!(artifact_name_for("linux", "aarch64"), "rig-runtime-linux-arm64");
        assert_eq!(artifact_name_for("macos", "aarch64"), "rig-runtime-darwin-arm64");
        assert_eq!(artifact_name_for("macos", "x86_64"), "rig-runtime-darwin-x64");
    }

    #[test]
    fn env_override_wins() {
        let dir = std::env::temp_dir();
        let cfg = ResolveConfig {
            env_bin: Some(PathBuf::from("/opt/runtime")),
            cwd: dir.clone(),
            version: "1.0.0".into(),
            cache_dir: dir.join("cache"),
            bun_available: false,
        };
        let launcher = resolve(&cfg).expect("resolve");
        assert_eq!(launcher.program, PathBuf::from("/opt/runtime"));
        assert_eq!(launcher.source, RuntimeSource::EnvOverride);
    }

    #[test]
    fn dev_checkout_prefers_bun() {
        let dir = std::env::temp_dir().join(format!("rig-dev-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("runtime/src")).unwrap();
        std::fs::write(dir.join("runtime/src/server.ts"), "// stub").unwrap();
        let cfg = ResolveConfig {
            env_bin: None,
            cwd: dir.clone(),
            version: "1.0.0".into(),
            cache_dir: dir.join("cache"),
            bun_available: true,
        };
        let launcher = resolve(&cfg).expect("resolve");
        assert_eq!(launcher.program, PathBuf::from("bun"));
        assert_eq!(launcher.source, RuntimeSource::DevCheckout);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_binary_used_when_no_checkout() {
        let dir = std::env::temp_dir().join(format!("rig-cache-{}", std::process::id()));
        let cache = dir.join("runtime/1.0.0");
        std::fs::create_dir_all(&cache).unwrap();
        let bin = cache.join(artifact_name());
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        let cfg = ResolveConfig {
            env_bin: None,
            cwd: dir.join("empty"),
            version: "1.0.0".into(),
            cache_dir: dir.join("runtime"),
            bun_available: false,
        };
        let launcher = resolve(&cfg).expect("resolve");
        assert_eq!(launcher.program, bin);
        assert_eq!(launcher.source, RuntimeSource::Cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_download_url_from_base() {
        let url = download_url("https://example.test/rig/1.0.0", "1.0.0");
        assert_eq!(url, format!("https://example.test/rig/1.0.0/{}", artifact_name()));
    }

    #[test]
    fn verifies_sha256() {
        let dir = std::env::temp_dir().join(format!("rig-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blob");
        std::fs::write(&path, b"hello").unwrap();
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(verify_sha256(&path, good).is_ok());
        assert!(verify_sha256(&path, "deadbeef").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
```

Note: `cache_dir` here is the *parent* of `runtime/<version>`; `resolve` joins `runtime/<version>/<artifact>`. `artifact_name_for` takes explicit `(os, arch)`; `artifact_name()` calls it with `std::env::consts::{OS, ARCH}`.

- [ ] **Step 2: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml binary::tests`
Expected: FAIL to compile.

- [ ] **Step 3: Implement `binary.rs`**

```rust
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::core::error::RigError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeSource {
    EnvOverride,
    DevCheckout,
    Cache,
    Downloaded,
}

#[derive(Debug, Clone)]
pub struct RuntimeLauncher {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub source: RuntimeSource,
}

#[derive(Debug, Clone)]
pub struct ResolveConfig {
    pub env_bin: Option<PathBuf>,
    pub cwd: PathBuf,
    pub version: String,
    pub cache_dir: PathBuf,
    pub bun_available: bool,
}

pub fn artifact_name_for(os: &str, arch: &str) -> String {
    let os = match os {
        "macos" => "darwin",
        other => other,
    };
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("rig-runtime-{os}-{arch}")
}

pub fn artifact_name() -> String {
    artifact_name_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn default_download_base(version: &str) -> String {
    format!(
        "https://gitlab.techtailors.net/api/v4/projects/slopkit%2Frig/packages/generic/rig/{version}"
    )
}

pub fn download_url(base: &str, _version: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), artifact_name())
}

pub async fn download(url: &str, dest: &Path) -> Result<(), RigError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
    }
    let response = reqwest::get(url)
        .await
        .map_err(|e| RigError::new(format!("cannot download {url}: {e}")))?;
    if !response.status().is_success() {
        return Err(RigError::new(format!("download {url} returned HTTP {}", response.status())));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| RigError::new(format!("cannot read {url}: {e}")))?;
    std::fs::write(dest, &bytes)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", dest.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

pub fn resolve(cfg: &ResolveConfig) -> Result<RuntimeLauncher, RigError> {
    if let Some(bin) = &cfg.env_bin {
        return Ok(RuntimeLauncher {
            program: bin.clone(),
            args: vec![],
            source: RuntimeSource::EnvOverride,
        });
    }
    let dev_server = cfg.cwd.join("runtime/src/server.ts");
    if cfg.bun_available && dev_server.exists() {
        return Ok(RuntimeLauncher {
            program: PathBuf::from("bun"),
            args: vec!["run".into(), dev_server.to_string_lossy().into_owned()],
            source: RuntimeSource::DevCheckout,
        });
    }
    let cached = cfg
        .cache_dir
        .join(&cfg.version)
        .join(artifact_name());
    if cached.exists() {
        return Ok(RuntimeLauncher {
            program: cached,
            args: vec![],
            source: RuntimeSource::Cache,
        });
    }
    Err(RigError::with_hint(
        format!("runtime binary {} is not cached", artifact_name()),
        "set RIG_RUNTIME_BIN, run from a checkout with bun, or `rig runtime start` to download it",
    ))
}

pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), RigError> {
    let bytes = std::fs::read(path)
        .map_err(|e| RigError::new(format!("cannot read {}: {e}", path.display())))?;
    let actual = hex::encode(Sha256::digest(&bytes));
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(RigError::new(format!(
            "checksum mismatch for {}: expected {expected_hex}, got {actual}",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests { /* as in Step 1 */ }
```

- [ ] **Step 4: Run tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml binary::tests`
Expected: PASS (5 tests).

- [ ] **Step 5: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): resolve runtime binary (override, dev checkout, cache)"
```

---

### Task 7: Supervisor — `runtime start`/`restart`/`stop` (foreground + background)

**Files:**
- Create: `rig-cli/src/runtime/supervisor.rs`
- Modify: `rig-cli/src/runtime/mod.rs`
- Modify: `rig-cli/src/cli/commands/runtime.rs`
- Create: `rig-cli/tests/cli_runtime_stop.rs`

**Interfaces:**
- Consumes: `core::paths`, `core::env`, `runtime::{binary, certs, client, endpoint, connect}`, `core::version::RUNTIME_VERSION`.
- Produces:
  - `runtime::supervisor::runtime_version_matches(health: &Option<Health>, want: &str) -> bool`
  - `runtime::supervisor::{background, restart_background, stop, foreground}` returning `Result<EnsureResult, RigError>` / `Result<(), RigError>` / `Result<i32, RigError>`
  - `EnsureResult { started: bool, url: String, connect_path: PathBuf }`
  - Wired `RuntimeCmd::{Start, Restart, Stop}`.

- [ ] **Step 1: Expose the baked runtime version**

In `rig-cli/src/core/version.rs`, add:

```rust
/// Runtime contract version baked from `runtime/package.json` (see spec §6).
pub const RUNTIME_VERSION: &str = env!("RIG_RUNTIME_VERSION");
```

- [ ] **Step 2: Write the failing unit test for the recycle decision**

`rig-cli/src/runtime/supervisor.rs` test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::client::Health;

    #[test]
    fn recycles_on_version_mismatch_or_missing_service() {
        let want = "0.4.50";
        assert!(runtime_version_matches(&None, want) == false);
        assert!(!runtime_version_matches(
            &Some(Health { ok: false, service: None, version: Some(want.into()) }),
            want
        ));
        assert!(runtime_version_matches(
            &Some(Health { ok: true, service: Some("rig-runtime".into()), version: Some(want.into()) }),
            want
        ));
        assert!(!runtime_version_matches(
            &Some(Health { ok: true, service: Some("rig-runtime".into()), version: Some("0.4.49".into()) }),
            want
        ));
    }
}
```

- [ ] **Step 3: Run to verify failure**

Run: `cargo test --manifest-path rig-cli/Cargo.toml supervisor::tests`
Expected: FAIL to compile.

- [ ] **Step 4: Implement the supervisor**

`rig-cli/src/runtime/supervisor.rs`:

```rust
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::paths::Paths;
use crate::core::version::RUNTIME_VERSION;
use crate::runtime::binary::{self, ResolveConfig};
use crate::runtime::certs;
use crate::runtime::client::{Health, RuntimeClient};
use crate::runtime::connect::{self, RuntimeConnectFile};
use crate::runtime::endpoint::{self, RuntimeEndpoint};

#[derive(Debug, Clone)]
pub struct EnsureResult {
    pub started: bool,
    pub url: String,
    pub connect_path: PathBuf,
}

pub fn runtime_version_matches(health: &Option<Health>, want: &str) -> bool {
    matches!(health, Some(h) if h.ok && h.service.as_deref() == Some("rig-runtime") && h.version.as_deref() == Some(want))
}

struct Prepared {
    endpoint: RuntimeEndpoint,
    connect: RuntimeConnectFile,
    connect_path: PathBuf,
    env: Vec<(String, String)>,
}

fn prepare(paths: &Paths, port: Option<u16>, token: Option<String>) -> Result<Prepared, RigError> {
    let port = port
        .or_else(|| crate::core::env::env_first(&["RIG_RUNTIME_PORT", "KIT_RUNTIME_PORT"]).and_then(|p| p.parse().ok()))
        .unwrap_or(7443);
    let token = token
        .or_else(|| crate::core::env::env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]))
        .unwrap_or_else(|| "dev".to_string());

    let cert_from_env = crate::core::env::env_first(&["RIG_TLS_CERT", "KIT_TLS_CERT"]);
    let key_from_env = crate::core::env::env_first(&["RIG_TLS_KEY", "KIT_TLS_KEY"]);
    let (cert, key) = match (cert_from_env, key_from_env) {
        (Some(cert), Some(key)) => (cert, key),
        _ => {
            let generated = certs::generate_dev_certs(&paths.cert_dir(), false)?;
            (generated.cert.to_string_lossy().into_owned(), generated.key.to_string_lossy().into_owned())
        }
    };

    let url = format!("https://127.0.0.1:{port}");
    let connect = RuntimeConnectFile {
        url: url.clone(),
        token: token.clone(),
        insecure_tls: Some(true),
        port: Some(port),
    };
    let connect_path = paths.runtime_connect_path();
    connect::write(paths, &connect)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", connect_path.display())))?;

    let env = vec![
        ("RIG_TLS_CERT".into(), cert.clone()),
        ("RIG_TLS_KEY".into(), key.clone()),
        ("RIG_RUNTIME_TOKEN".into(), token.clone()),
        ("RIG_RUNTIME_PORT".into(), port.to_string()),
        ("KIT_TLS_CERT".into(), cert),
        ("KIT_TLS_KEY".into(), key),
        ("KIT_RUNTIME_TOKEN".into(), token),
        ("KIT_RUNTIME_PORT".into(), port.to_string()),
    ];
    Ok(Prepared {
        endpoint: RuntimeEndpoint { base_url: url, token, insecure_tls: true },
        connect,
        connect_path,
        env,
    })
}

fn probe(endpoint: &RuntimeEndpoint) -> Option<Health> {
    let client = RuntimeClient::new(endpoint.clone()).ok()?;
    block_on(client.healthz()).ok()
}

fn launcher(paths: &Paths) -> Result<binary::RuntimeLauncher, RigError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cfg = ResolveConfig {
        env_bin: crate::core::env::env_first(&["RIG_RUNTIME_BIN"]).map(PathBuf::from),
        cwd: cwd.clone(),
        version: RUNTIME_VERSION.to_string(),
        cache_dir: paths.cache_dir().join("runtime"),
        bun_available: which("bun"),
    };
    match binary::resolve(&cfg) {
        Ok(launcher) => Ok(launcher),
        Err(err) => {
            let dev_checkout = cfg.bun_available && cwd.join("runtime/src/server.ts").exists();
            if cfg.env_bin.is_some() || dev_checkout {
                return Err(err);
            }
            let base = crate::core::env::env_first(&["RIG_RUNTIME_DOWNLOAD_URL"])
                .unwrap_or_else(|| binary::default_download_base(&cfg.version));
            let url = binary::download_url(&base, &cfg.version);
            let dest = cfg.cache_dir.join(&cfg.version).join(binary::artifact_name());
            block_on(binary::download(&url, &dest))?;
            binary::resolve(&cfg)
        }
    }
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

fn wait_healthy(endpoint: &RuntimeEndpoint, timeout: Duration) -> Option<Health> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(health) = probe(endpoint) {
            return Some(health);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Block (bounded) until the endpoint stops answering `/healthz`.
fn wait_unhealthy(endpoint: &RuntimeEndpoint, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if probe(endpoint).is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn(paths: &Paths, launcher: &binary::RuntimeLauncher, prepared: &Prepared, foreground: bool) -> Result<std::process::Child, RigError> {
    let log_path = paths.runtime_log_path();
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let mut cmd = Command::new(&launcher.program);
    cmd.args(&launcher.args)
        .envs(prepared.env.iter().map(|(k, v)| (k.clone(), v.clone())))
        .stdin(if foreground { Stdio::inherit() } else { Stdio::null() });
    if foreground {
        cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)
            .map_err(|e| RigError::new(format!("cannot open {}: {e}", log_path.display())))?;
        cmd.stdout(Stdio::from(log.try_clone().map_err(|e| RigError::new(e.to_string()))?))
            .stderr(Stdio::from(log));
    }
    cmd.spawn().map_err(|e| RigError::new(format!("cannot spawn runtime ({}): {e}", launcher.program.display())))
}

fn write_pid(paths: &Paths, pid: u32) {
    let path = paths.runtime_pid_path();
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).ok(); }
    let _ = std::fs::write(path, format!("{pid}\n"));
}

pub fn background(paths: &Paths, port: Option<u16>, token: Option<String>) -> Result<EnsureResult, RigError> {
    let prepared = prepare(paths, port, token)?;
    if runtime_version_matches(&probe(&prepared.endpoint), RUNTIME_VERSION) {
        return Ok(EnsureResult { started: false, url: prepared.connect.url, connect_path: prepared.connect_path });
    }
    let _ = stop(paths);
    let launcher = launcher(paths)?;
    let child = spawn(paths, &launcher, &prepared, false)?;
    write_pid(paths, child.id());
    let health = wait_healthy(&prepared.endpoint, Duration::from_secs(12));
    if !runtime_version_matches(&health, RUNTIME_VERSION) {
        let _ = Command::new("kill").arg(child.id().to_string()).status();
        return Err(RigError::new(format!(
            "background runtime did not become healthy (see {})",
            paths.runtime_log_path().display()
        )));
    }
    Ok(EnsureResult { started: true, url: prepared.connect.url, connect_path: prepared.connect_path })
}

pub fn restart_background(paths: &Paths, port: Option<u16>) -> Result<EnsureResult, RigError> {
    // Capture the runtime we are replacing, stop it, and wait until it is gone
    // (bounded) so `background` cannot reuse the process we meant to restart.
    let existing = endpoint::resolve(paths);
    let _ = stop(paths);
    wait_unhealthy(&existing, Duration::from_secs(5));
    background(paths, port, None)
}

pub fn stop(paths: &Paths) -> Result<(), RigError> {
    let path = paths.runtime_pid_path();
    let pid_text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => return Ok(()),
    };
    if let Ok(pid) = pid_text.trim().parse::<i32>() {
        if pid > 0 {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

pub fn foreground(paths: &Paths, port: Option<u16>) -> Result<i32, RigError> {
    let prepared = prepare(paths, port, None)?;
    let launcher = launcher(paths)?;
    let mut child = spawn(paths, &launcher, &prepared, true)?;
    write_pid(paths, child.id());
    let status = child.wait().map_err(|e| RigError::new(e.to_string()))?;
    let _ = stop(paths);
    Ok(status.code().unwrap_or(1))
}
```

`rig-cli/src/runtime/mod.rs`: add `pub mod supervisor;`.

- [ ] **Step 5: Wire `start`/`restart`/`stop`**

In `cli/commands/runtime.rs`, extend `dispatch` and add handlers. Once all `RuntimeCmd` variants are matched, delete the `_ =>` catch-all arm from `dispatch` (an unreachable pattern is a `clippy -D warnings` failure):

```rust
        RuntimeCmd::Start { port, foreground } => start(out, *port, *foreground),
        RuntimeCmd::Restart => restart(out),
        RuntimeCmd::Stop => stop(out),
```

```rust
fn start(out: &Output, port: Option<u16>, foreground: bool) -> i32 {
    let paths = Paths::from_env();
    if foreground {
        return match crate::runtime::supervisor::foreground(&paths, port) {
            Ok(code) => code,
            Err(err) => { out.error(&err); 1 }
        };
    }
    match crate::runtime::supervisor::background(&paths, port, None) {
        Ok(result) => {
            if out.json {
                out.print_json(&serde_json::json!({
                    "started": result.started,
                    "url": result.url,
                    "connect": result.connect_path.to_string_lossy(),
                }));
            } else {
                let verb = if result.started { "runtime started (background)" } else { "runtime already up" };
                out.human(&format!("{verb} → {}", result.url));
                out.human(&format!("  config {}", result.connect_path.display()));
                out.human(&format!("  log {}", paths.runtime_log_path().display()));
            }
            0
        }
        Err(err) => { out.error(&err); 1 }
    }
}

fn restart(out: &Output) -> i32 {
    let paths = Paths::from_env();
    match crate::runtime::supervisor::restart_background(&paths, None) {
        Ok(result) if result.started => {
            out.human(&format!("runtime restarted → {}", result.url));
            out.human(&format!("  config {}", result.connect_path.display()));
            out.human(&format!("  log {}", paths.runtime_log_path().display()));
            0
        }
        Ok(result) => {
            out.error(&RigError::new(format!(
                "runtime restart did not replace a running runtime ({})",
                result.url
            )));
            1
        }
        Err(err) => { out.error(&err); 1 }
    }
}

fn stop(out: &Output) -> i32 {
    let paths = Paths::from_env();
    match crate::runtime::supervisor::stop(&paths) {
        Ok(()) => {
            out.human(&format!("runtime stop requested (pid file {})", paths.runtime_pid_path().display()));
            0
        }
        Err(err) => { out.error(&err); 1 }
    }
}
```

- [ ] **Step 6: Write the stop-path integration test**

`rig-cli/tests/cli_runtime_stop.rs`:

```rust
use assert_cmd::Command;
use std::path::PathBuf;

#[test]
fn stop_without_pid_file_is_a_noop_success() {
    let dir = std::env::temp_dir().join(format!("rig-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Command::cargo_bin("rig")
        .unwrap()
        .args(["runtime", "stop", "--json"])
        .env("RIG_CONFIG_DIR", &dir)
        .assert()
        .success();
    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 7: Run tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: `recycles_on_version_mismatch_or_missing_service`, `stop_without_pid_file_is_a_noop_success`, and all prior tests PASS.

- [ ] **Step 8: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): supervise the runtime (start/restart/stop)"
```

---

### Task 8: Final verification

**Files:** none expected; fix only if a check fails.

- [ ] **Step 1: Full suite and lints**

```bash
export PATH="$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH"
cargo test --manifest-path rig-cli/Cargo.toml
cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path rig-cli/Cargo.toml -- --check
```

Expected: all green; no warnings.

- [ ] **Step 2: Manual smoke (no runtime needed)**

```bash
cargo run --quiet --manifest-path rig-cli/Cargo.toml -- runtime list
cargo run --quiet --manifest-path rig-cli/Cargo.toml -- runtime status; echo "exit=$?"
RIG_RUNTIME_URL=https://127.0.0.1:1 cargo run --quiet --manifest-path rig-cli/Cargo.toml -- runtime status; echo "exit=$?"
```

Expected: `(no runtimes)`; `runtime: up` if a local runtime happens to be running (exit 0) or `runtime: down` (exit 1); the forced-bad-URL case always `runtime: down` exit 1.

- [ ] **Step 3: Live smoke (only if bun + checkout are present)**

```bash
export PATH="$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH"
RIG_CONFIG_DIR=/tmp/rig-p1-test cargo run --quiet --manifest-path rig-cli/Cargo.toml -- runtime start
RIG_CONFIG_DIR=/tmp/rig-p1-test cargo run --quiet --manifest-path rig-cli/Cargo.toml -- runtime status
RIG_CONFIG_DIR=/tmp/rig-p1-test cargo run --quiet --manifest-path rig-cli/Cargo.toml -- runtime stop
```

Expected: `runtime started (background) → https://127.0.0.1:7443`; `runtime: up` with `version:` matching `runtime/package.json`; stop succeeds. If `bun` is unavailable, skip and note it.

- [ ] **Step 4: Commit (only if a check required a change)**

```bash
git add rig-cli
git commit -m "chore(rig-cli): phase 1 verification fixes"
```

---

## Notes for the executor

- Work only inside `rig-cli/` and `rig-cli/tests/`. Do not touch `rig/`, `runtime/`, the CI jobs, or the Phase 0 plan.
- Keep `main` synchronous. `block_on` is the only place a tokio runtime is built.
- Tasks are ordered: 2 depends on 1; 3 depends on 1-2; 4 is independent but used by 7; 5 extends 2's book/connect stubs; 6 depends on 1; 7 depends on 1-6.
- The `--runtime` flag is not added to `runtime` commands this phase; `runtime*` uses the resolved endpoint (env → book → connect → localhost).
- Assets: `ws` for attach/shell is Phase 2; do not add `tokio-tungstenite` here.
