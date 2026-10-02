# Rust rig CLI — Phase 0 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Scaffold the `rig-cli/` Rust crate and land `rig version`, `rig help`, `rig completion`, the global flag/output/error model, the full command tree as non-implemented stubs, and a native build + metrics + CI path.

**Architecture:** One binary crate named `rig` at `rig-cli/`, built with clap derive. `main` is synchronous; trivial commands never start tokio. Modules are `cli/` (clap tree + dispatch) and `core/` (version, output, error). Later phases add `nix/`, `registry/`, `runtime/`, `secrets/`, `cards/`, `analytics/` to the same crate.

**Tech Stack:** Rust stable (edition 2021), `clap` 4 (derive), `clap_complete` 4, `serde`/`serde_json`; dev-only `assert_cmd` + `predicates`. No TLS and no Nix calls in this phase, so no `reqwest`/`tokio`/rustls yet.

**Spec:** `docs/superpowers/specs/2026-10-02-rust-rig-cli-design.md`

## Global Constraints

- **One crate:** `/home/wito/Projects/slopkit-rig/rig-cli/`, binary output named `rig`. Do not touch the existing `rig/` Bun tree in this phase.
- **Language:** Rust stable, edition 2021.
- **No OpenSSL anywhere.** Any future TLS dependency must use rustls. (Not introduced this phase.)
- **Nix is only reached by shelling out to `nix eval` / `nix build`; never parse `default.nix`.** (Not introduced this phase.)
- **Public artifact names are fixed:** `rig-linux-x64`, `rig-linux-arm64`, `rig-darwin-arm64`, `rig-darwin-x64`. Native host build this phase is a local `rig` binary; cross-build artifacts come in the packaging plan.
- **`rig version` output is line-based and stable:**
  ```
  version: <version>
  built: <iso8601>
  commit: <sha>
  ```
- **Unimplemented commands must fail loudly**, exit code `1`, with the text `not implemented yet in the Rust CLI`. Never print fake success.
- **Usage errors keep clap's exit code `2`.**
- **Trivial commands must not start an async runtime.** `main` stays synchronous.
- All paths in this plan are relative to the worktree root (`/home/wito/Projects/slopkit-rig/.worktrees/rig-rust-rewrite`).

---

### Task 1: Crate scaffold and `rig version`

**Files:**
- Create: `rig-cli/Cargo.toml`
- Create: `rig-cli/rust-toolchain.toml`
- Create: `rig-cli/.gitignore`
- Create: `rig-cli/build.rs`
- Create: `rig-cli/src/main.rs`
- Create: `rig-cli/src/core/mod.rs`
- Create: `rig-cli/src/core/version.rs`
- Create: `rig-cli/src/cli/mod.rs`
- Create: `rig-cli/tests/cli_version.rs`

**Interfaces:**
- Consumes: nothing (first task).
- Produces:
  - `core::version::BuildInfo { version: &'static str, date: &'static str, sha: &'static str }`
  - `core::version::BUILD_INFO: BuildInfo`
  - `core::version::format_version(&BuildInfo) -> String`
  - `cli::run() -> i32` (the binary entry)
  - Build-time env vars baked by `build.rs`: `RIG_RELEASE_VERSION`, `RIG_BUILD_DATE`, `RIG_BUILD_SHA`, `RIG_RUNTIME_VERSION`.

- [ ] **Step 1: Create the crate manifest and toolchain pin**

`rig-cli/Cargo.toml`:

```toml
[package]
name = "rig"
version = "0.0.0"
edition = "2021"
rust-version = "1.80"
publish = false

[[bin]]
name = "rig"
path = "src/main.rs"

[dependencies]
clap = { version = "4", features = ["derive"] }
clap_complete = "4"
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[dev-dependencies]
assert_cmd = "2"
predicates = "3"

[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = true
```

`rig-cli/rust-toolchain.toml`:

```toml
[toolchain]
channel = "stable"
components = ["clippy", "rustfmt"]
```

`rig-cli/.gitignore`:

```
/target
```

- [ ] **Step 2: Write the failing unit test for version formatting**

`rig-cli/src/core/version.rs`:

```rust
//! Build/version metadata baked at compile time by `build.rs`.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_release_build_and_commit_on_separate_lines() {
        let info = BuildInfo {
            version: "1.2.3",
            date: "2026-10-02T00:00:00Z",
            sha: "abc123",
        };
        assert_eq!(
            format_version(&info),
            "version: 1.2.3\nbuilt: 2026-10-02T00:00:00Z\ncommit: abc123"
        );
    }
}
```

`rig-cli/src/core/mod.rs`:

```rust
pub mod version;
```

- [ ] **Step 3: Run the test to verify it fails**

