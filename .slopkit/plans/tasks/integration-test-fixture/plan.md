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

`rig-cli/tests/common/mod.rs` is the shared fixture, and it clears less than its callers need: `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS`, `RIG_CONFIG`, `RIG_VERSION` and both `COLLECTOR_ANALYTICS_*` names survive into a spawned `rig`. Sixteen test binaries declare a private `fn rig(...)`, thirteen a private `fn temp_dir(tag)`, and each clears a different subset — `grep -n env_remove rig-cli/tests/*.rs` shows the nine-line copies that also clear the runtime pair next to the three-line copies that only clear `RIG_ROOT`/`KIT_ROOT`/`AGENTFILE_ROOT`. Three suites wrap the fixture only to add the clears the fixture is missing.

The cost is already observable: with `RIG_RUNTIME_TOKEN` exported in the developer's shell, a session test exercises something other than the code under test, and the suite's verdict depends on the shell. Adding the next variable means finding fourteen copies, and a missed copy is invisible in review because each copy is fluent builder that looks like its neighbours. None of the copies sets `HOME`, so a suite whose `rig` touches user state outside the `RIG_*` directories writes into the real home.

## In scope

- The fixture's isolation applies one clear list, written once: `RIG_DATA_DIR`/`KIT_DATA_DIR` and the config and cache equivalents are overwritten; `RIG_CONFIG`, `KIT_CONFIG`, `RIG_USER_CONFIG`, `KIT_USER_CONFIG`, `RIG_ROOT`, `KIT_ROOT`, `AGENTFILE_ROOT`, `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS`, `RIG_VERSION`, `COLLECTOR_ANALYTICS_INGEST_URL` and `COLLECTOR_ANALYTICS_WRITE_KEY` are removed; `HOME` is set inside the tree.
- Analytics stays off by default: isolation writes a user config with analytics disabled inside the tree it owns and points `RIG_USER_CONFIG` at it.
- The fixture serves the three shapes a suite needs beyond "give me a command": a command for a fresh tree, a command for a tree the test already has, and a command whose user config is a body the test supplies — plus base isolation applied to a command a suite built for itself.
- Every test binary in `rig-cli/tests` takes its `rig` command and its temp directory from the fixture, except the nuke suite and the session-stub suite, which keep hand-built environments on top of the fixture's tree and base isolation.
- Unique temp trees per test invocation, including two tests in one binary that pass the same tag.

## Out of scope

- Any change in what the CLI does or reads; only the environment a test process sees changes.
- New tests, new assertions, or a test for the fixture itself.
- `tests/e2e`, `scripts/test-rig-vms.sh`, and the `runtime-rs` suite.
- A deny-list lint or CI grep that forbids local helpers.
- The way a test starts the binary: `assert_cmd`'s `cargo_bin("rig")` stays the only spawn path.

## Risks and unknowns

- **Setting `HOME` moves paths a test already prints or asserts.** The nuke suite prints each path it deletes; a suite with a hard-coded `/home/<user>` prefix would now print the tree's home instead. Exposed by the full suite run, which is where a path assertion shows as a mismatch. Fallback: the assertion is corrected to the tree's path — an assertion on the host home is the defect this task removes. If a suite's subject genuinely needs a fixed `HOME`, that suite is named in the MR with its reason.
- **Widening the clear list changes what the twelve existing fixture users spawn** before any suite moves. Exposed by the suite run on the isolated first commit. Fallback: a test whose result changes between the two commits names the fixture decision it depends on in the MR; it is not loosened silently.
- **The clear list can be incomplete in a way no test shows.** A variable the CLI reads today and the list does not carry would keep leaking and the suite still passes. Exposed by comparing the list against every env lookup in `rig-cli/src` for names that redirect state, config, cache, endpoints, or analytics. Fallback: the missing name joins the same commit, since a second commit would hide it.
- **`RIG_CONFIG_DIR`/`KIT_CONFIG_DIR` are read by nuke today** while the spec removes `RIG_CONFIG`/`KIT_CONFIG`. Both spellings are cleared and both directory names are overwritten, so a rename cannot reopen the leak.

