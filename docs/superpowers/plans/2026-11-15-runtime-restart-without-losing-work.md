# Plan: a runtime restart that does not drop work

**Status:** In progress
**Date:** 2026-11-15
**Design:** [Restart without losing work](../specs/2026-11-15-runtime-restart-without-losing-work-design.md)

Six commits across two repositories. The Push component must land first: the
runtime's `deploy.nix` sets options that only exist after that merge, and the
component is consumed at `@main`.

## 0. Design and plan

Spec, this plan, `AGENTS.md` updates.

## 1. Report the release version from the environment

`runtime-rs/crates/rig-runtime-core/src/version.rs` gains `runtime_version()`:
`RIG_RELEASE_VERSION` when set, else the baked value. Every reporting site
(`/healthz`, the ACP `clientInfo`, the analytics events, the summary page, the
startup line) reads it. `deploy.nix` passes `RIG_RELEASE_VERSION` from the
`set-version` artifact.

**Done when:** a version bump changes no binary byte, and `/healthz` still
reports the deployed version.

## 2. Drain turns, then processes

`SessionRegistry::shutdown(ShutdownBudget)`: `begin_drain`, `wait_for_turns`,
then the existing SIGTERM/SIGKILL drain. `enqueue_turn` returns `Result` and
refuses while draining; the trigger path answers `503`, the web prompt form says
the runtime is restarting, `run_turn_and_wait` returns a transient error.

**Tests:** a drain waits for a `running` session to settle; a draining registry
refuses a turn; `shutdown` returns inside its budget when a turn never settles.

## 3. Resume the harness ACP conversation

`acp-session.json` in the session home, written after a successful connect and
read before the next one. `connect_acp_work` sends `session/load` when the
harness advertises `loadSession`, with a fallback to `session/new`.

**Tests:** three stub-agent cases — resumed, incapable, refused.

## 4. Do not recycle a busy background runtime

`recycle_decision` keeps a runtime whose version differs while sessions are
running, unless forced. `stop_and_wait` waits out the drain and SIGKILLs only
after the budget. `rig runtime stop` waits too.

**Tests:** the decision matrix; the default stop timeout.

## 5. Deploy the image, not the commit

`scripts/deploy-gate.sh` hashes the runtime artifact + `Dockerfile` +
`deploy.nix`, exports the tag as `GIT_COMMIT`, and skips the deploy when the
live deployment already runs it. `deploy-image.env` lets `wait` skip too.
Reproducible output: `--remap-path-prefix` in `scripts/build-runtime-musl.sh`
and `gzip -9 -n` in CI. A `runtime-reproducible` job built twice and compared;
it was dropped, because the gate shows byte drift as a changed tag rather than
as a red job. `deploy.nix` sets the drain budget and the grace period.

## 6. Push: probes and rollout shape

In `slopkit/push`: `deploy.terminationGracePeriodSeconds` (default 30), probe
`timeoutSeconds: 10` (liveness) / `5` (readiness) with `failureThreshold: 6`,
and `strategy` defaulting to `null` so a single-replica storage app derives
`recreate`.

**Tests:** `test/eval-manifests.sh` gains a fixture that asserts the derived
`Recreate`, the grace period, and the probe budget.