Run: `cargo test --manifest-path rig-cli/Cargo.toml formats_release_build_and_commit_on_separate_lines`
Expected: FAIL to compile — `cannot find type BuildInfo`, `cannot find function format_version`.

- [ ] **Step 4: Implement `BuildInfo` and `format_version`**

`rig-cli/src/core/version.rs` (full file):

```rust
//! Build/version metadata baked at compile time by `build.rs`.

/// Replace with the values baked by `build.rs`.
pub struct BuildInfo {
    pub version: &'static str,
    pub date: &'static str,
    pub sha: &'static str,
}

pub const BUILD_INFO: BuildInfo = BuildInfo {
    version: env!("RIG_RELEASE_VERSION"),
    date: env!("RIG_BUILD_DATE"),
    sha: env!("RIG_BUILD_SHA"),
};

pub fn format_version(info: &BuildInfo) -> String {
    format!("version: {}\nbuilt: {}\ncommit: {}", info.version, info.date, info.sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_release_build_and_commit_on_separate_lines() {
        let info = BuildInfo {
            version: "1.2.3",
            date: "2026-10-02T00:00:00Z",
            sha: "abc123",
        };
        assert_eq!(
            format_version(&info),
            "version: 1.2.3\nbuilt: 2026-10-02T00:00:00Z\ncommit: abc123"
        );
    }
}
```

- [ ] **Step 5: Add `build.rs` to bake metadata**

`rig-cli/build.rs`:

```rust
use std::path::Path;
use std::process::Command;
use std::{env, fs};

fn json_string_field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let after = &rest[colon + 1..];
    let q1 = after.find('"')?;
    let after_q = &after[q1 + 1..];
    let q2 = after_q.find('"')?;
    Some(after_q[..q2].to_string())
}

fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).current_dir(cwd).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn env_nonempty(key: &str) -> Option<String> {
    env::var(key).ok().filter(|s| !s.is_empty())
}

fn main() {
    for key in ["RIG_RELEASE_VERSION", "RIG_BUILD_DATE", "RIG_BUILD_SHA", "CI_COMMIT_SHA"] {
        println!("cargo:rerun-if-env-changed={key}");
    }

    let manifest = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    // rig-cli/ lives one level below the repo root.
    let root = Path::new(&manifest).parent().expect("repo root").to_path_buf();

    let version_file = root.join("VERSION");
    println!("cargo:rerun-if-changed={}", version_file.display());
    let runtime_pkg = root.join("runtime/package.json");
    println!("cargo:rerun-if-changed={}", runtime_pkg.display());

    let version = env_nonempty("RIG_RELEASE_VERSION")
        .or_else(|| fs::read_to_string(&version_file).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let date = env_nonempty("RIG_BUILD_DATE")
        .or_else(|| git(&root, &["show", "-s", "--format=%cI", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());

    let sha = env_nonempty("RIG_BUILD_SHA")
        .or_else(|| env_nonempty("CI_COMMIT_SHA"))
        .or_else(|| git(&root, &["rev-parse", "HEAD"]))
        .unwrap_or_else(|| "dirty".to_string());

    let runtime_version = fs::read_to_string(&runtime_pkg)
        .ok()
        .and_then(|text| json_string_field(&text, "version"))
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=RIG_RELEASE_VERSION={version}");
    println!("cargo:rustc-env=RIG_BUILD_DATE={date}");
    println!("cargo:rustc-env=RIG_BUILD_SHA={sha}");
    println!("cargo:rustc-env=RIG_RUNTIME_VERSION={runtime_version}");
}
```

- [ ] **Step 6: Minimal `main.rs` and `cli/run` so the crate builds**

`rig-cli/src/main.rs`:

```rust
// Phase 0 scaffolds public API that later phases consume (verbose/quiet output,
// color rules, error hints). Silence dead-code until those callers exist.
#![allow(dead_code)]

mod cli;
mod core;

fn main() {
    std::process::exit(cli::run());
}
```

`rig-cli/src/cli/mod.rs`:

```rust
mod dispatch;

pub use dispatch::run;
```

`rig-cli/src/cli/dispatch.rs`:

```rust
use crate::core::version::{format_version, BUILD_INFO};

/// Minimal entry point for Task 1. clap replaces this in Task 2.
pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();
    match argv.get(1).map(String::as_str) {
        Some("version") | Some("--version") | Some("-V") => {
            println!("{}", format_version(&BUILD_INFO));
            0
        }
        _ => {
            eprintln!("usage: rig version");
            2
        }
    }
}
```

- [ ] **Step 7: Run the unit test to verify it passes**

Run: `cargo test --manifest-path rig-cli/Cargo.toml formats_release_build_and_commit_on_separate_lines`
Expected: PASS (1 passed).

- [ ] **Step 8: Write the integration tests for `rig version`**

