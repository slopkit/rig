# Design: a runtime restart that does not drop work

**Status:** Accepted
**Date:** 2026-11-15
**Related:** [session persist](./2026-09-19-runtime-session-persist-design.md),
[session lifecycle](./2026-10-05-session-lifecycle-archive-recycle-gc-design.md),
[editor ACP proxy](./2026-10-31-editor-acp-proxy-design.md), root `AGENTS.md`

## Problem

A runtime restart used to be a hard cut. Four independent mechanisms produced it,
and three of them threw away work that was in flight.

1. **Liveness killed the process.** The deploy component set no probe timeout,
   so the Kubernetes default (`timeoutSeconds: 1`) applied, with
   `failureThreshold: 3`. A runtime busy with `nix copy`, a clone, or many turns
   read as dead, and a liveness kill is a `SIGKILL`: no drain handler runs at all.
   The production pod carried 14 such restarts in four days.
2. **Deploys were triggered by commits, not by images.** `set-version` bumps
   `VERSION` on every default-branch push and `deploy` ran in the same pipeline,
   so a doc fix, a CLI-only change or a layer edit rolled the runtime and
   interrupted sessions for no reason.
3. **The rollout could not converge.** A single-replica app with an RWO volume
   was deployed with `maxSurge: 25%`: the second pod cannot mount the volume, it
   stays `Pending`, the old pod is never terminated, and `wait` times out with
   `1 old replicas are pending termination`. The image that kept running was
   weeks old while every pipeline reported `deploy` success.
4. **The drain stopped processes, not turns.** `registry.shutdown` SIGTERMed
   every session service immediately, so a running turn was cut at whichever
   point it had reached, and the harness (ACP) reconnected with `session/new`, so
   even a replayed turn lost the conversation.

## Decisions

### 1. Drain turns before processes

`SessionRegistry::shutdown` takes a `ShutdownBudget { turn_grace, service_grace }`:

1. set `draining`, so `enqueue_turn` and `run_turn_and_wait` refuse new work with
   a retryable error (triggers answer `503`, the web form says the runtime is
   restarting);
2. wait until no session is `running`, up to `turn_grace`
   (`RIG_SHUTDOWN_TURN_GRACE_MS`, default 60 s);
3. SIGTERM session services and MCP servers, then wait `service_grace`
   (`RIG_SHUTDOWN_GRACE_MS`, default 25 s) before SIGKILL.

Refusing new work is what makes the wait converge. A turn that outlives the
budget is not lost: an HTTP work turn keeps its `pendingTurn` and is replayed
after the restart, and an ACP turn resumes its conversation (below).

`turn_grace + service_grace` must stay below the pod's
`terminationGracePeriodSeconds`; the SlopKit Push component now exposes that
option and `deploy.nix` sets 120 s for 85 s of budget.

### 2. Resume the harness conversation

Each session home records the ACP conversation its work service created, in
`acp-session.json` (`{ service, sessionId }`). `connect_acp_work` takes that id
as a resume hint: after `initialize`, when the harness advertises
`agentCapabilities.loadSession`, the runtime sends `session/load`; a harness that
cannot load, or that refuses, falls back to `session/new`. The home outlives a
stop, a crash and a redeploy, so the agent keeps its context instead of starting
over mid-task.

The file lives next to `services.json` because it is process state, not session
metadata: it is rewritten whenever a harness process creates or resumes a
conversation.

### 3. Do not recycle a runtime that is working

`rig` recycles its background runtime when the baked `RIG_RUNTIME_VERSION` does
not match `/healthz`. That check now first asks the runtime how many sessions are
`running`/`creating`; if any are, it keeps the old runtime and says how to force
the restart (`rig runtime restart`). Recycling waits out the real drain
(`RIG_STOP_TIMEOUT_MS`, default 90 s) and only then SIGKILLs, so a replacement
never races the old process for the port.

### 4. Deploy the image, not the commit

The runtime image is `dist/rig-runtime-linux-x64.gz` on the pinned base image
with the pod spec from `deploy.nix`. `scripts/deploy-gate.sh` hashes exactly
those three files and exports the result as `GIT_COMMIT`, which the Push
component uses as the image tag. When the live deployment already runs that tag
the gate exits 0 before the component runs, and the `wait` job reads the
`RIG_DEPLOY_SKIPPED` dotenv flag and skips its rollout check.

For the tag to mean "same image", the binary must be reproducible:
`scripts/build-runtime-musl.sh` remaps the checkout, cargo home and target dir
(`--remap-path-prefix`) and CI gzips with `-n`. A `runtime-reproducible` job
built the artifact twice and compared the bytes; it was dropped, since the gate
already shows byte drift as a changed tag rather than as a red job, so nothing
in CI verifies byte identity any more. The release version is no longer compiled in: the
runtime reports `RIG_RELEASE_VERSION` when the environment sets it, which
`deploy.nix` does, so a version bump alone is not an image change.

Commits that touch only docs, the CLI, layers, agents or `VERSION` now deploy
nothing and restart nothing — still automatically, because the pipeline runs and
the gate decides.

### 5. Make the probes and the rollout shape non-lethal

The Push component keeps the wide probe budgets (`timeoutSeconds: 10` liveness,
`5` readiness, `failureThreshold: 6`) so only a wedged process recreates — the
deployed `slopkit-rig` pod still carried the 1 s API default, which is what made
a busy runtime look dead. It also derives `recreate` for a single-replica app
with storage instead of waiting for a surge that can never mount the volume.

### 6. Read a transcript when a client attaches

Every guarantee above assumes a runtime that reaches a serving state. Reaching
it was itself the problem: `SessionRegistry::new` replayed every persisted ACP
update and log frame into memory before listening. On agentix `session_updates`
held 4.2 GB, which `serde_json::Value` inflates several-fold, so the pod reached
18 GB of RSS, could not answer `/healthz` inside the liveness grace, and
restart-looped. Nothing in this design could run on a runtime that never came up.

A transcript or a log ring is now read when a client attaches to that session,
through `idx_session_updates_session` / `idx_session_logs_session`. Nothing is
hydrated at boot. `AcpBridge` and the log store keep a `loaded` set;
`ensure_transcript_loaded` (`acp.rs`) and `ensure_loaded` (`session_logs.rs`)
pull that one session's rows once, and a failed read leaves the session
unloaded so the next attach retries instead of serving a transcript that
silently stops where the read failed. `subscribe_with_snapshot` subscribes and
takes the snapshot under one lock, so no update is both replayed and streamed.
A deleted session's `clear` drops the `loaded` entry with its history.

The trade is that the memory a runtime holds grows with the sessions attached
to it, not with the size of the database. That is what makes a restart, and
therefore every drain and resume path in this design, reachable on a runtime
with real history.

## Out of scope

- Firecracker memory snapshots; this design is the `nix` backend.
- `replicas > 1` for the runtime (needs RWX or per-pod volumes).
- Restoring a turn's *partial* output for an ACP harness that cannot
  `session/load`.
