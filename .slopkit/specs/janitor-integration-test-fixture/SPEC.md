---
mr_iid: 77
---
# One fixture for the CLI integration tests

## Problem statement

`rig-cli/tests/common/mod.rs` exists to give every spawned `rig` a private
HOME, data, config and cache tree with analytics off. Half the suite ignores
it.

- 26 `cli_*.rs` test binaries. 12 use the fixture. 16 declare their own
  `fn rig(...)` and 13 their own `fn temp_dir(...)`.
- Every local copy clears a different set of host variables. Six clear
  `RIG_RUNTIME_URL` and `RIG_RUNTIME_TOKEN`. Six clear only `RIG_ROOT`,
  `KIT_ROOT` and `AGENTFILE_ROOT`. Two set `RIG_USER_CONFIG` themselves. None
  of the copies clears `RIG_CONFIG`, `KIT_CONFIG`,
  `COLLECTOR_ANALYTICS_INGEST_URL` or `COLLECTOR_ANALYTICS_WRITE_KEY`.
- Three suites that do use the fixture wrap it in a local `rig()` only to add
  the `env_remove` calls the fixture is missing. The stricter list is written
  twice, and the fixture's own users get the weaker one.

What that costs:

- A machine with `RIG_RUNTIME_TOKEN` exported changes what the session tests
  exercise. They pass or fail on something other than the code under test.
- Adding the next variable to the list means editing fourteen copies and
  finding the ones that were skipped. A skipped copy passes on one machine and
  fails on another, and review cannot see it: each copy is fifteen lines of
  fluent builder that looks like its neighbours.
- The copies never set `HOME`, so a suite whose `rig` touches user state
  outside the `RIG_*` directories writes into the developer's real home.

## Solution

Every integration test asks one shared fixture for its `rig` command. The
fixture owns the temp tree and the complete list of host variables a spawned
`rig` must not inherit, so that list is written once. A suite that needs a
different environment or a config file of its own asks for the helper that
changes exactly that, and the diff shows it.

## Delivery shape

- Size: small
- Shape: single-task, one `kit::task` MR
- Rationale: one mechanical sweep across the test binaries with a single proof
  (`cargo test` on `rig-cli`). No CLI behaviour changes and no new tests, so a
  task per suite would cost more agent loops than the sweep it removes.

## User stories

1. As a test author, I want one place that decides what a spawned `rig`
   inherits, so adding a variable is one edit instead of a search through
   fourteen copies.
2. As the person running the suite, I want identical isolation for every test,
   so an exported token or collector URL in my shell cannot change what a test
   exercises.
3. As a reviewer, I want a migrated suite to read "take the fixture command,
   set the one variable under test", so a suite that skipped the fixture is
   visible in the diff.

## Implementation decisions

- **One clear list.** The fixture's isolation helper removes the variables
  that change where state lands or which endpoint a test reaches:
  `RIG_DATA_DIR`/`KIT_DATA_DIR` and the config and cache equivalents are
  overwritten, while `RIG_CONFIG`, `KIT_CONFIG`, `RIG_USER_CONFIG`,
  `KIT_USER_CONFIG`, `RIG_ROOT`, `KIT_ROOT`, `AGENTFILE_ROOT`,
  `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS`,
  `RIG_VERSION`, `COLLECTOR_ANALYTICS_INGEST_URL` and
  `COLLECTOR_ANALYTICS_WRITE_KEY` are removed. `HOME` is set. Nothing else is
  cleared: a variable the CLI does not read is not the fixture's business.
- **Analytics off by default.** Isolation writes a user config with analytics
  disabled inside the tree it owns and points `RIG_USER_CONFIG` at it. That
  stays the default, because a test that spawns `rig` must not reach the
  collector.
- **The fixture can return the tree.** Two kinds of suite need more than a
  command: one plants a `flake.nix` or a `config.toml`, the other asserts on
  paths. One helper gives a `rig` command for a tree it created, another takes
  a tree the test already has and returns an isolated command for it.
- **Config-writing suites get their own helper.** A helper takes the tree and
  an optional user-config body. A body is written and pointed at. No body means
  the path exists in the tree but the file is absent, which one suite needs to
  assert the default when no user config is present. Suites whose subject is
  the config file pick this helper instead of hand-building a `Command`.
- **Two suites keep a hand-built environment on purpose.** The nuke suite
  asserts on the paths it deletes, and the session-stub suite plants a token
  and a root to reach its stub. Both take the temp tree and the base isolation
  from the fixture, then set the variables they assert on. Every other suite
  sets at most one variable on the command the fixture returns.
- **Uniqueness comes from one counter.** A per-process counter plus the pid,
  not the pid alone, so two tests that share a tag in one binary cannot land in
  the same directory.
- **The spawn path does not change.** `assert_cmd`'s `cargo_bin("rig")` stays
  the only way a test starts the binary.

## Testing decisions

- No new tests and no new assertions. The suite itself is the proof, because
  each migrated test still asserts what it asserted before.
- The whole `rig-cli` suite runs green before the sweep and after it. A test
  whose result changes is a fixture decision to revisit, named in the merge
  request that changes it, not quietly loosened.
- The isolation is also checked from the outside: run the suite once with
  `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `COLLECTOR_ANALYTICS_INGEST_URL` and
  `COLLECTOR_ANALYTICS_WRITE_KEY` exported in the shell. A test that only
  passed because the variable was absent fails there.
- The fixture needs no test of its own: a broken clear list shows up as a suite
  that reaches a real runtime or a real collector.

## Out of scope

- Any change in how the CLI behaves. Only the environment a test process sees
  changes, and only where it was already inconsistent.
- New coverage, new assertions, or a new test for the fixture.
- The end-to-end harness that boots VMs and runs the built binary
  ([`tests/e2e`](../../../tests/e2e) and
  [`scripts/test-rig-vms.sh`](../../../scripts/test-rig-vms.sh)), and the
  `runtime-rs` test suite.
- A deny-list lint or CI grep that forbids local helpers. It cannot see a copy
  that clears a different subset, which is the failure being removed here.

## Further notes

- Order matters in one place: widening the shared clear list changes what
  every suite that already uses the fixture spawns, before any suite moves.
  That change goes first, on its own, so a test that moves after it has one
  candidate cause. The rest of the order is the plan's to choose.
- The three wrapper suites exist because the fixture was weaker than they
  needed. Once the list is complete the wrappers are pure noise, so they go
  early and cheaply.
- Risk worth naming before the sweep starts: setting `HOME` for a suite that
  never had it can move a path a test prints or asserts on, and the nuke suite
  prints the paths it deletes.