`rig-cli/tests/cli_version.rs`:

```rust
use assert_cmd::Command;

#[test]
fn version_subcommand_prints_three_lines() {
    let assert = Command::cargo_bin("rig").unwrap().arg("version").assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.starts_with("version: "), "got: {stdout:?}");
    assert!(stdout.contains("\nbuilt: "), "got: {stdout:?}");
    assert!(stdout.contains("\ncommit: "), "got: {stdout:?}");
}

#[test]
fn version_flags_match_the_subcommand() {
    for flag in ["--version", "-V"] {
        let assert = Command::cargo_bin("rig").unwrap().arg(flag).assert().success();
        let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
        assert!(stdout.starts_with("version: "), "{flag} got: {stdout:?}");
    }
}

#[test]
fn unknown_first_argument_is_a_usage_error() {
    Command::cargo_bin("rig").unwrap().arg("bogus").assert().code(2);
}
```

- [ ] **Step 9: Run the integration tests to verify they pass**

Run: `cargo test --manifest-path rig-cli/Cargo.toml --test cli_version`
Expected: PASS (3 passed). Before Step 6's `run()` existed the crate would not compile; the tests exercise the real entry point.

- [ ] **Step 10: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): scaffold Rust crate and bake version metadata"
```

---

### Task 2: Global flags, output model, and error model

**Files:**
- Create: `rig-cli/src/core/error.rs`
- Create: `rig-cli/src/core/output.rs`
- Modify: `rig-cli/src/core/mod.rs`
- Create: `rig-cli/src/cli/args.rs`
- Modify: `rig-cli/src/cli/mod.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Create: `rig-cli/tests/cli_global_flags.rs`

**Interfaces:**
- Consumes: `core::version::{BUILD_INFO, format_version}`.
- Produces:
  - `cli::args::GlobalArgs { json: bool, color: ColorWhen, verbose: u8, quiet: bool }`
  - `cli::args::ColorWhen { Auto, Always, Never }` (`ValueEnum`)
  - `core::output::Output { json, color, quiet, verbose }` with `from_global(&GlobalArgs) -> Output`, `print_json<T: Serialize>(&T)`, `human(&str)`, `error(&RigError)`
  - `core::error::RigError { message: String, hint: Option<String> }` with `new`, `with_hint`, `format() -> String`

- [ ] **Step 1: Write the failing unit tests for `RigError`**

`rig-cli/src/core/error.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_message_only() {
        assert_eq!(RigError::new("boom").format(), "error: boom");
    }

    #[test]
    fn formats_message_with_hint() {
        assert_eq!(
            RigError::with_hint("boom", "try again").format(),
            "error: boom\nhint: try again"
        );
    }
}
```

Declare the module so the test is compiled, in `rig-cli/src/core/mod.rs`:

```rust
pub mod error;
pub mod version;
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --manifest-path rig-cli/Cargo.toml error::tests`
Expected: FAIL to compile — `cannot find type RigError`.

- [ ] **Step 3: Implement `RigError`**

`rig-cli/src/core/error.rs` (full file):

```rust
use std::error::Error;
use std::fmt;

#[derive(Debug)]
pub struct RigError {
    pub message: String,
    pub hint: Option<String>,
}

impl RigError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None }
    }

    pub fn with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { message: message.into(), hint: Some(hint.into()) }
    }

    pub fn format(&self) -> String {
        match &self.hint {
            Some(hint) => format!("error: {}\nhint: {}", self.message, hint),
            None => format!("error: {}", self.message),
        }
    }
}

impl fmt::Display for RigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

impl Error for RigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_message_only() {
        assert_eq!(RigError::new("boom").format(), "error: boom");
    }

    #[test]
    fn formats_message_with_hint() {
        assert_eq!(
            RigError::with_hint("boom", "try again").format(),
            "error: boom\nhint: try again"
        );
    }
}
```

- [ ] **Step 4: Implement `Output` with a unit test for color resolution**

`rig-cli/src/core/output.rs`:

