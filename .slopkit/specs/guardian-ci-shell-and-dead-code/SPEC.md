---
mr_iid: 144
---
# CI shell in scripts, and five protector expectations gone

## Problem statement

`.protector/expect.nix` waives 178 violations. Most are noise a sweep can take
later (95 dead `self`/`lib` lambda patterns in layer and agent flakes, 76 files
that nixfmt would reformat). Five of them are not noise, and today's guardian
review takes those.

Two waive the gitlab-ci policies on `.gitlab-ci.yml`. The file still carries
seven multi-line `- |` script bodies and a multi-line `before_script` block, so
the shell that runs with `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and the
push deploy token is embedded in YAML, outside the files shellcheck reads. The
`gitlab-ci/shellcheck` finding sits under an expectation entry, so nobody has
had to fix it, and a reader of a YAML diff cannot see which shell line it
names.

Two waive unused crates. `rig-cli/Cargo.toml` declares `hmac = "0.12"` and no
file under `rig-cli/src` or `rig-cli/tests` names `hmac`; the digest work in
the CLI is `sha2` and `hex`. `runtime-rs/crates/rig-core/Cargo.toml` declares
`flate2 = "1"` and nothing under `runtime-rs/crates/rig-core/src` names it
either. Both are compiled into the workspace dependency graph and counted by
advisory scanners for nothing.

The fifth waives a dead binding in the agent option schema. The file
`modules/agent/options.nix` opens with a `let` that imports `layer.nix` into
`layerType` and never uses it, and `options.nix` is imported by every layer and
agent evaluation.

## Solution

`.gitlab-ci.yml` holds no multi-line shell. Each embedded body becomes a script
under `scripts/ci/` in the shape the folder already uses, and the YAML calls it
in one line. The jobs write the same files, export the same variables and exit
the same way. The shellcheck finding is fixed in the script file where it is
visible.

The two unused crates leave their manifests, and the dead binding leaves the
option schema. Each of the five expectation entries is deleted, not moved.

## Delivery shape

- Size: small
- Shape: single task, or one task per item if the implementer prefers smaller reviews
- Rationale: two CI-shell items share one refactor of `.gitlab-ci.yml`; the other three are one-line edits in three files. Every edit is behaviour-preserving.

## User stories

1. As a reviewer of a CI change, I want the shell each job runs in a file under `scripts/ci/`, so a diff shows the shell change and shellcheck can read it.
2. As the person holding the deploy and publish credentials, I want the shell that runs beside them free of shellcheck findings, so a quoting bug is fixed before it runs in a job.
3. As a maintainer building the workspace, I want the manifests to declare only crates the code uses, so the build graph and the advisory report carry nothing unused.
4. As a maintainer reading the agent option schema, I want no unused import in its header, so the file does not suggest a dependency it does not have.
5. As the guardian, I want each fixed violation's expectation entry deleted, so the gate catches a regression on the next run.

## Implementation decisions

### Item 1: `gitlab-ci/shellcheck` on `.gitlab-ci.yml`

- Expect entry: policy `gitlab-ci/shellcheck`, subject `.gitlab-ci.yml`, digest `2b68d7eadb9ff077920e50a13b0107acaf61cb6c280682830b5ab42fbf6393f9` (line 104).
- Guessed consequence: medium, security-adjacent. The adapter runs shellcheck over the shell embedded in the CI file. The jobs that hold the registry and deploy credentials are exactly the ones whose shell sits inside YAML, and the report is suppressed, so an unquoted expansion or a masked substitution status ships unnoticed. Without the exact diagnostic in hand, the likely class is SC2155 on `export VAR="$(...)"` (the `MBX_BIN_DIR` line in `.mbx-install` and the `RIG_RUNTIME_DOWNLOAD_URL` lines in `.publish-cli-build` and `rig-cli-mr-artifact*`), but the implementer reads the reported line from `protector check --dir . --gate ci` first and fixes that one, not a guess.
- Proposed refactor, exact files:
  - New `scripts/ci/set-version-env.sh` from the `set-version` `|` block (line 129): writes `version.env` and prints it. Called with `bash`, the job needs no exported value.
  - New `scripts/ci/mbx-install.sh` from the `.mbx-install` `before_script` entries (lines 96 to 98): sets and exports `MBX_BIN_DIR` and adds it to `PATH`; split the assignment from the `export`. Called with `.`, because `PATH` and `MBX_BIN_DIR` must survive into the job's `before_script` and `script`.
  - New `scripts/ci/publish-cli-env.sh` from the `.publish-cli-build` `|` block (line 181): exports `RIG_RUNTIME_DOWNLOAD_URL` and creates `dist`. Called with `.`.
  - New `scripts/ci/mr-cli-artifact.sh` from the `rig-cli-mr-artifact` `|` block (line 325): exports `RIG_RUNTIME_DOWNLOAD_URL` and runs the two musl builds, the metrics script and `ls`. Called with `.`.
  - New `scripts/ci/mr-cli-artifact-darwin.sh` from the `rig-cli-mr-artifact-darwin` `|` block (line 354). Called with `.`.
  - New `scripts/ci/publish-images.sh` from the `publish-images` `|` block (line 436): the two `: "${AWS_...:?}"` guards, `chmod`, and the `publish --all` call. Called with `bash`.
  - New `scripts/ci/deploy-gate-env.sh` from the `deploy` `before_script` `|` block (line 468): runs `scripts/deploy-gate.sh`, sources `./deploy-image.env` under `set -a` (keeping its `# shellcheck disable=SC1091` directive), prints the image tag. Called with `.`, because the sourced variables must reach the Push component's `script`.
  - New `scripts/ci/wait-gate.sh` from the `wait` `|` block (line 492): prints the skip line and exits `0` when `RIG_DEPLOY_SKIPPED=1`. Called with `.` so the `exit 0` keeps its effect; the `!reference [.push:wait, script]` entry stays beside it.
  - Every new file starts with `#!/usr/bin/env bash`, a short header comment naming what it reads and writes, and `set -euo pipefail`, the same shape as `scripts/ci/commit-version.sh`. The moved lines keep their text, so a reviewer can diff each file against the block it came from.
