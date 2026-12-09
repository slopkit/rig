# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Session services get `RIG_SESSION_ID`, `RIG_SESSION_NAME` and `RIG_SESSION_AGENT`, as terminals do.
- Added `rig run <agent> [prompt…]`: one command that reuses the session named after the agent, resumes it when it is stopped, or creates it with the current directory bound at the same path, then streams one turn (reply on stdout, tool calls and progress on stderr) or opens a chat in a terminal. `-d` starts it without a turn, `--new` starts another, `--json` prints NDJSON, and the exit code is `0`, `1`, `2` or `130` (cancelled).
- Added `rig logs <session> [-f] [--process]` and `rig session prompt <session> <text>`, rendered the same way as `rig run`.
- Added `POST /v1/sessions/{id}/prompt`, which streams one turn as NDJSON and cancels it when the client disconnects.
- Added `workspace` to `POST /v1/sessions`: a local runtime builds a catalog agent from the CLI's project root instead of its own working directory.
- Added image digests: `rig publish` computes each system's OCI manifest digest from the closure (one deterministic layer per store path), stamps it on the card, and writes the card under `digests/sha256-<hex>` too, so `name#sha256:…` pulls exactly that image after the tag moved.
- Added `rig agent export <ref> -o file.rig` and `rig agent import file.rig`: an agent image as one OCI image-layout file with its whole closure and card. Import unpacks only the store paths the store lacks, checks each against its NAR hash, and records the image, so `rig run ./file.rig` runs it offline on the local runtime.
- Added `rig agent export --runnable`, which adds an image `docker load` / `podman load` can run: the closure grouped under Docker's layer cap, a root filesystem, a writable home, and the agent's work service as entrypoint.
- Added `rig agent push <ref> oci://host/repo:tag [--runnable]` and `rig pull oci://…`: rig images in any OCI registry (Docker Hub, GHCR, `distribution`, …). Blobs the repository has are not sent, layers another repository of the same registry holds are mounted instead of uploaded, and pulls download only the store paths the store lacks. `rig run oci://…` runs one, offline from the inventory when the registry is down. With `--runnable` the same tag also serves a container image to `docker pull`. Credentials come from `RIG_REGISTRY_USERNAME`/`RIG_REGISTRY_PASSWORD` or `docker login`/`podman login`.
- Added `rig session export <session> -o file.rig` and `rig session push <session> oci://…`: a session's conversation, changed home files, workdir, transcript, logs, create-time secrets and added store paths as one age-encrypted overlay on top of its base image, which the file names by digest but never contains. It waits for the running turn to finish (`--now` does not), encrypts to your `~/.ssh` keys plus any `--to` key, `age1…` recipient or `github:`/`gitlab:` user, and leaves only part sizes, the base digest and store paths readable. A git workdir travels without the files git ignores.
- Added `rig run ./session.rig` and `rig run oci://…` for session overlays: the overlay is decrypted on your machine and continues as a new session on the runtime, with the home changes, workdir, transcript, logs and secrets of the original, on the exact base image it was exported from. Running it twice gives two independent sessions.
- Added `rig session move <session> @runner [--keep]`, which continues a session on another runtime under the same name and stops the original once the copy is up. When the target cannot find the base image, nothing is left behind there and the original keeps running.
- Added runner identities: every runtime has one ed25519 key, published with its `did:key` at `GET /.well-known/rig`. `rig session export --to @prod` encrypts an overlay to that runner, which opens it itself, so `rig run overlay.rig@prod` works from a machine that holds no key for it.
- Added `rig runner add|ls|rm|default|show` and a browser login for runners: `rig runner add prod rig.acme.dev` prints a code, an administrator approves it on the runner's `/device` page, and rig saves a token and pins the runner's identity; a runner that later presents a different identity is refused. `RIG_RUNNER_<NAME>` and `RIG_RUNNER_<NAME>_TOKEN` name a runner without saving it, and an unknown runner in a terminal is offered for login instead of failing.
- Added SSH runners: `--runtime ssh://me@box`, `rig run 'agent@[me@box]'` and `rig runner add box me@box` reach a runtime through SSH, either through the host's own sshd (which runs `rig runner dial-stdio` there, no token needed) or through the runtime's built-in SSH server (`RIG_SSH_LISTEN`), where your SSH key logs in with the scopes of the login it was added with. `rig runner add` adds your public key when the runner offers SSH. Every command, log stream and upload works over it.
- Added closure push: `rig run <workspace-agent>@runner` builds the agent on your machine, sends the runner only the store paths it lacks (with byte progress; nothing on a second run), and runs it there by digest. `rig run ./image.rig@runner` sends an image file. New endpoints `POST /v1/store/missing` and `POST /v1/images` take a `store:write` token; every pushed path is checked against its NAR hash before it is used.
- Added workdir sync to remote `rig run`: when the session's workdir is this directory's, Autobahn syncs it both ways before the first turn, before each chat turn and when the run ends.
- Added the workspace's own environment to sessions: when the workdir has a `devenv.nix`, `flake.nix`, `shell.nix` or `default.nix`, the runtime evaluates it once per lock state, away from every other session, and every process in the session (agent, services, MCP servers, hooks, `rig shell`) gets its tools on `PATH`, its variables and its shellHook. The runtime's own variables and the agent's binaries still win.
- Added harness terminals: a layer declares `tty`, and `rig attach` (or `rig run` in a terminal without a prompt) opens that terminal inside the session. OpenCode agents get `opencode attach` on the session's own server, opened on the conversation the runtime drives. An agent without one shows its process output, or follows its transcript when no agent process runs.
- Added `GET /v1/tokens` and `DELETE /v1/tokens/{id}`, and `rig runner rm` revokes the removed runner's token.
- Added `--runtime local` for every runtime command, the same runner as `@local`, and `./file.rig@runner` addresses.
- Added `--pull missing|always|never` to `rig run` and `rig session create` (`pull` on `POST /v1/sessions`). Without it a digest pin resolves from the local inventory and a tag falls back to it when the registry is unreachable, so a pulled image runs offline. Sessions record the `imageDigest` they were created from.