```rust
use std::io::{IsTerminal, Write};

use serde::Serialize;

use crate::cli::args::{ColorWhen, GlobalArgs};
use crate::core::error::RigError;

pub struct Output {
    pub json: bool,
    pub color: bool,
    pub quiet: bool,
    pub verbose: u8,
}

impl Output {
    pub fn from_global(global: &GlobalArgs) -> Self {
        let color = match global.color {
            ColorWhen::Always => true,
            ColorWhen::Never => false,
            ColorWhen::Auto => std::io::stdout().is_terminal(),
        };
        Self {
            json: global.json,
            color,
            quiet: global.quiet,
            verbose: global.verbose,
        }
    }

    pub fn print_json<T: Serialize>(&self, value: &T) {
        println!("{}", serde_json::to_string_pretty(value).expect("serialize json"));
    }

    pub fn human(&self, line: &str) {
        if !self.quiet {
            println!("{line}");
        }
    }

    pub fn error(&self, err: &RigError) {
        let text = err.format();
        if self.color {
            eprintln!("\x1b[31m{text}\x1b[0m");
        } else {
            eprintln!("{text}");
        }
        let _ = std::io::stderr().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(color: ColorWhen) -> GlobalArgs {
        GlobalArgs { json: false, color, quiet: false, verbose: 0 }
    }

    #[test]
    fn always_and_never_override_tty_detection() {
        assert!(Output::from_global(&global(ColorWhen::Always)).color);
        assert!(!Output::from_global(&global(ColorWhen::Never)).color);
    }
}
```

Do not declare `pub mod output;` yet: `Output` depends on `cli::args::GlobalArgs`, which does not exist until Step 5. Step 6 wires both modules.

- [ ] **Step 5: Add the clap global args**

`rig-cli/src/cli/args.rs`:

```rust
use clap::{ArgAction, Args, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Print machine-readable JSON instead of human text.
    #[arg(long, global = true)]
    pub json: bool,

    /// Colorize output.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    pub color: ColorWhen,

    /// Increase log verbosity (repeatable).
    #[arg(short = 'v', long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Suppress human output.
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,
}
```

`cli::args` and `core::output` are declared in Step 6 (together with `Cli`), so the crate compiles as one unit after this step.

- [ ] **Step 6: Wire `GlobalArgs` into a `Cli` parser and dispatch**

`rig-cli/src/cli/args.rs` (append):

```rust
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "rig", about = "SlopKit Rig CLI", disable_version_flag = true)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print release version, build date, and commit.
    Version,
}
```

`rig-cli/src/cli/mod.rs`:

```rust
pub mod args;
mod dispatch;

pub use dispatch::run;
```

`rig-cli/src/core/mod.rs`:

```rust
pub mod error;
pub mod output;
pub mod version;
```

`rig-cli/src/cli/dispatch.rs`:

```rust
use crate::cli::args::{Cli, Command};
use crate::core::output::Output;
use crate::core::version::{format_version, BUILD_INFO};

pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();

    if argv.get(1).map(String::as_str) == Some("--version")
        || argv.get(1).map(String::as_str) == Some("-V")
    {
        println!("{}", format_version(&BUILD_INFO));
        return 0;
    }

    let cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return err.exit_code();
        }
    };

    let out = Output::from_global(&cli.global);
    match cli.command {
        Some(Command::Version) => {
            if out.json {
                #[derive(serde::Serialize)]
                struct VersionJson<'a> {
                    version: &'a str,
                    built: &'a str,
                    commit: &'a str,
                }
                out.print_json(&VersionJson {
                    version: BUILD_INFO.version,
                    built: BUILD_INFO.date,
                    commit: BUILD_INFO.sha,
                });
            } else {
                println!("{}", format_version(&BUILD_INFO));
            }
            0
        }
        None => {
            // `rig` with no subcommand prints help (Task 3); for now, usage.
            use clap::CommandFactory;
            let _ = Cli::command().print_help();
            println!();
            0
        }
    }
}
```

- [ ] **Step 7: Write the failing integration tests for global flags**

`rig-cli/tests/cli_global_flags.rs`:

```rust
use assert_cmd::Command;

#[test]
fn json_global_flag_emits_json_for_version() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["version", "--json", "--color", "never"])
        .assert()
        .success();
    let value: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).unwrap();
    assert!(value["version"].is_string());
    assert!(value["built"].is_string());
    assert!(value["commit"].is_string());
}
```

- [ ] **Step 8: Run the tests**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: the `RigError` and `Output` unit tests PASS and `json_global_flag_emits_json_for_version` PASS. (ANSI-on-error behavior is exercised in Task 3 against the stub, which is the first command that emits an error through `Output`.)

- [ ] **Step 9: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): add global flags, output model, and error formatting"
```

---

### Task 3: Full command tree, `help`, and `completion`

**Files:**
- Modify: `rig-cli/src/cli/args.rs`
- Modify: `rig-cli/src/cli/dispatch.rs`
- Create: `rig-cli/src/cli/help.rs`
- Create: `rig-cli/src/cli/completion.rs`
- Create: `rig-cli/tests/cli_help.rs`
- Create: `rig-cli/tests/cli_stub.rs`
- Create: `rig-cli/tests/cli_completion.rs`

**Interfaces:**
- Consumes: `Cli`, `GlobalArgs`, `Output`, `RigError`, `BUILD_INFO`.
- Produces: the complete `Command` enum plus subcommand enums (`WorkspaceCmd`, `LayerCmd`, `AgentCmd`, `SessionCmd`, `RuntimeCmd`, `RepoCmd`, `CardCmd`, `SecretsCmd`, `ConfigCmd`) and `PublishArgs`. Every handler other than `Version`/`Help`/`Completion` returns the stub error.

- [ ] **Step 1: Write the failing integration test for the command tree**

`rig-cli/tests/cli_help.rs`:

```rust
use assert_cmd::Command;

