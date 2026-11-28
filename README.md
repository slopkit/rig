# SlopKit Rig monorepo

Three products (see [`AGENTS.md`](./AGENTS.md)):

| Project | Path | Role |
|---|---|---|
| **rig** | [`rig/`](./rig/) | CLI — build, pull/push, materialize, call runtime |
| **runtime** | [`runtime/`](./runtime/) | Session lifecycle + backends (`firecracker`, `nix`, …) |
| **hub** | [`hub/`](./hub/) | Website — **postponed** (scaffold; see [`hub/AGENTS.md`](./hub/AGENTS.md)) |

Shared Nix: **separate flakes** — engine `modules/agent`, each `layers/*`, each `agents/*`, umbrella root (see [flake ADR](./docs/adr/2026-08-30-flake-architecture-adr.md)).

## Requirements

- [Bun](https://bun.sh) 1.4.0 (pinned in [`devenv.nix`](./devenv.nix))
- [Nix](https://nixos.org) with flakes (composition / `rig build`)
- Optional: [devenv](https://devenv.sh) for monorepo DX (`devenv shell` / direnv)
- Optional: [secretspec](https://secretspec.dev) for agent secret manifests (`rig secrets`) and S3 publish credentials (`scopes.s3`)
- Optional: [direnv](https://direnv.net) for automatic project-shell activation (see below)

## Quick start (rig CLI)

```bash
bun install          # workspace: rig + runtime
bun run rig -- help
bun run rig -- list-layers
bun run rig -- list-agents
bun run rig -- inspect gitlab
bun run rig -- inspect devops        # shows the resolved compose layers
bun run rig -- build devops        # nix build .#agents-devops -o .agent
bun run rig -- build devops --harness opencode
# or directly:
nix build .#agents-devops -o .agent
nix build .#agents-deepwriter-opencode -o .agent
nix flake check
bun test
bun run test:nix     # nix flake check (no Bun in composition)
bun run e2e

# Writer agent: unslop + OpenCode + DeepSeek + git/SSH secrets
# Required layer secrets (secretspec profiles.default) must be in .env.
# rig injects them into the session; --clearenv drops a host-only export.
bun run rig -- build deepwriter --harness opencode
bash scripts/run-deepwriter.sh
```

`test:nix` runs `nix flake check` — agent packages and checks must not need the Bun tree.

## Author a workspace

Create an empty workspace, then add artifacts to it:

```bash
rig new workspace my-workspace
cd my-workspace
rig new layer notes
rig new agent writer
rig inspect ./layers/notes
rig inspect ./agents/writer/default.nix
rig build writer
```

An agent composes explicit layer modules:

```nix
{ layers, ... }:
{
  name = "writer";
  compose = [ layers.notes ];
}
```

`rig add <layer>@<tag>` adds a published layer flake to the workspace and
realizes its cached image data. The layer card must include a self-contained
flake archive. It does not edit agent files or add composed dependencies.
One workspace can contain many layers and agents. Build or push one artifact
by name.

Verified workflows are recorded in
[`docs/recordings/workspace-compose.cast`](./docs/recordings/workspace-compose.cast)
and
[`docs/recordings/workspace-add.cast`](./docs/recordings/workspace-add.cast),
plus the runtime session in
[`docs/recordings/workspace-session.cast`](./docs/recordings/workspace-session.cast).

## S3 image repositories

Image names include the repository URL. Publish uses [Bun.S3Client](https://bun.com/docs/runtime/s3) and **secretspec** (`scopes.s3` — never `process.env` for keys). Pull is anonymous HTTPS.

Bare `name@tag` walks `repositories` in the **user-global** config (`$XDG_CONFIG_HOME/rig/config.toml`, default `~/.config/rig/config.toml`). Project `rig.toml` is only named registries. Example: [`docs/rig.config.toml.example`](./docs/rig.config.toml.example). Override the file with `RIG_USER_CONFIG` or the directory with `RIG_CONFIG_DIR`.

```bash
# secrets: copy .env.example → .env (or keyring) via secretspec (AWS_*, …)
bun run rig -- publish s3://my-bucket/agents/deepwriter@0.1.0
bun run rig -- push repo.slopkit.dev/deepwriter:latest
# bun run rig -- push repo.slopkit.dev/deepwriter:latest ./agents/deepwriter
# also: nix run .#publish-agents-deepwriter   # RIG_S3_BUCKET or RIG_IMAGE
# website = image: https://repo.slopkit.dev/agents/deepwriter@latest

# Store paths land in the repo binary cache ($repo/cache); shared deps upload once.
bun run rig -- pull s3://my-bucket/agents/deepwriter@0.1.0
bun run rig -- pull deepwriter@0.1.0   # walks ~/.config/rig/config.toml repositories

# Business cards + repo home (also uploaded on publish)
bun run rig -- card serve --port 43191
```

Agent and layer pages include breadcrumbs back to the repo index, a central `rig pull` / `rig session create` / `rig shell` block, published tags with dates, and a per-layer breakdown (skills, secrets, hooks, packages, MCP, sandbox).

## Runtime (runtime)

Local DX is zero-config. `session create` / `list` / … auto-start a background
runtime if needed. Connection details go to `$XDG_CONFIG_HOME/rig/runtime.json`
(default `~/.config/rig/runtime.json`):

```bash
# Choose exactly one workdir mode; clone also accepts --workdir-ref <ref>.
# Default name is the exact --agent (`deepwriter`), then deepwriter-alpha, …
# then deepwriter-alpha-alpha, deepwriter-alpha-bravo, …
bun run rig -- session create --agent deepwriter --workdir-host "$PWD" --prompt "hello"
# Alternatives:
#   --workdir-clone https://example.com/project.git --workdir-ref main \
#   --workdir-depth 0   # full history (default 1)
#   --workdir-persistent deepwriter-project
bun run rig -- session list

# Enter the session root ($HOME=/home/agent, cwd /home/agent/workdir) via bubblewrap:
# layer packages are on PATH (git, opencode, bash, … for deepwriter).
bun run rig -- shell deepwriter
# inside: opencode --version && git --version

# Attach maps stdin/stdout to the agent process (logs for HTTP harnesses):
bun run rig -- attach deepwriter

# optional: start runtime (background by default; --foreground to attach)
bun run rig -- runtime start
# bun run rig -- runtime start --foreground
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
Agent tools live in the session root: `rig build` then `rig shell` / `rig attach`.
Inside devenv, `rig` is on PATH and runs the Rust CLI (`cargo run --manifest-path rig-cli/Cargo.toml --`).
On Linux the shell also carries the pinned stable Rust (`1.99.1`), `mbx`, and `pkgs.stdenv.cc`, so `cargo check --workspace`,
`cargo clippy` and `cargo test` run from the checkout. That is the only place a local compile is possible:
a `rig` session root has no cargo and no C compiler, so clippy there is CI-only.

The dev shell carries the pinned [`mbx`](https://mr-boxington.jdx.dev/)
compilation cache: run `mbx build|clippy|test --manifest-path rig-cli/Cargo.toml`
instead of `cargo`, and the `rig` script already does. Export `MBX_REMOTE_TOKEN`
(the `slopkit` group read token) before entering the shell to read what CI
compiled from `mbx-cache.techtailors.net`; without it the store stays local under
`~/.cache/mbx`. Outside devenv, `bash scripts/install-mbx.sh` installs the same
release into `~/.local/bin`.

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