### Changed

- Changed long-lived runtime tokens (runner logins, editor connect links) to survive a runtime restart; they were held in memory and lost on every redeploy.
- Changed the runtime to keep a session's create-time environment encrypted to its runner key at rest instead of in plain text.
- Changed the saved runtimes file to `~/.config/rig/runners.toml`, written with mode 0600. `runtimes.json` is no longer read: add a saved runtime again with `rig runner add <name> <url> --token <token>`.
- Changed the workdir flags of `rig session create` and `rig acp` to one `--workdir kind:arg` (`host:PATH`, `clone:URL[#REF]`, `persistent:NAME`) plus `--clone-depth`; `--workdir-host`, `--workdir-clone`, `--workdir-persistent`, `--workdir-ref` and `--workdir-depth` are gone.
- Changed an agent card's commands to `rig run <image>` and `rig run <image> "…"`.

- Changed `session/new` on an editor's ACP connection to answer as soon as the session record exists, so starting a thread no longer waits for an image pull or build; the first prompt waits for the create to settle and reports its failure, and the session's paths arrive afterwards as an `_rig/session_fs` notification.
- Changed `rig acp --session <name>` to resolve the name (or id) against the runtime and answer `session/new` with that session's id, so a pinned name drives its session and an unknown name fails `session/new` naming it, instead of failing every prompt with "Provider error: Invalid params".
- Changed ACP requests that take a session id to accept a session name too — `session/load`, `session/prompt` and `session/cancel` — so a token scoped to one session drives it without HTTP read access.
- Changed the ACP agent to advertise `session/close` and to stop the session's processes when an editor closes its thread, leaving the session loadable.
- Changed `session/cancel` to cancel the prompts still queued behind the running turn as well as the running one, so a prompt admitted before the cancel does not run afterwards.
- Changed the ACP agent to advertise `promptCapabilities.image`, so an editor offers attaching an image to a prompt instead of refusing it.
- Changed `--runtime <name>` to resolve a saved runtime for the session commands too, not only for `rig acp`.
- Changed `rig workspace update` to report a `nix flake update` failure that prints nothing as `exit N` instead of `(no output)`, matching how `rig add` words the same failure.
- Changed `rig publish` to report a locked input it could not fetch, naming the layer, the ref as the lock holds it, and nix's own output, instead of the misleading "source directory is missing; cannot publish a flake archive".
- Changed deployment to key the runtime image on its bytes instead of the commit, so a docs, CLI, layer or release-only push deploys nothing and restarts no session.
- Changed a version mismatch during `rig runtime` startup to leave a runtime alone while sessions are running instead of recycling it mid-turn, and to say to use `rig runtime restart`.
- Changed `rig publish`'s cache sync to upload only the closure it just built instead of the whole local cache, and to PUT a `narinfo` or `nix-cache-info` only when the remote copy is missing or its size differs, so a publish no longer re-uploads thousands of narinfos that already exist.
- Changed the CI `mbx` settings to allow a 120 s request attempt and a 120 s upload stall budget, so a 62 MB compiler-cache blob uploaded while the runner is compiling is not aborted at 30 s and the rest of the job's uploads skipped as if the cache were down.

### Removed

- Removed `rig runtime login`, `rig runtime switch` and `rig runtime list`; use `rig runner add`, `rig runner default` and `rig runner ls`.

### Fixed

