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

`.protector/expect.nix` waives 178 violations. Five of them cover real faults: two waive gitlab-ci policies over `.gitlab-ci.yml`, where the shell that runs beside the AWS and registry credentials sits inside YAML and outside shellcheck's view; two waive `cargo-machete/unused-dependency` on `rig-cli/Cargo.toml` and `runtime-rs/crates/rig-core/Cargo.toml`; one waives `deadnix/unused-let-binding` on `modules/agent/options.nix`, whose header binds `layer.nix` into a name nothing reads. While the expectation entries stand, the gate cannot report a regression on any of these.

## In scope

- Every multi-line shell body in `.gitlab-ci.yml` moves to a file under `scripts/ci/`, in the shape `scripts/ci/commit-version.sh` already uses, and the YAML calls each in one line. No block scalar and no heredoc remains in the pipeline file.
- The shellcheck finding the CI expectation suppressed is fixed in the moved script.
- Each job keeps its behaviour: the same variables reach the rest of the job, the same artifacts are written, and rules, needs and exit codes are unchanged.
- The two unused crate declarations leave their manifests and the lock follows.
- The unused let binding leaves the agent option schema.
- The five matching lines leave `.protector/expect.nix`. No other expectation line changes.

## Out of scope

- The other expectation entries: the deadnix lambda patterns, the nixfmt entries, and the remaining deadnix entries the spec names.
- Job ordering, rules, artifacts, stages, or the deploy gate's decision.
- New dependencies, features, CI jobs, or protector layout changes.

## Risks and unknowns

- An exported value that stops reaching its consumer. A script that exports `MBX_BIN_DIR`, `RIG_RUNTIME_DOWNLOAD_URL` or the sourced `deploy-image.env` values must be sourced in the job rather than run under `bash`, or the later lines read an empty value. Check: read each job's call and confirm the variable is set in the same shell that consumes it.
- A YAML block edit that silently drops a line or an indentation level. Check: diff each moved script against the block it came from.
- A crate used only behind a `cfg` or macro path that a plain search misses. Check: workspace `cargo check --all-targets` and clippy reject a removed crate that was still used.
- The local protector binary reports `0.1.0` and rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`. The binary is older than the stack; the field stays. Read the gate verdict from the MR's `protector check` job, or from a protector that accepts the stack.

## Dependencies

None.

## Approach

Treat the CI shell extraction as one refactor: the moved lines keep their text, only the shellcheck fix changes anything, and the exporting scripts are sourced so their state reaches the rest of the job. The three non-CI edits are independent one-line deletions; they land in the same change so the five expectation entries leave together and the gate runs once. Rejected: keeping any shell inline behind a `# shellcheck disable` directive, which hides the finding the way the expectation did.

## Acceptance criteria

- Given the refactored pipeline file, when a job that carries credentials runs, then its shell comes from a file under `scripts/ci/`, exports the same variables into the job, writes the same files, and exits the same way as before.
- Given each moved shell script, when shellcheck and `bash -n` run on it, then neither reports a finding, including the one the CI expectation suppressed.
- Given the pipeline file, then it holds no block scalar and no heredoc.
- Given the workspace, when it is built and tested, then no unused dependency is declared for `rig-cli` or `rig-core`, and clippy and the tests pass unchanged.
- Given the agent option schema, when it is evaluated, then it has no unused let binding, its evaluated shape is unchanged, and the flake checks pass.
- Given the five expectation entries deleted from `.protector/expect.nix`, when the protector gate runs, then no `gitlab-ci/shellcheck`, `gitlab-ci/no_heredocs`, unused-dependency or unused-let-binding finding is reported and no new waiver appears.
- A violation that still exists keeps its expectation entry; deleting an entry without fixing the violation is not a fix.

## Proof

- Protector gate run (the MR's `protector check` job, or `protector check --dir . --gate ci` on a binary that accepts `.protector/stack.nix`) reports no finding for the five, with the five lines gone from `.protector/expect.nix`.
- shellcheck and `bash -n` on each new script, plus a diff of the moved lines against the YAML block each came from.
- Workspace clippy and tests, and the lock diff showing the removed edges.
- `bun run test:nix` (flake checks) for the Nix edit.
- The MR pipeline's own jobs green, since they exercise every moved script and the exported variables.

## Open decisions

None.
