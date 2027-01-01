# SlopKit Rig monorepo

[![AI:X, written by AI](https://img.shields.io/badge/AI-EXECUTE-grey?style=flat&logoSize=auto&labelColor=13171f)](https://wito.dev/blog/my-ai-philosophy)

Three products (see [`AGENTS.md`](./AGENTS.md)):

| Project | Path | Role |
|---|---|---|
| **rig** | [`rig-cli/`](./rig-cli/) | CLI (Rust) — build, pull/publish, inspect, talk to runtimes |
| **runtime** | [`runtime-rs/`](./runtime-rs/) | Session lifecycle + backends (`nix`; `firecracker` is a stub) |
| **hub** | [`hub/`](./hub/) | Website — **postponed** (scaffold; see [`hub/AGENTS.md`](./hub/AGENTS.md)) |

`client/` is the published TypeScript runtime client (`@slopkit/rig-client`).

Shared Nix: **separate flakes** — engine `modules/agent`, each `layers/*`, each `agents/*`, umbrella root (see [flake ADR](./docs/adr/2026-08-30-flake-architecture-adr.md)).

Planned UX (one-command `rig run`, OCI export, session overlays, remote runners):
[`docs/superpowers/specs/2026-11-29-run-export-overlays-design.md`](./docs/superpowers/specs/2026-11-29-run-export-overlays-design.md).

## Requirements

- [Nix](https://nixos.org) with flakes (composition / `rig agent build`)
- Rust (pinned in [`rust-toolchain.toml`](./rust-toolchain.toml)) to build `rig-cli/` and `runtime-rs/` from source
- Optional: [devenv](https://devenv.sh) for monorepo DX (`devenv shell` / direnv)
- Optional: [secretspec](https://secretspec.dev) for agent secret manifests (`rig secrets check`) and S3 publish credentials (`scopes.s3`)
- Optional: [direnv](https://direnv.net) for automatic project-shell activation (see below)
- A system CA bundle for HTTPS: rig and rig-runtime trust the OS certificate store (the macOS keychain, or `ca-certificates` / `SSL_CERT_FILE` on Linux) and bundle no roots of their own

## Quick start

```bash
rig help
rig agent list                 # catalog and pulled agents
rig layer list
rig inspect gitlab
rig inspect devops             # shows the resolved compose layers
rig agent build devops         # nix build .#agents-devops + .#agents-devops-root
rig agent build deepwriter --harness opencode

# Run a published agent against the current directory: a chat in a
# terminal, or one streamed turn with a prompt (reply on stdout).
rig run deepwriter
rig run deepwriter "summarize this repository" > summary.md
rig logs deepwriter -f

# or directly:
nix build .#agents-devops -o .agent
nix flake check
bun run test:nix     # nix flake check (no Rust/Bun in composition)
bun test             # client/ tests

# Writer agent: unslop + OpenCode + DeepSeek + git/SSH secrets.
# Required layer secrets (secretspec profiles.default) must be in .env;
# the runtime injects them into the session.
bash scripts/run-deepwriter.sh
```

`test:nix` runs `nix flake check` — agent packages and checks must not need the Rust or Bun trees.

The runtime's web UI has Hunt end-to-end tests: `scripts/test-e2e.sh` runs them against a local runtime, or against `RIG_RUNTIME_URL` with `RIG_RUNTIME_TOKEN` ([`docs/e2e.md`](./docs/e2e.md)). They are not part of `nix flake check` or CI.

## Author a workspace

Create an empty workspace, then add artifacts to it:

```bash
rig workspace new my-workspace
cd my-workspace
rig layer new notes
rig agent new writer
rig inspect ./layers/notes
rig inspect ./agents/writer/default.nix
rig agent build writer
```

An agent composes explicit layer modules:

```nix
{ layers, ... }:
{
  name = "writer";
  compose = [ layers.notes ];
}
```

`rig layer add <layer>:<tag>` adds a published layer flake to the workspace and
realizes its cached image data. The layer card must include a self-contained
flake archive. It does not edit agent files or add composed dependencies.
One workspace can contain many layers and agents. Build or publish one artifact
by name. `rig workspace update` refreshes the root and every `agents/*` lock.

Verified workflows are recorded in
[`docs/recordings/workspace-compose.cast`](./docs/recordings/workspace-compose.cast)
and
[`docs/recordings/workspace-add.cast`](./docs/recordings/workspace-add.cast),
plus the runtime session in
[`docs/recordings/workspace-session.cast`](./docs/recordings/workspace-session.cast).

## S3 image repositories

Image names include the repository URL. Publish credentials come from **secretspec** (`scopes.s3`). Pull is anonymous HTTPS.

Bare `name:tag` walks `repositories` in the **user-global** config (`$XDG_CONFIG_HOME/rig/config.toml`, default `~/.config/rig/config.toml`). Project `rig.toml` is only named registries. Example: [`docs/rig.config.toml.example`](./docs/rig.config.toml.example). Override the file with `RIG_USER_CONFIG` or the directory with `RIG_CONFIG_DIR`.

```bash
# secrets: copy .env.example → .env (or keyring) via secretspec (AWS_*, …)
rig publish s3://my-bucket/agents/deepwriter:0.1.0
rig publish https://repo.slopkit.dev/agents/deepwriter:latest --path ./agents/deepwriter
rig publish s3://my-bucket/agents/deepwriter s3://my-bucket/agents/devops --tag latest --tag 0.1.0
rig publish --all s3://my-bucket --tag latest
# website = image: https://repo.slopkit.dev/agents/deepwriter/tags/latest

# Store paths land in the repo binary cache ($repo/cache); shared deps upload once.
rig pull s3://my-bucket/agents/deepwriter:0.1.0
rig pull deepwriter:0.1.0      # walks ~/.config/rig/config.toml repositories

# Business cards + repo home (also uploaded on publish)
rig card serve --port 43191
```

Agent and layer pages include breadcrumbs back to the repo index, a central `rig run` / `rig shell` block, published tags with dates, and a per-layer breakdown (skills, secrets, hooks, packages, MCP, sandbox).

## Runtime

Local DX is zero-config. `run`, `logs`, `session`, `attach`, `shell` and `acp` auto-start a
background runtime when no `--runtime` is given. Connection details go to
`$XDG_CONFIG_HOME/rig/runtime.json` (default `~/.config/rig/runtime.json`):

```bash
# `rig run` reuses the session named after the agent (resuming it when it is
# stopped) and creates it otherwise; --new starts another (deepwriter-2, …).
# A local runtime binds cwd at the same path; --workdir picks another:
rig run deepwriter "hello"
#   --workdir clone:https://example.com/project.git#main --clone-depth 0
#   --workdir persistent:deepwriter-project
#   --workdir host:../other
rig run deepwriter -d          # start it and print its address, no turn
rig session prompt deepwriter "and now the tests"
rig session list

# An image as one file: carry it to another machine and run it offline.
rig agent export deepwriter:latest -o deepwriter.rig   # --system a,b; --runnable
rig run ./deepwriter.rig                               # imports, then runs (local runtime)
rig agent import deepwriter.rig                        # or just add it to the inventory
# --runnable also lets a container engine run the harness without rig:
docker load -i deepwriter.rig && docker run -i deepwriter:latest
# Or through any OCI registry:
rig agent push deepwriter:latest oci://ghcr.io/acme/deepwriter:v2   # --runnable for docker pull
rig run oci://ghcr.io/acme/deepwriter:v2                # pulls only the missing store paths

# A session as an encrypted overlay on its base image: continue it elsewhere.
rig session export deepwriter -o review.rig --to github:alice   # your ~/.ssh keys are always in
rig run ./review.rig                                   # a new session with the same conversation
rig session push deepwriter oci://ghcr.io/acme/review:snap1      # or through a registry
rig session move deepwriter @prod                      # continue it on another runner, stop it here

# Enter the session root ($HOME=/home/agent, cwd /home/agent/workdir) via bubblewrap:
# layer packages are on PATH (git, opencode, bash, … for deepwriter).
rig shell deepwriter
# inside: opencode --version && git --version

# Attach maps stdin/stdout to the agent process (logs for HTTP harnesses):
rig attach deepwriter

# Remote runners: add once (a browser login, like `gh auth login`), then name them.
rig runner add prod rig-runtime.example.com   # prints a code; approve it on the runner's /device page
rig runner add ci https://rig.example.com --token "$TOKEN"   # or skip the login
rig runner ls                                  # `rig runner default prod`, `show`, `rm`
rig run deepwriter@prod "…"                    # or --runtime prod
rig session list --runtime prod
rig attach deepwriter --runtime prod
# CI without a saved book: RIG_RUNNER_PROD=https://… RIG_RUNNER_PROD_TOKEN=… rig run x@prod
rig session export review -o r.rig --to @prod  # sealed to the runner: it opens it itself

rig runtime start              # optional: background by default; -f for foreground
```

Session shell requires **bubblewrap** on the host (`rig shell` runs `bwrap` on the runtime). `devenv shell` / direnv puts `bwrap` on PATH and sets `RIG_BWRAP`. Override with `RIG_BWRAP=/path/to/bwrap`.

Restart a stale background runtime:

```bash
rig runtime start              # background (default)
rig runtime start --foreground # or -f
rig runtime restart
rig runtime status
rig runtime stop
```

Bare `devenv shell` / direnv is monorepo DX only (Bun, git, rig, bubblewrap) — no agent layers.
Agent tools live in the session root: `rig agent build` then `rig shell` / `rig attach`.
Inside devenv, `rig` is on PATH and runs the Rust CLI (`cargo run --manifest-path rig-cli/Cargo.toml --`).
On Linux the shell also carries the pinned stable Rust (`1.101.0`), `mbx`, and `pkgs.stdenv.cc`, so `cargo check --workspace`,
`cargo clippy` and `cargo test` run from the checkout. That is the only place a local compile is possible:
a `rig` session root has no cargo and no C compiler, so clippy there is CI-only.

The dev shell carries the pinned [`mbx`](https://mr-boxington.jdx.dev/)
compilation cache: run `mbx build|clippy|test --manifest-path rig-cli/Cargo.toml`
instead of `cargo`, and the `rig` script already does. Export `MBX_REMOTE_TOKEN`
(the `slopkit` group read token) before entering the shell to read what CI
compiled from `mbx-cache.techtailors.net`; without it the store stays local under
`~/.cache/mbx`. Outside devenv, `bash scripts/install-mbx.sh` installs the same
release into `~/.local/bin`.

### Rig box

On a Linux host, `rig box setup` runs the runtime as a systemd user service. `--with t3-env` also makes the host an environment for T3 Code (desktop, web, mobile): it installs T3 and its background service, adds a "Rig" provider whose models are the host's agents, and prints the SSH, Caddy and T3 Connect routes. Setup asks before each change and prints anything that needs root. A rerun includes the add-ons the host already has.

```bash
rig box setup --agents wito-opencode,claude-code
rig box setup --with t3-env --set hostname=t3.box.example.com
rig box status
```

NixOS hosts use the `services.rig-box` module instead. Details: [design](./docs/superpowers/specs/2026-12-19-rig-box-design.md).

### Transcript retention

`DELETE /v1/sessions/{id}` stops a session and removes it, and by default its transcript goes with it. When `RIG_TRANSCRIPT_RETENTION_MS` is above `0`, the runtime keeps the session's ACP updates for that long after the delete. The session disappears from every listing and lookup, and its name is free for a new session. `GET /v1/transcripts/{id}` still serves its transcript until the first GC pass after the window purges the session with its updates. Process logs, the sealed environment and the work spec are removed at the delete either way. Expiry of a recycled session (`RIG_RECYCLE_RETENTION_MS`) keeps its transcript the same way. An agent with its own `lifecycle.retentionMs` keeps nothing past that limit: its sessions are deleted with their transcripts, and a transcript kept by a delete goes when the limit ends, if that is sooner. With the default `0`, a GC pass also purges any tombstone left from an earlier retention setting.

| Variable | Default | Meaning |
| --- | --- | --- |
| `RIG_TRANSCRIPT_RETENTION_MS` | `0` | How long a deleted session's transcript stays readable. `0` deletes it with the session. |
| `RIG_TRANSCRIPT_TOKENS` | empty | Comma-separated secrets that may call `GET /v1/transcripts/{id}` and nothing else. Each must be at least 32 characters and differ from `RIG_RUNTIME_TOKEN`. The runtime token works there too. |

```
GET /v1/transcripts/{id}      Authorization: Bearer <transcript token or runtime token>
200 {"sessionId", "name", "agent", "status", "createdAt",
     "deletedAt": null | "<YYYY-MM-DDTHH:MM:SS.mmmZ>",
     "updates": [{"at": "<YYYY-MM-DDTHH:MM:SS.mmmZ>", "update": { …ACP update… }}]}
401 any other credential
404 the runtime never had the session, or its window has passed
```

A transcript token is accepted only as an `Authorization: Bearer` header on this route. The cookie and the query string are refused, and every other route answers a transcript token with `401`. `POST /v1/gc` reports `transcripts` (the number of purged sessions) only when it is non-zero.

Updates come in the order the runtime stored them. A deleted session's `status` is `stopped`. The route reads the store only: it never resumes, wakes or loads a session. `mem evaluate` reads it to grade memory reads after agency has wiped the session. mem caps a response body at 64 MiB, so a very long transcript may be unreadable by mem.

**Privacy.** A kept transcript holds everything the session saw and said: prompts, code, tool output, review discussion, and any secret a tool printed. With retention on, all of that stays on the runtime's disk for the whole window after the session is deleted. A transcript token reads every session's transcript, live or deleted, for every agent on the runtime. Keep the window as short as the reader needs. Give each reader its own token, so that one can be revoked by removing it from `RIG_TRANSCRIPT_TOKENS` and restarting the runtime. Guard a transcript token the way you guard the runtime token.

A runtime older than this ignores the `deleted_at` column. If you roll back to one, sessions deleted under retention reappear as `stopped` and unnamed until they are deleted again.

## Rig box (T3 Code)

A NixOS host becomes a box that T3 Code desktop, web and mobile drive, with
rig agents as the models of one "Rig" provider:

```nix
# flake inputs: rig.url = "git+https://gitlab.techtailors.net/slopkit/rig";
imports = [ rig.nixosModules.rig-box-t3-env ];   # rig-box alone: the runtime only
services.rig-box = {
  enable = true;
  user = "alice";
  agents = [ "wito-opencode" "deepwriter" ];
  t3.hostname = "t3.box.example.com";   # optional: Caddy + ACME
  t3.connectFor = "me@example.com";     # optional: T3 Connect
};
```

Details: [design](./docs/superpowers/specs/2026-12-19-rig-box-design.md).

## Direnv

[`.envrc`](./.envrc) loads the **project** devenv when you `cd` into the repo
(still no agent layers). Requires [direnv](https://direnv.net) with its shell
hook, and [devenv](https://devenv.sh) on `PATH`.

```bash
# once per clone (after reviewing .envrc)
direnv allow
```

Uses `--secretspec-provider dotenv` so activation does not need a keyring for
the empty root secret set.

Session processes run with `--clearenv`, so the host environment (tokens, agent sockets)
stays out of the sandbox. Set `RIG_BWRAP_KEEP_ENV=1` to keep it while debugging.

Optional overrides: `RIG_RUNTIME_URL`, `RIG_RUNTIME_TOKEN`, `RIG_RUNTIME_INSECURE_TLS=0`,
`RIG_CONFIG_DIR` / `XDG_CONFIG_HOME` / `RIG_USER_CONFIG`, `RIG_BWRAP`, `RIG_BWRAP_KEEP_ENV`.
Logs: `$XDG_CONFIG_HOME/rig/runtime.log`. User config: `$XDG_CONFIG_HOME/rig/config.toml`.

## Architecture

- **Nix** evaluates layers/agents and **materializes** `.agent/` (engine flake `rig.lib.eval` / `rig.lib.materializeAgent`). See [`AGENTS.md`](./AGENTS.md) and the [flake ADR](./docs/adr/2026-08-30-flake-architecture-adr.md) — do not reimplement composition in TypeScript.
- **Root devenv** is monorepo DX only (no agent profiles) — [ADR](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md).
- **Registry** stores flake refs + locks (`flake-ref.json`); pull does not copy trees into materialize.
