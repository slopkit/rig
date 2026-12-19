---
title: Script the CI shell and drop five protector waivers
status: "status::draft"
kind: task
spec: guardian-ci-shell-and-dead-code
source_mr_iid: 144
split_from_mr_iid: 144
mr_iid: 145
---
# Script the CI shell and drop five protector waivers

**Outcome:** `.gitlab-ci.yml` embeds no multi-line shell, the workspace declares no unused crate, the agent option schema has no dead import, and the five protector expectation entries that covered them are deleted so the gate catches a regression.

**Spec:** [SPEC.md](../../../specs/guardian-ci-shell-and-dead-code/SPEC.md), items 1 to 5.

## Problem and evidence

`.protector/expect.nix` waives 178 violations. Five of them cover real faults. Two entries waive `gitlab-ci/shellcheck` and `gitlab-ci/no_heredocs` on `.gitlab-ci.yml`, where the jobs that hold `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `MBX_CACHE_WRITE_TOKEN` and the push deploy token run shell that sits inside YAML block scalars and outside shellcheck's view. Two waive `cargo-machete/unused-dependency` on `rig-cli/Cargo.toml` (line 26 declares `hmac`, nothing in the CLI names it) and `runtime-rs/crates/rig-core/Cargo.toml` (line 31 declares `flate2`, the archive code uses `zstd` and `tar`). One waives `deadnix/unused-let-binding` on `modules/agent/options.nix`, whose header imports `layer.nix` into `layerType` and never reads it; every layer and agent evaluation imports that file.

While the entries stand the gate reports nothing for these files. The entries also carry content digests, so editing a waived file already makes its entry stale; the only correct move is to delete the entry, never to re-pin the digest to the edited content.

## In scope

- Every multi-line shell body in `.gitlab-ci.yml` moves to a file under `scripts/ci/`, in the shape the folder already uses, and the job calls it in one line. No block scalar and no heredoc remains in the pipeline file.
- The shellcheck finding the `gitlab-ci/shellcheck` entry suppressed is fixed in the moved script, not hidden with a directive.
- Each job keeps its behaviour: the same variables reach every later step in the same job, the same files and artifacts are written, and rules, needs and exit codes are unchanged. A sourced script leaves the job's shell options as they were.
- The two unused crate declarations leave their manifests and `Cargo.lock` follows.
- The unused let binding leaves the agent option schema, and its header comment stays.
- The five matching lines leave `.protector/expect.nix`. No other entry changes, and none of the five is re-pinned to a new digest.

## Out of scope

- The other 173 expectation entries: the deadnix lambda patterns, the nixfmt entries, and the remaining deadnix entries the spec names.
- Job ordering, rules, artifacts, stages, the include chain, or the deploy gate's decision.
- New dependencies, features, CI jobs, or protector layout changes.
- Adding a shellcheck CI job. There is none today and this task does not add one.

## Risks and unknowns

- **A sourced script changes more than its variables.** GitLab runs a job's script items in one shell. A script called with `.` that enables `set -u`, or that ends with `exit`, changes the rest of the job: the `deploy` job's `before_script` is followed by the Push component's own script, and `wait` relies on `exit 0` stopping the job before the component's wait step runs. Check: read each call site and confirm the items after it read the same flags and are meant to be skipped on the skip path. Fallback: call the script with `bash` where nothing after it reads its exports.
- **An exported value that stops reaching its consumer.** `MBX_BIN_DIR` and `PATH` in `.mbx-install`, `RIG_RUNTIME_DOWNLOAD_URL` in `.publish-cli-build`, and the sourced `deploy-image.env` values in `deploy` must be in the same shell that reads them later in the job, so those calls are sourced. Check: read each call site against its consumer in the job. Fallback: move the consumer or keep the export in the job.
- **The MR pipeline does not run most moved scripts.** `set-version`, the `.publish-cli-build` jobs, `publish-images`, `deploy` and `wait` are default-branch only (`wait` also runs on the web pipeline). On an MR pipeline only the scripts reached through `.mbx`, `rig-cli-mr-artifact`, `rig-cli-mr-artifact-darwin` and `rig-runtime-mr-artifact` execute. Check: shellcheck, `bash -n` and a diff of each moved script against its YAML block, plus reading every call site. The first default-branch pipeline after merge is the live check for the rest, and `.gitlab-ci.yml` is inside the code-path anchor, so that pipeline runs on the merge.
- **The shellcheck diagnostic is unknown until the gate prints it or the script runs shellcheck.** The local protector binary reports `0.1.0` and rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`, so the finding cannot be read locally from the gate. Check: run shellcheck on each extracted script and read the MR's protector job log. The digest does not reveal the diagnostic. Fallback: fix every shellcheck finding the extracted scripts produce, not a guessed one.
- **A YAML block edit silently drops a line or an indentation level.** Check: diff each moved script against the block it came from, ignoring the added shebang, header and `set` line.
- **A crate used only behind a `cfg` or macro path that a plain search misses.** Check: workspace `cargo check --all-targets`, clippy and tests reject a removed crate that was still used.

