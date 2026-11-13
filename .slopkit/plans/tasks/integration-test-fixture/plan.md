---
title: Every rig-cli integration test spawns rig through one fixture
status: "status::draft"
kind: task
spec: janitor-integration-test-fixture
source_mr_iid: 77
split_from_mr_iid: 77
mr_iid: 78
---
# Every `rig-cli` integration test spawns `rig` through one fixture

**Outcome:** the shared integration-test fixture owns the temp tree and the complete set of host variables a spawned `rig` must not inherit, and every `rig-cli` test binary takes its command from it — no local `fn rig(...)`, no local `fn temp_dir(...)`, no hand-built environment outside the two suites that assert on one.
**Spec:** `.slopkit/specs/janitor-integration-test-fixture/SPEC.md`.

## Problem and evidence

`rig-cli/tests/common/mod.rs` is the shared fixture, and it clears less than its callers need.

Counted on this branch (`rig-cli/tests/cli_*.rs`): 26 test binaries, 12 include the fixture, 16 declare a private `fn rig(...)`, 13 a private `fn temp_dir(tag)`. Three of the 16 are fixture users that wrap it to add clears it lacks (`cli_attach_info.rs`, `cli_session_basic.rs`, `cli_session_create.rs`). Each local copy clears a different subset: `cli_build.rs` clears `RIG_CONFIG`/`RIG_USER_CONFIG`/`RIG_RUNTIME_URL`/`RIG_RUNTIME_TOKEN` and the three `*_ROOT` names; `cli_config.rs` clears only `KIT_USER_CONFIG`; `cli_analytics.rs` clears the collector pair and `RIG_VERSION` but not the runtime pair. None sets `HOME`, so a spawned `rig` in those 14 binaries resolves `$HOME/.local/bin/nix`, `$HOME/.local/share/rig` and `~/.cache/rig` against the developer's real home.

The cost is already observable. With `RIG_RUNTIME_TOKEN` or `RIG_RUNTIME_PORT` exported in the developer's shell, a session test exercises something other than the code under test — a supervisor started by the test binds a port the shell chose, or connects through a runtime URL it did not ask for. The suite's verdict depends on the shell.

Adding the next variable means editing up to sixteen copies, and a missed copy is invisible in review because each copy is a fluent builder that looks like its neighbours.

The clear list the spec asks for is not provably complete from reading the copies, so this plan carries the check the spec names as the risk: every env read in the crates the spawned binary links. `rig-cli` is package `rig` and links `runtime-rs/crates/rig-core`, so the list lives across both. That audit found names the spec's enumeration misses (below, under *Isolation set*), and it also confirmed the ones it carries are real: `RIG_CONFIG`/`KIT_CONFIG` are read by `find_kit_config` as a workspace-config **file** override, `RIG_USER_CONFIG` by the analytics config path, `COLLECTOR_ANALYTICS_INGEST_URL`/`WRITE_KEY` by the dispatcher with precedence over the config file.

## In scope

**Isolation set**, one list, written once. The rule it follows: clear every name the spawned binary *reads at runtime* to pick state, config, cache, endpoint, credential, or executable, and overwrite the directory names it honours; leave out name-only matches and values baked at compile time.

