# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Changed `rig workspace update` to report a `nix flake update` failure that prints nothing as `exit N` instead of `(no output)`, matching how `rig add` words the same failure.
- Changed `rig publish` to report a locked input it could not fetch, naming the layer, the ref as the lock holds it, and nix's own output, instead of the misleading "source directory is missing; cannot publish a flake archive".
- Changed the runtime to finish the turns it is running before it shuts down. It refuses new work first (triggers answer `503`, the prompt form says the runtime is restarting), waits up to `RIG_SHUTDOWN_TURN_GRACE_MS` (60 s) for no session to be `running`, and only then stops services, within `RIG_SHUTDOWN_GRACE_MS` (25 s). An HTTP turn that outlives the budget is replayed after the restart when its work service accepts a replay (`work.replay`, which the `flue` layer sets); an older agent image that does not keeps the previous behaviour.
- Changed a restarted session's ACP harness to resume its conversation with `session/load` (the id in the session home's `acp-session.json`) instead of starting a fresh one, so a redeploy no longer drops the agent's context mid-task. A harness that cannot load still falls back to `session/new`.
- Changed `rig` to leave its background runtime alone when sessions are still `running` or `creating`, and to say how to force the restart (`rig runtime restart`), instead of recycling a runtime that is in the middle of a turn.

### Fixed

- Fixed the runtime pages storing and showing accented characters from form input as mojibake, so a session named `renée`, an env value, or a prompt keeps the characters that were typed.
- Fixed the runtime pages failing a request when a cookie carried a percent escape whose following bytes were not ASCII. The escape now decodes as far as it can and stays literal where it cannot.
- Fixed a push that changed only docs, the CLI, a layer or `VERSION` rolling the runtime and interrupting sessions. The deploy gate keys the image on the built runtime bytes plus `Dockerfile` and `deploy.nix`, so a change that alters none of them deploys nothing and restarts no session.
- Fixed the deploy rollout never converging on a single-replica runtime with a read-write-once volume: the SlopKit Push deploy component recreates the pod instead of waiting for a surge that cannot mount the volume, and keeps wide probe budgets (`timeoutSeconds: 10` liveness, `5` readiness) so a busy runtime is not a liveness kill — which is a `SIGKILL`, with no drain at all.

[Unreleased]: https://gitlab.techtailors.net/slopkit/rig/-/commits/main