## Dependencies

None.

## Approach

Treat the CI shell extraction as one behaviour-preserving refactor: the moved lines keep their text, only the shellcheck fix changes anything, and the YAML keeps a one-line call per block. Whether a call is sourced or executed follows one rule: source it when a later item in the same job reads a variable, the working directory or the exit path the block established, otherwise run it with `bash`. A new script follows the conventions already in `scripts/ci/`: bash, a header comment saying whether it is sourced and what it reads and writes, and `set -euo pipefail` only where the block it replaces had it. Rejected: keeping any shell inline behind an inline `# shellcheck disable` directive, which hides the finding the way the expectation did, and adding a shellcheck CI job, which is new scope.

The three non-CI edits are independent one-line deletions that land in the same change so the five expectation entries leave together and the gate runs once. The manifests, the lock and the digests in `.protector/expect.nix` are never edited to match new content.

## Acceptance criteria

- Given a job whose shell body moved, when the job runs, then the shell comes from a file under `scripts/ci/`, every variable the block exported or sourced is still visible to the items after the call, the same files and artifacts are written, and the exit code on both the success and the skip path is unchanged.
- Given a sourced script, when it returns, then the calling job's shell options are what they were before the call.
- Given each moved script, when a shellchecker reads it, then the finding the CI expectation suppressed is fixed in the script and no directive suppresses it.
- Given `.gitlab-ci.yml`, then it holds no block scalar and no heredoc.
- Given the workspace, when it is built and tested, then `rig-cli` declares no `hmac` and `rig-core` declares no `flate2`, the lock carries no edge only those declarations kept, and clippy and the tests pass unchanged.
- Given the agent option schema, when it is evaluated, then it has no unused let binding, the banner comment is intact, and the evaluated shape of `options.agent` is unchanged.
- Given the five expectation entries deleted from `.protector/expect.nix`, when the protector gate runs, then it reports no `gitlab-ci/shellcheck`, `gitlab-ci/no_heredocs`, unused-dependency or unused-let-binding finding for those subjects, and no entry for those five subjects exists in any form, re-pinned digest included.
- A violation that still exists keeps its expectation entry; deleting an entry without fixing the violation is not a fix, and re-pinning an entry to the edited file is not a fix.

## Proof

- Protector gate verdict from the MR's protector job, or `protector check --dir . --gate ci` on a binary that accepts `.protector/stack.nix`: no finding for the five subjects, with the five lines gone from `.protector/expect.nix` and no new entry naming them.
- shellcheck and `bash -n` on every new script, with the finding text shown, and a diff of each moved script against the YAML block it came from.
- Call-site read of each job: which items follow the call and where each variable is consumed. On the MR pipeline, the `.mbx`-based jobs, both MR CLI artifact jobs and the runtime artifact job exercise the scripts they reach; the default-branch-only jobs are confirmed by the first default-branch pipeline after merge, whose `set-version`, build, publish, deploy and wait jobs run the rest.
- Workspace clippy and tests (the `test` job plus the local `mbx` run), and the `Cargo.lock` diff showing the removed edges and nothing else.
- `bun run test:nix` (flake checks) for the Nix edit, and deadnix reporting no `unused-let-binding` for `modules/agent/options.nix`.

## Open decisions

None.