- Overwritten into the tree: `HOME`, `RIG_DATA_DIR`, `RIG_CONFIG_DIR`, `RIG_CACHE_DIR` (and the `KIT_*` spellings of the three directories removed).
- Removed as the spec lists them: `RIG_CONFIG`, `KIT_CONFIG`, `RIG_USER_CONFIG`, `KIT_USER_CONFIG`, `RIG_ROOT`, `KIT_ROOT`, `AGENTFILE_ROOT`, `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS`, `RIG_VERSION`, `COLLECTOR_ANALYTICS_INGEST_URL`, `COLLECTOR_ANALYTICS_WRITE_KEY`.
- Removed because the audit found they redirect the same things and no suite sets them deliberately: `RIG_RUNTIME_PORT`, `RIG_RUNTIME_PLAIN`, `RIG_TLS_CERT`, `RIG_TLS_KEY` (and their `KIT_*` spellings — the local-runtime supervisor takes a bound port, plaintext flag and cert paths from these, so an exported one changes what a session test launches); `RIG_NIX_CACHE_DIR` and `XDG_CACHE_HOME` (the nix cache resolves `RIG_NIX_CACHE_DIR` → `XDG_CACHE_HOME/rig/nix-cache` → `$HOME/.cache/rig/nix-cache` and does **not** consult `RIG_CACHE_DIR`, so `HOME` alone does not contain it); `RIG_RUNTIME_CONNECT` (the runtime-book path override, currently read into `Paths` with no consumer — one line now, so wiring it later does not reopen the leak); `RIG_RUNTIME_BIN` and `RIG_RUNTIME_DOWNLOAD_URL` (which runtime executable a launched session uses, and where it is fetched from); `NIX` and `RIG_NIX_BIN` (binary selection precedes `PATH`).
- Deliberately not cleared, so a reviewer sees the audit is closed: `RIG_BUILD_SHA`, `RIG_BUILD_DATE`, `RIG_RELEASE_VERSION`, `RIG_RUNTIME_VERSION` are `env!` compile-time values; `RIG_BIN`, `RIG_NIX_HOME`, `NP_LOCATION` are read only by the nuke path list and the nuke suite sets them; `RIG_ACP_PING_MS` is a protocol knob, not state.
- Analytics stays off by default: the fixture writes a user config with analytics disabled inside the tree it owns and points `RIG_USER_CONFIG` at it.
- Four shapes beyond "give me a command": a command for a fresh tree; a command for a tree the test already created; a command whose user-config body the test supplies, with no body meaning a path in the tree and no file written; and the base isolation applied to a command the suite built itself.
- Every test binary takes its `rig` command and its temp directory from the fixture. The nuke suite and the session-stub suite keep hand-built environments **on top of** the fixture's tree and base isolation, setting only the variables they assert on.
- Unique temp trees per invocation, including two tests in one binary that pass the same tag.

## Out of scope

- Any change in what the CLI does or reads; only the environment a test process sees changes.
- New tests, new assertions, or a test for the fixture itself.
- `tests/e2e`, `scripts/test-rig-vms.sh`, and the `runtime-rs` suite.
- A deny-list lint or CI grep that forbids local helpers, and an `env_clear()`-based fixture: no test sets `PATH`, and the spawned `rig` needs the host's `nix`, `git` and `bwrap`, so clearing everything moves the problem into an allow-list and hides which variable a test depended on.
- The way a test starts the binary: `assert_cmd`'s `cargo_bin("rig")` stays the only spawn path.

## Risks and unknowns

- **The no-body config helper must not write the analytics-disabling default.** `cli_config` asserts the user config file is *absent* (`!dir.join("config.toml").exists()`) after `rig config analytics`. If the helper always writes the default config, that case stops being assertable, and the command in that test runs with analytics enabled-by-default — safe only because the clear list removes the collector pair. Exposed by the `cli_config` suite. Fallback: the helper takes absence as the default and the fixture's analytics-off config is written only for the shapes that take no body of their own.
- **Setting `HOME` moves paths a test prints.** `cli_nuke` asserts on `removed <path>` lines. No test contains a `/home/` or `/root/` literal (checked), and the nuke suite already sets `HOME` and every directory explicitly, so the residual exposure is a path derived from a `HOME` default. Exposed by the full-suite run; a mismatch is an assertion on the host home, which is the defect this task removes. Fallback: the suite's assertion moves to the tree, and the MR names it.
- **Widening the clear list changes what the twelve existing fixture users spawn** before any suite moves. Exposed by running the suite on the first commit alone. Fallback: a test whose result moves names the fixture decision it depends on in the MR; it is not loosened silently.
- **The list can be incomplete in a way no test shows.** The audit above is the mitigation, but it is a reading of the source, and the next commit to `rig-cli` or `rig-core` can add a name the list does not carry. A test that keeps leaking still passes. Exposed by the export run in Proof, whose cache check is observational rather than "did it go green". Fallback: the missing name joins the same commit, since a second commit hides it.
- **`clippy --all-targets -- -D warnings` covers test targets.** The fixture is compiled into each binary, so a helper used by one binary and not another must not trip `dead_code`, and a migrated suite must not leave an unused import behind. Exposed by the lint pass the `test` job runs before `cargo test`. Fallback: the module keeps its `dead_code` allow; the unused import goes.
- **`cargo_bin("rig")` needs the binary built by the test profile.** A targeted run of one test binary is the fast feedback loop, but it does not prove the other 25 compile against the fixture. Exposed by running the whole manifest, which is what Proof asks for.

## Dependencies

None. This is the only plan for this spec and it can start immediately.

## Approach

Two commits in one MR, in the order the spec fixes, because the second must be bisectable to a suite move rather than to a fixture change:

1. The fixture gains the isolation set above, `HOME` inside the tree, and the four shapes, while the existing `rig(tag)` signature and behaviour stay. Nothing else changes in this commit, so any suite whose result moves has one candidate cause.
2. The test binaries drop their local helpers. Each takes the fixture's command and sets at most the one variable it is testing. Suites whose subject is the user config ask for the config-body shape instead of hand-writing a `Command`; suites that assert on paths ask for the tree shape; the nuke and session-stub suites keep their hand-built environment on top of the fixture's tree and base isolation.

Isolation is applied in one helper that both the command shape and the tree shape go through, so a suite that supplies its own tree cannot get a weaker list than one that does not.

Rejected: a per-suite macro or builder type, because the fixture already returns `assert_cmd::Command` and a wrapper hides the `env`/`env_remove` line a reviewer needs to see. Rejected: leaving the three wrapper suites alone, since once the list is complete they only re-add clears the fixture already makes. Rejected: `env_clear()` (see *Out of scope*).

## Acceptance criteria

- A test that asks the fixture for a `rig` command gets a process whose `HOME`, data, config and cache paths are inside its own temporary tree, and which cannot see any host value of the names in the isolation set — with `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS`, `RIG_RUNTIME_PORT`, `RIG_VERSION`, `RIG_ROOT`, `KIT_ROOT`, `AGENTFILE_ROOT`, `RIG_CONFIG`, `RIG_USER_CONFIG`, `RIG_NIX_CACHE_DIR`, `XDG_CACHE_HOME` and both `COLLECTOR_ANALYTICS_*` exported in the shell, the spawned command behaves as it does in a clean shell.
- A spawned `rig` in a test never reaches a telemetry collector and never writes the nix cache outside its tree, even with the collector pair and `RIG_NIX_CACHE_DIR` exported, unless the test supplied a user config that enables telemetry.
- A test that starts a local runtime binds a port and uses a runtime executable of its own choosing, not one the developer's shell exported.
- A test that needs the directory itself gets an isolated command for a tree it created, and a path it plants or asserts is inside that tree; a test that hands the fixture a tree it already built gets the same isolation as one that takes a fresh tree.
- A test whose subject is the user config gets a command pointing at a file containing the body it passed; when it passes no body, the path is inside the tree and no file exists there, so the default-with-no-user-config case stays assertable.
- No test binary in `rig-cli/tests` declares its own `rig` or temp-directory helper, and no suite builds a `Command` environment by hand — except the nuke and session-stub suites, which set only the variables they assert on.
- Two tests in one binary that pass the same tag get different trees.
- The suite's assertions are the ones it had before. Nothing is loosened, skipped, or marked `#[ignore]`, and the CLI's behaviour is unchanged.
- A test author adding a variable to the isolation set edits one place, and the diff of a migrated suite reads as "take the fixture's command, set the one variable under test".

## Proof

- `cargo test --manifest-path rig-cli/Cargo.toml` on the MR branch after the first commit and after the second, from the same branch, both green, plus the same command on the default branch before the change. The package is named `rig`, so `-p rig-cli` does not resolve; the manifest path is what CI runs.
- The same suite once more with `RIG_RUNTIME_URL=http://127.0.0.1:1`, `RIG_RUNTIME_TOKEN=leak`, `RIG_RUNTIME_PORT=1`, `RIG_VERSION=9.9.9` and both `COLLECTOR_ANALYTICS_*` exported. A dead URL and port 1 make a suite that still reads them fail loudly instead of passing quietly.
- The cache check, which green alone cannot prove: run the suite with `RIG_NIX_CACHE_DIR` and `XDG_CACHE_HOME` pointed at fresh empty directories, then list them. Anything a test wrote there is a leak the clear list missed.
- `rg -n "fn rig\(|fn temp_dir\(" rig-cli/tests` finds nothing outside `common/mod.rs`, and `rg -n "Command::cargo_bin" rig-cli/tests` finds only the fixture plus `cli_nuke.rs` and `cli_session_stub.rs`.
- The lint pass CI runs first, `cargo clippy --manifest-path rig-cli/Cargo.toml --all-targets -- -D warnings` and `cargo fmt --manifest-path rig-cli/Cargo.toml --all -- --check`, green — this is where a migrated suite's unused import or a helper that only some binaries use would show.
- The whole-suite diff for assertion changes: the MR states that no assertion was loosened, and each migrated suite's diff shows the local helper leaving with the assertions otherwise untouched.
- The audit's result is restated in the MR: the isolation set, the names left out and why. That is the reviewable claim that the list is complete, and the next person adding a variable has the rule rather than a search.

## Open decisions

None. The spec settles the clear list's intent, the default analytics state, and the two suites that keep a hand-built environment; this plan records what the audit added to that list so the addition is visible in review rather than discovered later.
