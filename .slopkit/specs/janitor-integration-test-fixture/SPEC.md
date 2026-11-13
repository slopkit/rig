---
mr_iid: 77
---
# One fixture for the CLI integration tests

## Problem

`rig-cli/tests/common/mod.rs` is documented as the shared integration-test
fixture: a private HOME/data/config/cache tree per spawned `rig`, analytics off,
host env cleared. Half the suite does not use it.

- 26 `tests/cli_*.rs` binaries (plus `scripts_syntax.rs`). 12 call
  `common::rig`/`common::isolate`; 14 re-implement their own.
- 16 files define a local `fn rig(...)`: `cli_add`, `cli_analytics`,
  `cli_attach_info`, `cli_build`, `cli_card`, `cli_catalog_list`, `cli_config`,
  `cli_inspect`, `cli_new`, `cli_publish`, `cli_pull`, `cli_remove`,
  `cli_secrets`, `cli_session_basic`, `cli_session_create`, `cli_session_stub`.
- 13 files define a local `fn temp_dir(tag)`.
- The isolated env differs per file. `cli_add`, `cli_build`, `cli_card`,
  `cli_new`, `cli_publish`, `cli_pull` clear `RIG_RUNTIME_URL` and
  `RIG_RUNTIME_TOKEN`; `cli_catalog_list`, `cli_inspect` clear neither;
  `cli_config` sets its own `RIG_USER_CONFIG`; `cli_analytics` builds a
  counting-listener config and clears `COLLECTOR_*`; most set neither `HOME` nor
  `RIG_USER_CONFIG`.

The drift is already visible: three suites that *do* use `common` wrap it in a
local `rig()` only to add the `env_remove` calls `common::isolate` does not make
(`cli_attach_info`, `cli_session_basic`, `cli_session_create`). A host process
with `RIG_RUNTIME_TOKEN` set changes what those tests exercise, and the file that
wants the stricter list pays for it a second time.

## Why the current shape blocks change

The list of variables that must not leak into a `rig` process is one piece of
knowledge with fourteen owners. Adding a variable means editing every copy and
finding the ones that were missed: `RIG_RUNTIME_URL` and `RIG_RUNTIME_TOKEN`
reached some copies and not others. Changing the analytics kill switch, or
moving `RIG_USER_CONFIG`, has the same cost. A test that fails on one machine and
passes on another is what a skipped copy costs, and review cannot see it: each
copy is 20 lines of fluent builder.

## Target structure

`tests/common/mod.rs` is the only place a test spawns `rig`.

- `common::isolate(cmd, base)` clears the full list, including
  `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_CONFIG`, `KIT_CONFIG`,
  `COLLECTOR_ANALYTICS_INGEST_URL`, `COLLECTOR_ANALYTICS_WRITE_KEY`, and keeps
  pointing `RIG_USER_CONFIG` at an analytics-off file it writes itself.
- `common::rig(tag) -> Command` keeps its signature: unique tree, isolated env.
- `common::rig_at(base: &Path) -> Command` is new, for tests that need the
  directory (a `flake.nix`, a cwd to assert on).
- `common::rig_with_user_config(base, body) -> Command` is new, for the two
  suites whose subject is the user config (`cli_analytics`, `cli_config`): it
  writes `body` to the tree's user config and points `RIG_USER_CONFIG` at it.
- `common::temp_dir(tag)` keeps its counter-based uniqueness; no test file
  defines its own.
- No `fn temp_dir(...)` and no isolation copy of `fn rig(...)` survives in
  `tests/cli_*.rs`. Two suites build their own env on purpose because that env
  is their subject: `cli_nuke` (it asserts on the paths it deletes) and
  `cli_session_stub` (it plants `RIG_RUNTIME_TOKEN` and `RIG_ROOT` to reach a
  stub). Both start from `common::temp_dir` and `common`'s clear list. Any other
  suite sets one variable on the `Command` that `common` returns.

## Migration order

1. Extend `common::isolate`'s clear list and add `rig_at` and
   `rig_with_user_config`. This is the one commit that changes what every
   `common` test spawns; run the suite and record which tests move.
2. Drop the local `rig()` wrappers that only add `env_remove` calls
   (`cli_attach_info`, `cli_session_basic`, `cli_session_create`): with step 1
   they become unnecessary.
3. Move the six suites that already clear the same list, one commit each:
   `cli_add`, `cli_build`, `cli_card`, `cli_new`, `cli_publish`, `cli_pull`.
   Their local helpers differ from `common` only in not setting `HOME`. Read the
   assertions first: `cli_publish` and `cli_pull` assert on store paths and card
   bytes, not on `$HOME`.
4. Move the four that clear the smallest list: `cli_catalog_list`,
   `cli_inspect`, `cli_remove`, `cli_secrets`.
5. Move `cli_config` and `cli_analytics` onto `rig_with_user_config` last, since
   their subject is the config they write.
6. Delete `fn temp_dir` from every file as it moves; `cli_nuke` keeps its
   hand-built env but takes `common::temp_dir`.

## Risks

- Setting `HOME` for a suite that never had it can move a path a test asserts
  on: `cli_nuke` prints the paths it removes, and anything touching keyring or
  `~/.local/share` sees a different directory. Steps 3 and 4 keep each move
  reviewable against the assertions in that one file.
- `common::isolate` writes `user-config.toml` with analytics disabled. A suite
  that reads the user config must use `rig_with_user_config`, not `rig`.
- `cargo_bin("rig")` stays the only spawn path; the fixture must not change
  which binary runs.

## Non-goals

- No new tests, no new coverage, no assertion changes. A test that fails after a
  move is a fixture decision to revisit, not a bug to fix here.
- No behaviour change in the `rig` CLI. The environment a test process sees is
  the only thing that changes, and only where it was inconsistent before.
- Not touching `rig-cli/tests/e2e` or `scripts/test-rig-vms.sh`.

## Acceptance criteria

- `grep -l "fn temp_dir(" rig-cli/tests/*.rs` matches nothing outside
  `tests/common/mod.rs`, and the same holds for `fn rig(` apart from the two
  deliberate env builders named above.
- The list of variables a spawned `rig` must not inherit is written once, in
  `common::isolate`.
- Every existing test keeps its assertions and passes, except any whose
  isolation changed, which is called out in the commit that changes it.
- `cargo test --manifest-path rig-cli/Cargo.toml` passes.

## Proof

- `cargo test --manifest-path rig-cli/Cargo.toml` before and after each step,
  with the tests that move in step 1 named in the merge request.
- A `git diff --stat` that shows only deletions in `tests/cli_*.rs` plus the
  additions in `tests/common/mod.rs`.
- `grep -c "env_remove" rig-cli/tests/common/mod.rs` grows by the variables the
  local copies were clearing.