- Acceptance test: the expect entry at line 104 is deleted; `protector check --dir . --gate ci` reports no `gitlab-ci/shellcheck` finding and no unexpected violation; each new script passes `bash -n` and shellcheck; each job's `artifacts`, `rules`, `needs` and exported variables are unchanged, and the shell lines moved byte for byte except the shellcheck fix.

### Item 2: `gitlab-ci/no_heredocs` on `.gitlab-ci.yml`

- Expect entry: policy `gitlab-ci/no_heredocs`, subject `.gitlab-ci.yml`, digest `3ab9315cf6d7df95cb7fa3dedcd872bb887563118cce561e09772050f51537ae` (line 103).
- Guessed consequence: medium. Embedded multi-line shell in the CI file is opaque: shellcheck cannot attribute its findings to it, and a YAML indentation slip changes the script with no type check in the way. The same extraction resolves this entry: after item 1 the file has no `|` block scalar and no `<<` heredoc, only one-line script entries.
- Proposed refactor: the same eight scripts and edits as item 1. No separate change.
- Acceptance test: `.gitlab-ci.yml` has no block scalar (`|` or `>`) and no `<<`; the expect entry at line 103 is deleted; `protector check --dir . --gate ci` reports no `gitlab-ci/no_heredocs` finding.

### Item 3: `cargo-machete/unused-dependency` on `runtime-rs/crates/rig-core/Cargo.toml`

- Expect entry: policy `cargo-machete/unused-dependency`, subject `runtime-rs/crates/rig-core/Cargo.toml`, digest `67cf172558c89d9952b38033686905f903712e3f7ccd75277e4c5cce096907e0` (line 4).
- Guessed consequence: medium. `flate2 = "1"` at line 31 has no reference under `runtime-rs/crates/rig-core/src`; the crate's archive code uses `zstd` and `tar`. An unused dependency adds compile time to every `rig-core` build and one more crate to the advisory and licence surface for no behaviour. The only risk is a hidden `#[cfg]` or macro path that names it, which a workspace `cargo check --all-targets` settles.
- Proposed refactor: delete the `flate2 = "1"` line from `runtime-rs/crates/rig-core/Cargo.toml`. Let Cargo update the lock. Do not touch `rig-cli`'s own `flate2`, which its code uses.
- Acceptance test: the expect entry at line 4 is deleted; `cargo machete` (or the adapter) reports no unused dependency for `rig-core`; `cargo clippy --all-targets` and the workspace tests pass unchanged.

### Item 4: `cargo-machete/unused-dependency` on `rig-cli/Cargo.toml`