const NOUNS: &[&str] = &[
    "workspace", "layer", "agent", "session", "runtime", "repo", "card", "secrets", "config",
];

#[test]
fn top_level_help_lists_every_noun() {
    let assert = Command::cargo_bin("rig").unwrap().arg("--help").assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    for noun in NOUNS {
        assert!(stdout.contains(noun), "help missing {noun}: {stdout}");
    }
    for verb in ["pull", "inspect", "publish", "attach", "shell", "nuke", "update"] {
        assert!(stdout.contains(verb), "help missing {verb}: {stdout}");
    }
}

#[test]
fn every_noun_has_help() {
    for noun in NOUNS {
        Command::cargo_bin("rig")
            .unwrap()
            .args([*noun, "--help"])
            .assert()
            .success();
    }
}

#[test]
fn help_subcommand_shows_a_topic() {
    let assert = Command::cargo_bin("rig").unwrap().args(["help", "layer"]).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("layer"), "got: {stdout}");
}
```

`rig-cli/tests/cli_stub.rs`:

```rust
use assert_cmd::Command;

#[test]
fn unimplemented_command_fails_loudly() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["inspect", "some-agent"])
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains("not implemented yet in the Rust CLI"),
        "got: {stderr:?}"
    );
}

#[test]
fn missing_required_argument_is_a_usage_error() {
    Command::cargo_bin("rig").unwrap().args(["pull"]).assert().code(2);
}

#[test]
fn no_arguments_prints_help_and_succeeds() {
    let assert = Command::cargo_bin("rig").unwrap().assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("Usage"), "got: {stdout}");
}

#[test]
fn color_always_adds_ansi_to_errors_and_never_does_not() {
    let plain = Command::cargo_bin("rig")
        .unwrap()
        .args(["--color", "never", "inspect", "x"])
        .assert()
        .code(1);
    let plain_err = String::from_utf8(plain.get_output().stderr.clone()).unwrap();
    assert!(!plain_err.contains('\u{1b}'), "got: {plain_err:?}");

    let colored = Command::cargo_bin("rig")
        .unwrap()
        .args(["--color", "always", "inspect", "x"])
        .assert()
        .code(1);
    let colored_err = String::from_utf8(colored.get_output().stderr.clone()).unwrap();
    assert!(colored_err.contains('\u{1b}'), "got: {colored_err:?}");
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test --manifest-path rig-cli/Cargo.toml --test cli_help --test cli_stub`
Expected: FAIL — the nouns/verbs are not in the help text and no stub behavior exists.

- [ ] **Step 3: Define the full command tree**

Replace `rig-cli/src/cli/args.rs` with:

```rust
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Print machine-readable JSON instead of human text.
    #[arg(long, global = true)]
    pub json: bool,

    /// Colorize output.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    pub color: ColorWhen,

    /// Increase log verbosity (repeatable).
    #[arg(short = 'v', long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Suppress human output.
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,
}