- Fixed session services not reaching each other: when the runtime rebinds a service to a free port, every service's env that names that service's declared address (`MEM_MCP_URL=http://127.0.0.1:7341/mcp`) gets the bound one. Two services declaring one address are refused.
- Fixed the exec channel (`/v1/sessions/{id}/exec/ws`) never closing a command's stdin, so a remote command that reads its input to the end (Autobahn's agent upload) waited forever; the client now sends `{"eof":true}`. The server also no longer spins once the command's output has closed.
- Fixed `./file.rig@[me@box]` losing its runner when the runner itself contains `@`.

- Fixed image layers changing symlink targets (the tar writer normalized `.././a` to `../a`), so a layer no longer decoded to its store path's NAR; names and targets are now written byte for byte, and NAR hashes are compared in one form whether Nix or Lix printed them.

- Fixed a published card naming an avatar no upload wrote: `rig publish` and the card builder decided the file name separately, the card by whether `assets/avatars/avatar-<name>.png` existed and publish by whether it could be read, so a PNG that exists but cannot be read left the card pointing at `avatar.png` while `avatar.svg` was uploaded. One function now answers both.
- Fixed `rig card serve` previewing the generated avatar for an agent whose spec sets `avatar`, and listing it in the preview `catalog.json`, where `rig publish` writes the spec URL.
- Fixed every editor session on a runtime the editor is not running on: the `flue` service died at start with `bwrap: Can't make symlink at /home/agent/workdir: destination exists and is not a symlink`, and a link bwrap did write persisted into the session home and broke the next spawn. The runtime now writes the link into the home when it prepares the session and before each spawn, replacing the default layout's empty `workdir/`.
- Fixed `rig acp` against a remote runtime refusing `session/new` with "cwd … does not exist on the runtime host" unless `--workdir-persistent` was passed; the proxy now asks for a persistent workdir named `t3-<project>-<hash>` when neither the editor nor `--workdir-*` chose one, named per absolute project path so reopening a thread reuses its files, while a local runtime still binds the editor's path in place.
- Fixed file sync never starting for a session opened from a connect link, whose session-scoped token cannot read the session over HTTP: `session/load` carries the session's paths in `_meta.rig`, and a create started by `session/new` reports them afterwards as a `_rig/session_fs` notification, so the relay never needs that read.
- Fixed a turn on a session whose create failed reporting that the session "has no filesystem"; it now reports the stored create failure, and ACP errors name the problem in the JSON-RPC `message` as well as `data`, which is the part an editor renders.
- Fixed `--workdir-persistent` accepting an empty name, `.`, `..`, or a name containing a separator, which could point at or escape the shared workdir directory. The name must now be one path segment.
- Fixed the runtime replaying every session's transcript and logs at startup, which reached 18 GB of RSS on a 4.2 GB `session_updates` table, outlived the liveness grace, and restart-looped on agentix. A transcript and a log ring are now read per session when a client attaches, through the per-session indexes.
- Fixed the runtime pages storing and showing accented characters from form input as mojibake, so a session named `renée`, an env value, or a prompt keeps the characters that were typed.
- Fixed the runtime pages failing a request when a cookie carried a percent escape whose following bytes were not ASCII. The escape now decodes as far as it can and stays literal where it cannot.
- Fixed a runtime restart dropping work in flight: `SIGTERM` now refuses new turns, waits for running ones to settle, and only then stops session services and MCP servers.
- Fixed an ACP harness starting a fresh conversation after every restart. The session home records its conversation in `acp-session.json`, and the runtime reloads it with `session/load` when the harness supports it, falling back to `session/new`.
- Fixed the runtime build not being byte-identical between runs: the musl build scripts remap the checkout, cargo home and target paths, and CI gzips with `-n`, so the byte tag the deploy gate compares stands for the runtime it ships. No job rebuilds and compares the artifact, so a change that breaks byte identity reaches the gate as a changed tag and rolls the runtime out.
- Fixed the deploy rollout never converging on a single-replica runtime with a read-write-once volume: the SlopKit Push deploy component recreates the pod instead of waiting for a surge that cannot mount the volume, and keeps wide probe budgets (`timeoutSeconds: 10` liveness, `5` readiness) so a busy runtime is not a liveness kill, which is a `SIGKILL` with no drain at all.
- Fixed the content-addressed image tag never reaching the deploy, so the runtime restarted on every pipeline. `scripts/deploy-gate.sh` runs as a child process, so its `GIT_COMMIT` export died with it: the Push component tagged the image with the commit SHA, the live tag could never equal `img-<hash>`, the gate's skip never fired, and a release-only or CLI-only push rolled production over — the 0.4.263 version bump restarted it. The gate now writes the tag to `deploy-image.env` and the `deploy` job sources it, with `scripts/test-deploy-gate.sh` (job `deploy-gate`) guarding the handoff.

[Unreleased]: https://gitlab.techtailors.net/slopkit/rig/-/commits/main
