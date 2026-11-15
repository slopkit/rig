# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Changed `rig workspace update` to report a `nix flake update` failure that prints nothing as `exit N` instead of `(no output)`, matching how `rig add` words the same failure.
- Changed `rig publish` to report a locked input it could not fetch, naming the layer, the ref as the lock holds it, and nix's own output, instead of the misleading "source directory is missing; cannot publish a flake archive".
- Changed deployment to key the runtime image on its bytes instead of the commit, so a docs, CLI, layer or release-only push deploys nothing and restarts no session.
- Changed a version mismatch during `rig runtime` startup to leave a runtime alone while sessions are running instead of recycling it mid-turn, and to say to use `rig runtime restart`.

### Fixed

- Fixed the runtime pages storing and showing accented characters from form input as mojibake, so a session named `renée`, an env value, or a prompt keeps the characters that were typed.
- Fixed the runtime pages failing a request when a cookie carried a percent escape whose following bytes were not ASCII. The escape now decodes as far as it can and stays literal where it cannot.
- Fixed a runtime restart dropping work in flight: `SIGTERM` now refuses new turns, waits for running ones to settle, and only then stops session services and MCP servers, replaying a turn that outlives the budget when its work service advertises `work.replay` (the `flue` layer does).
- Fixed an ACP harness starting a fresh conversation after every restart. The session home records its conversation in `acp-session.json`, and the runtime reloads it with `session/load` when the harness supports it, falling back to `session/new`.
- Fixed `deploy` reporting success while the pod kept running an older image: the runtime build is now reproducible and `runtime-reproducible` fails a build that differs, so the image tag the gate compares is one the cluster can actually be running.
- Fixed the deploy rollout never converging on a single-replica runtime with a read-write-once volume: the SlopKit Push deploy component recreates the pod instead of waiting for a surge that cannot mount the volume, and keeps wide probe budgets (`timeoutSeconds: 10` liveness, `5` readiness) so a busy runtime is not a liveness kill, which is a `SIGKILL` with no drain at all.

[Unreleased]: https://gitlab.techtailors.net/slopkit/rig/-/commits/main