#[derive(Debug, Parser)]
#[command(name = "rig", about = "SlopKit Rig CLI", disable_version_flag = true)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print release version, build date, and commit.
    Version,
    /// Show help, optionally for one command.
    Help {
        #[arg(value_name = "COMMAND")]
        command: Option<String>,
    },
    /// Generate a shell completion script.
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Create and scaffold workspaces.
    Workspace {
        #[command(subcommand)]
        cmd: WorkspaceCmd,
    },
    /// Work with layers.
    Layer {
        #[command(subcommand)]
        cmd: LayerCmd,
    },
    /// Work with agents.
    Agent {
        #[command(subcommand)]
        cmd: AgentCmd,
    },
    /// Run and inspect sessions.
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    /// Manage the local runtime and saved runtimes.
    Runtime {
        #[command(subcommand)]
        cmd: RuntimeCmd,
    },
    /// Remove a published artifact from a registry.
    Repo {
        #[command(subcommand)]
        cmd: RepoCmd,
    },
    /// Preview business cards locally.
    Card {
        #[command(subcommand)]
        cmd: CardCmd,
    },
    /// Diagnose secrets.
    Secrets {
        #[command(subcommand)]
        cmd: SecretsCmd,
    },
    /// Show or change configuration.
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },

    /// Show metadata for a layer or agent ref/path.
    Inspect {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Download an agent or layer into the local store.
    Pull {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Build NARs and publish an artifact, or bulk-publish a catalog.
    Publish {
        #[command(flatten)]
        args: PublishArgs,
    },
    /// Attach stdin/stdout to a session's agent process.
    Attach {
        #[arg(value_name = "SESSION")]
        target: String,
    },
    /// Attach to a session shell.
    Shell {
        #[arg(value_name = "SESSION")]
        target: String,
        #[arg(long)]
        script: Option<String>,
        #[arg(long = "raw-secrets")]
        raw_secrets: bool,
    },
    /// Delete local rig state.
    Nuke {
        #[arg(long)]
        confirm: bool,
    },
    /// Download and run the latest installer.
    Update,
}

#[derive(Debug, Subcommand)]
pub enum WorkspaceCmd {
    /// Create an empty rig workspace.
    New {
        #[arg(value_name = "DIR")]
        dir: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum LayerCmd {
    /// Scaffold a new layer.
    New { name: String },
    /// List catalog and/or pulled layers.
    List {
        #[arg(long, conflicts_with = "pulled")]
        catalog: bool,
        #[arg(long, conflicts_with = "catalog")]
        pulled: bool,
    },
    /// Pull a published layer and add it to the workspace.
    Add {
        #[arg(value_name = "REF")]
        reference: String,
    },
    /// Delete a pulled layer.
    Remove {
        #[arg(value_name = "REF")]
        reference: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum AgentCmd {
    /// Scaffold a new agent.
    New { name: String },
    /// List catalog and/or pulled agents.
    List {
        #[arg(long, conflicts_with = "pulled")]
        catalog: bool,
        #[arg(long, conflicts_with = "catalog")]
        pulled: bool,
    },
    /// Build an agent with Nix.
    Build {
        #[arg(value_name = "AGENT")]
        agent: String,
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        system: Option<String>,
    },
    /// Delete a pulled agent.
    Remove {
        #[arg(value_name = "REF")]
        reference: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        runtime: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCmd {
    /// Create a session.
    Create {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        backend: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long = "workdir-host")]
        workdir_host: Option<String>,
        #[arg(long = "workdir-clone")]
        workdir_clone: Option<String>,
        #[arg(long = "workdir-persistent")]
        workdir_persistent: Option<String>,
        #[arg(long = "workdir-ref")]
        workdir_ref: Option<String>,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// List sessions.
    List {
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Show one session.
    Get {
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Suspend a session.
    Suspend {
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
    /// Resume a session.
    Resume {
        target: String,
        #[arg(long)]
        runtime: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RuntimeCmd {
    /// Start the local runtime.
    Start {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long, short = 'f')]
        foreground: bool,
    },
    /// Restart the background runtime.
    Restart,
    /// Stop the background runtime.
    Stop,
    /// Show whether the runtime is up.
    Status,
    /// Save a runtime and make it current.
    Login {
        url: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Switch the current runtime.
    Switch { name: Option<String> },
    /// List saved runtimes.
    List,
}

#[derive(Debug, Subcommand)]
pub enum RepoCmd {
    /// Delete a published artifact from a registry.
    Remove {
        target: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum CardCmd {
    /// Serve business cards locally.
    Serve {
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SecretsCmd {
    /// Run the secretspec check for an agent.
    Check { agent: String },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCmd {
    /// Show or change anonymous telemetry.
    Analytics {
        #[arg(value_parser = ["on", "off"])]
        action: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct PublishArgs {
    #[arg(value_name = "REF")]
    pub reference: Option<String>,
    #[arg(long, value_name = "REPO")]
    pub all: Option<String>,
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    #[arg(long)]
    pub system: Option<String>,
}
```

- [ ] **Step 4: Implement `help` rendering**

`rig-cli/src/cli/help.rs`:

```rust
use clap::CommandFactory;

use crate::cli::args::Cli;

/// Print top-level help, or the help for one first-level command.
pub fn print_help(command: Option<&str>) -> i32 {
    let mut root = Cli::command();
    match command {
        None => {
            let _ = root.print_long_help();
            println!();
            0
        }
        Some(name) => match root.find_subcommand_mut(name) {
            Some(sub) => {
                let _ = sub.print_long_help();
                println!();
                0
            }
            None => {
                eprintln!("error: unknown command '{name}'");
                1
            }
        },
    }
}
```

- [ ] **Step 5: Implement `completion`**

`rig-cli/src/cli/completion.rs`:

```rust
use clap::CommandFactory;
use clap_complete::{generate, Shell};

use crate::cli::args::Cli;

pub fn print_completion(shell: Shell) {
    let mut cmd = Cli::command();
    let name = cmd.get_name().to_string();
    generate(shell, &mut cmd, name, &mut std::io::stdout());
}
```

- [ ] **Step 6: Rewrite dispatch for the full tree and stubs**

`rig-cli/src/cli/dispatch.rs`:

```rust
use crate::cli::args::{Cli, Command};
use crate::cli::{completion, help};
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::version::{format_version, BUILD_INFO};

#[derive(serde::Serialize)]
struct VersionJson<'a> {
    version: &'a str,
    built: &'a str,
    commit: &'a str,
}

pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();

    if matches!(argv.get(1).map(String::as_str), Some("--version") | Some("-V")) {
        println!("{}", format_version(&BUILD_INFO));
        return 0;
    }

    let cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return err.exit_code();
        }
    };

    let out = Output::from_global(&cli.global);
    let invoked = argv.get(1).cloned().unwrap_or_default();

    match cli.command {
        None => help::print_help(None),
        Some(Command::Version) => {
            if out.json {
                out.print_json(&VersionJson {
                    version: BUILD_INFO.version,
                    built: BUILD_INFO.date,
                    commit: BUILD_INFO.sha,
                });
            } else {
                println!("{}", format_version(&BUILD_INFO));
            }
            0
        }
        Some(Command::Help { command }) => help::print_help(command.as_deref()),
        Some(Command::Completion { shell }) => {
            completion::print_completion(shell);
            0
        }
        Some(_) => {
            out.error(&RigError::new(format!(
                "'rig {invoked}' is not implemented yet in the Rust CLI"
            )));
            1
        }
    }
}
```

- [ ] **Step 7: Update `cli/mod.rs`**

`rig-cli/src/cli/mod.rs`:

```rust
pub mod args;
mod completion;
mod dispatch;
mod help;

pub use dispatch::run;
```

- [ ] **Step 8: Run the tests to verify they pass**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: all tests PASS, including `top_level_help_lists_every_noun`, `every_noun_has_help`, `help_subcommand_shows_a_topic`, `unimplemented_command_fails_loudly`, `missing_required_argument_is_a_usage_error`, and `no_arguments_prints_help_and_succeeds`.

- [ ] **Step 9: Write the failing completion test, then confirm it passes**

`rig-cli/tests/cli_completion.rs`:

```rust
use assert_cmd::Command;

#[test]
fn bash_completion_mentions_rig() {
    let assert = Command::cargo_bin("rig")
        .unwrap()
        .args(["completion", "bash"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("_rig"), "got: {stdout}");
}
```

Run: `cargo test --manifest-path rig-cli/Cargo.toml --test cli_completion`
Expected: PASS.

- [ ] **Step 10: Commit**

```bash
git add rig-cli
git commit -m "feat(rig-cli): add command tree, help, completion, and not-implemented stubs"
```

---

### Task 4: Native build script, metrics, and CI job

**Files:**
- Create: `scripts/build-rig-cli.sh`
- Create: `scripts/rig-cli-metrics.sh`
- Create: `rig-cli/tests/scripts_syntax.rs`
- Modify: `.gitlab-ci.yml`

**Interfaces:**
- Consumes: the `rig` binary built by `cargo build --release`.
- Produces: `scripts/build-rig-cli.sh [outdir]` (prints the binary path) and `scripts/rig-cli-metrics.sh` (prints binary path + size, and boot timings when `hyperfine` exists).

- [ ] **Step 1: Write the failing syntax test**

`rig-cli/tests/scripts_syntax.rs`:

```rust
use std::process::Command;

#[test]
fn shell_scripts_are_syntactically_valid() {
    for script in ["../scripts/build-rig-cli.sh", "../scripts/rig-cli-metrics.sh"] {
        let status = Command::new("bash")
            .args(["-n", script])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("run bash -n");
        assert!(status.success(), "{script} failed bash -n");
    }
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test --manifest-path rig-cli/Cargo.toml --test scripts_syntax`
Expected: FAIL — the scripts do not exist.

- [ ] **Step 3: Write the build script**

`scripts/build-rig-cli.sh`:

```bash
#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out_dir="${1:-$root/dist}"
mkdir -p "$out_dir"

cargo build --manifest-path "$root/rig-cli/Cargo.toml" --release
install -m 0755 "$root/rig-cli/target/release/rig" "$out_dir/rig"
printf '%s\n' "$out_dir/rig"
```

- [ ] **Step 4: Write the metrics script**

`scripts/rig-cli-metrics.sh`:

```bash
#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="$root/rig-cli/target/release/rig"

cargo build --manifest-path "$root/rig-cli/Cargo.toml" --release --quiet

if size="$(stat -c '%s' "$bin" 2>/dev/null)"; then
  :
else
  size="$(stat -f '%z' "$bin")"
fi
printf 'binary: %s (%s bytes)\n' "$bin" "$size"

if command -v hyperfine >/dev/null 2>&1; then
  hyperfine --warmup 3 "$bin version" "$bin --help"
else
  printf '%s\n' 'hyperfine not found; install it for boot-time measurement'
fi
```

- [ ] **Step 5: Make the scripts executable and run the test**

```bash
chmod +x scripts/build-rig-cli.sh scripts/rig-cli-metrics.sh
cargo test --manifest-path rig-cli/Cargo.toml --test scripts_syntax
```

Expected: PASS.

- [ ] **Step 6: Add the CI job**

Append to `.gitlab-ci.yml` (after the existing `publish-cli` job, before `publish-npm`):

```yaml
# Native Rust build of the rig CLI (cross-build artifacts land in the
# packaging plan). Runs the cargo test suite and records size/boot metrics.
build-rig-cli:
  stage: package
  tags:
    - nix
  needs:
    - set-version
  before_script:
    - |
      set -euo pipefail
      if command -v cargo >/dev/null 2>&1; then
        cargo --version
        exit 0
      fi
      export PATH="$HOME/.cargo/bin:$PATH"
      if ! command -v rustup >/dev/null 2>&1; then
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
          | sh -s -- -y --default-toolchain stable --profile minimal
      fi
      rustup toolchain install stable --profile minimal
      cargo --version
  script:
    - cargo test --manifest-path rig-cli/Cargo.toml
    - bash scripts/rig-cli-metrics.sh
    - bash scripts/build-rig-cli.sh dist
    - ls -lh dist/rig
  rules:
    - if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH
```

- [ ] **Step 7: Validate the YAML and scripts locally**

Run:

```bash
bash -n scripts/build-rig-cli.sh
bash -n scripts/rig-cli-metrics.sh
bash scripts/build-rig-cli.sh /tmp/rig-cli-dist
```

Expected: prints `/tmp/rig-cli-dist/rig`; `file /tmp/rig-cli-dist/rig` reports an ELF executable.

- [ ] **Step 8: Commit**

```bash
git add scripts/build-rig-cli.sh scripts/rig-cli-metrics.sh rig-cli/tests/scripts_syntax.rs .gitlab-ci.yml
git commit -m "build(rig-cli): add native build, metrics, and CI job"
```

---

### Task 5: Final verification

**Files:**
- Verify: `rig-cli/.gitignore` (created in Task 1) keeps `rig-cli/target/` untracked.

**Interfaces:**
- Consumes: everything from Tasks 1–4.
- Produces: a clean `git status` after a build, and a green `cargo test`/clippy/fmt suite.

- [ ] **Step 1: Build and check for untracked build output**

Run:

```bash
cargo build --manifest-path rig-cli/Cargo.toml --release
git status --porcelain
```

Expected: no `rig-cli/target/` entries. If any appear, add `rig-cli/target/` to the repository root `.gitignore`.

- [ ] **Step 2: Run the whole test suite**

Run: `cargo test --manifest-path rig-cli/Cargo.toml`
Expected: all tests PASS (version, error/output, global flags, help, stub, completion, scripts syntax).

- [ ] **Step 3: Run clippy and format checks**

Run:

```bash
cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path rig-cli/Cargo.toml -- --check
```

Expected: both succeed. If `cargo fmt --check` reports diffs, run `cargo fmt --manifest-path rig-cli/Cargo.toml` and re-run the check.

- [ ] **Step 4: Manual smoke test**

Run:

```bash
cargo run --quiet --manifest-path rig-cli/Cargo.toml -- version
cargo run --quiet --manifest-path rig-cli/Cargo.toml -- --help
cargo run --quiet --manifest-path rig-cli/Cargo.toml -- inspect foo; echo "exit=$?"
```

Expected: version prints three lines; help lists the nouns; the stub prints `error: 'rig inspect' is not implemented yet in the Rust CLI` and `exit=1`.

- [ ] **Step 5: Commit (only if this task changed files)**

If Step 1 required a `.gitignore` change:

```bash
git add .gitignore
git commit -m "chore(rig-cli): ignore Rust build output"
```

Otherwise there is nothing to commit for this verification task.

---

## Notes for the executor

- Work only inside the `rig-cli/` crate and the two new `scripts/*.sh` plus `.gitlab-ci.yml`. Do not modify or delete `rig/` — that happens in the cutover phase.
- Cross-compilation for `rig-linux-x64|arm64` and `rig-darwin-arm64|x64` (musl/`cargo-zigbuild`, Darwin via `osxcross`) is explicitly **out of scope** for this plan and gets its own packaging plan, because the spec defers the toolchain choice to planning.
- `RIG_RUNTIME_VERSION` is baked by `build.rs` but unused in this phase; the runtime supervisor (phase 1) reads it. Do not remove it.
- Keep `main` synchronous. Do not add `tokio` in this phase.