## Dependencies

None. This is the only plan for this spec and it can start immediately.

## Approach

Two commits in one MR, in the order the spec fixes, because the second must be bisectable to a suite move rather than to a fixture change:

1. The fixture gains the full clear list, `HOME`, and the helpers that return a command for a tree the caller owns or for a user-config body the caller supplies, while the existing `rig(tag)` signature and behaviour stay. Nothing else changes in this commit, so any suite whose result moves has one candidate cause.
2. The test binaries lose their local helpers: each one takes the fixture's command and sets at most the variable it is actually testing. Suites whose subject is the user config call the config helper instead of hand-writing a `Command`; suites that assert on paths call the tree helper; the nuke and session-stub suites keep their hand-built environment on top of the fixture's tree and base isolation.

Rejected: a per-suite macro or builder type — the fixture already returns `assert_cmd::Command`, and a wrapper would hide the `env`/`env_remove` line a reviewer needs to see. Rejected: leaving the three wrapper suites alone — once the list is complete they only re-add clears the fixture already makes.

## Acceptance criteria

- A test that asks the fixture for a `rig` command gets a process whose `HOME`, data, config and cache paths are inside its own temporary tree, and which cannot see any host value of the variables in scope — with `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS`, `RIG_VERSION`, `RIG_ROOT`, `KIT_ROOT`, `AGENTFILE_ROOT`, `RIG_CONFIG`, `RIG_USER_CONFIG` and both `COLLECTOR_ANALYTICS_*` exported in the shell, the spawned command behaves as it does in a clean shell.
- A spawned `rig` in a test never reaches a telemetry collector, even with `COLLECTOR_ANALYTICS_INGEST_URL` and `COLLECTOR_ANALYTICS_WRITE_KEY` exported, unless the test supplied a user config that enables it.
- A test that needs the directory itself (planting a `flake.nix` or a `config.toml`, or asserting on a path `rig` prints) gets an isolated command for a tree it created, and the path it asserts is inside that tree.
- A test whose subject is the user config gets a command pointing at a file containing the body it passed; when it passes no body the path is defined but the file is absent, so the default-with-no-user-config case stays assertable.
- No test binary in `rig-cli/tests` declares its own `rig` or temp-directory helper, and no suite builds a `Command` environment by hand — except the nuke and session-stub suites, which set only the variables they assert on.
- Every test requires a unique tree per invocation: two tests in one binary that pass the same tag cannot share a directory.
- The suite's assertions are the ones it had before. Nothing is loosened, skipped, or marked `#[ignore]`, and the CLI's behaviour is unchanged.
- A test author adding a variable to the clear list edits one place, and the diff of a migrated suite reads as "take the fixture's command, set the one variable under test".

## Proof

- `cargo test -p rig-cli` on the default branch before the change and on the MR branch after it, both green — the suite is the proof, so the job log for each is the evidence.
- The suite run once more with `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `COLLECTOR_ANALYTICS_INGEST_URL` and `COLLECTOR_ANALYTICS_WRITE_KEY` exported in the shell. Green there is the external check that isolation holds; a test that only passed because a variable was absent fails at this step.
- The suite run after the first commit and after the second, from the same branch, so the MR shows whether widening the list moved anything on its own.
- The whole-suite diff for assertion changes: the MR states that no assertion was loosened, and the diff of each migrated suite shows the local helper leaving and nothing else about the assertions changing.
- `rg -n "fn rig\(|fn temp_dir\(" rig-cli/tests` finds nothing outside the fixture, and the only remaining hand-built environments are the two named suites.
- A spot check of a migrated session suite run with `RIG_RUNTIME_TOKEN` exported: it reaches its stub or fails to, exactly as in a clean shell.

## Open decisions

None. The spec settles the clear list, the default analytics state, and the two suites that keep a hand-built environment.