- Expect entry: policy `cargo-machete/unused-dependency`, subject `rig-cli/Cargo.toml`, digest `c3008dbc17c2cccc01f561ffebaab0b19d487835e4344d4b090f258abe88f1e4` (line 3).
- Guessed consequence: medium. `hmac = "0.12"` at line 26 has no reference under `rig-cli/src` or `rig-cli/tests`; `rig-core` uses `hmac` for its own signatures and declares it itself. For the shipped binary this removes a declared edge it never used, and leaves the lock entry for `rig-core`.
- Proposed refactor: delete the `hmac = "0.12"` line from `rig-cli/Cargo.toml`. Let Cargo update the lock.
- Acceptance test: the expect entry at line 3 is deleted; `cargo machete` reports no unused dependency for `rig-cli`; `cargo clippy --all-targets` and the CLI tests pass unchanged.

### Item 5: `deadnix/unused-let-binding` on `modules/agent/options.nix`

- Expect entry: policy `deadnix/unused-let-binding`, subject `modules/agent/options.nix`, digest `eef2f1f758fdb84294e508fd64a968384d3ccb064346839252dc727265278089` (line 102).
- Guessed consequence: minor to medium. Lines 3 to 5 are `let layerType = import ./layer.nix { inherit lib; }; in`, and nothing in the file reads `layerType`. The module is the option schema every layer and agent evaluation imports, so the dead import tells a reader the schema leans on `layer.nix` when it does not. Nix is lazy, so evaluation cost is zero; the cost is the reader's mistake and the dead line.
- Proposed refactor: delete the `let` block in `modules/agent/options.nix`, leaving `{ lib }: { options.agent = { ... }; }`. No other line changes.
- Acceptance test: the expect entry at line 102 is deleted; `bun run test:nix` (flake checks) and `nix flake check` agree with the change; deadnix reports no finding in `modules/agent/options.nix`.

### Verification for all five

The proof is the gate itself: `protector check --dir . --gate ci` (or the MR's `protector check` job) reports no unexpected violation, and the five lines named above are gone from `.protector/expect.nix`. Deleting an entry without fixing the violation is not a fix; neither is a new waiver.

## Testing decisions

- The protector gate is the seam that proves the expectation entries can go: the violation disappears with the entry deleted, and no new one appears. Nothing else can prove an expect entry was earned.
- The CI refactor is observed at `bash -n` and shellcheck on each new script, and by diffing the moved lines against the `|` block they came from. The pipeline's own jobs are the outside-in check: the exported variables (`MBX_BIN_DIR`, `RIG_RUNTIME_DOWNLOAD_URL`, the `deploy-image.env` dotenv values, `RIG_DEPLOY_SKIPPED`) must still reach the lines that read them, which is why the exporting scripts are sourced and not run with `bash`.
- The two Cargo edits are covered by the existing clippy and test loop for the workspace. No new test is needed: the compiler rejects a removed crate that was used, and the lock diff shows what left the graph.
- The Nix edit is covered by the existing flake checks (`bun run test:nix`). The option schema's evaluated shape does not change.

## Out of scope

- The rest of `.protector/expect.nix`: the 95 `deadnix/unused-lambda-pattern` entries, the 76 `nixfmt/nixfmt` entries, and the remaining `deadnix` entries in `modules/agent/workspace.nix`, `layers/chromium/slim-gst-overlay.nix`, `modules/agent/options.nix` and the per-layer flakes. Next guardian reviews take them; the two flake sweeps are mechanical and large enough for their own MRs.
- Any change to job ordering, rules, artifacts, stages, or the deploy gate's decision. The CI edit moves shell and changes nothing about what a job does.
- Any new dependency, feature, or CI job.
- Any protector layout change. `.protector/stack.nix`, `.protector/flake.nix` and `.protector/flake.lock` are current and untouched here.

## Further notes

- The protector binary available in this checkout reports itself as `0.1.0` and rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the local binary; do not remove it from the stack. The layout was confirmed by hand: both legacy root files are already gone, and every `rev` pinned in `stack.nix` appears in both `.protector/flake.nix` and `.protector/flake.lock`.
- Next in the backlog after these five: the two remaining `deadnix` entries in `modules/agent/workspace.nix` (an unused `pkgs` in the module header and an unused `name` in the `catalogAgents` map) and the unused `_gfinal` lambda argument in `layers/chromium/slim-gst-overlay.nix`.
- Rejected: converting the `gitlab-ci/shellcheck` entry into an inline `# shellcheck disable=...` directive in the YAML. That hides the finding the same way the expect entry does, and a directive inside embedded YAML shell is what the extraction removes.
