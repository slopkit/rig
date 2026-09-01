# kit monorepo

Three products (see [`AGENTS.md`](./AGENTS.md)):

| Project | Path | Role |
|---|---|---|
| **kit** | [`kit/`](./kit/) | CLI — compose, pull/push, materialize, call runtime |
| **runtime** | [`runtime/`](./runtime/) | Supervisor + backends (`firecracker`, `nix`, …) |
| **hub** | [`hub/`](./hub/) | Website — **postponed** (scaffold; see [`hub/AGENTS.md`](./hub/AGENTS.md)) |

Shared Nix: **separate flakes** — engine `modules/agent`, each `layers/*`, each `agents/*`, umbrella root (see [flake ADR](./docs/adr/2026-08-30-flake-architecture-adr.md)).

## Requirements

- [Bun](https://bun.sh) 1.4.0 (pinned in [`devenv.nix`](./devenv.nix))
- [Nix](https://nixos.org) with flakes (composition / `kit compose`)
- Optional: [devenv](https://devenv.sh) for monorepo DX (`devenv shell` / direnv)
- Optional: [secretspec](https://secretspec.dev) for agent secret manifests (`kit secrets`) and S3 publish credentials (`scopes.s3`)
- Optional: [direnv](https://direnv.net) for automatic project-shell activation (see below)

## Quick start (kit CLI)

```bash
bun install          # workspace: kit + runtime
bun run kit -- help
bun run kit -- list-layers
bun run kit -- list-agents
bun run kit -- inspect gitlab
bun run kit -- stack devops          # expands depends → base git gitlab github
bun run kit -- compose devops        # nix build .#agents-devops -o .agent
bun run kit -- compose devops --harness opencode
# or directly:
nix build .#agents-devops -o .agent
nix build .#agents-deepwriter-opencode -o .agent
nix flake check
bun test
bun run test:nix     # nix flake check (no Bun in composition)
bun run e2e

# Writer agent: pstack unslop + OpenCode + DeepSeek + git/SSH secrets
# Required layer secrets (secretspec profiles.default) must be in .env.
# kit injects them into the session; --clearenv drops a host-only export.
bun run kit -- compose deepwriter --harness opencode
bash scripts/run-deepwriter.sh
```

`test:nix` runs `nix flake check` — agent packages and checks must not need the Bun tree.

## S3 image repositories

Image names include the repository URL. Publish uses [Bun.S3Client](https://bun.com/docs/runtime/s3) and **secretspec** (`scopes.s3` — never `process.env` for keys). Pull is anonymous HTTPS.

Bare `name@tag` walks `repositories` in the **user-global** config (`$XDG_CONFIG_HOME/kit/config.toml`, default `~/.config/kit/config.toml`). Project `kit.toml` is only named registries. Example: [`docs/kit.config.toml.example`](./docs/kit.config.toml.example). Override the file with `KIT_USER_CONFIG` or the directory with `KIT_CONFIG_DIR`.

```bash
# secrets: copy .env.example → .env (or keyring) via secretspec (AWS_*, …)
bun run kit -- publish s3://my-bucket/agents/deepwriter@0.1.0
bun run kit -- push repo.slopkit.dev/deepwriter:latest
# bun run kit -- push repo.slopkit.dev/deepwriter:latest ./agents/deepwriter
# also: nix run .#publish-agents-deepwriter   # KIT_S3_BUCKET or KIT_IMAGE
# website: https://repo.slopkit.dev/agents/deepwriter/latest/
# image (kit pull): https://repo.slopkit.dev/agents/deepwriter@latest

# Shared layer NARs are stored once by sha256 (nars/<hash>.nar).
bun run kit -- pull s3://my-bucket/agents/deepwriter@0.1.0
bun run kit -- pull deepwriter@0.1.0   # walks ~/.config/kit/config.toml repositories

# Business cards + repo home (also uploaded on publish)
bun run kit -- card serve --port 43191
```

## Runtime (supervisor)

Local DX is zero-config. `sessions create` / `list` / … auto-start a background
runtime if needed. Connection details go to `$XDG_CONFIG_HOME/kit/runtime.json`
(default `~/.config/kit/runtime.json`):

```bash
# Choose exactly one workdir mode; clone also accepts --workdir-ref <ref>.
# Default name is the exact --agent (`deepwriter`), then deepwriter-alpha, …
# then deepwriter-alpha-alpha, deepwriter-alpha-bravo, …
bun run kit -- sessions create --agent deepwriter --workdir-host "$PWD" --prompt "hello"
# Alternatives:
#   --workdir-clone https://example.com/project.git --workdir-ref main
#   --workdir-persistent deepwriter-project
bun run kit -- sessions list

# Enter the session root ($HOME=/home/agent, cwd /home/agent/workdir) via bubblewrap:
# layer packages are on PATH (git, opencode, bash, … for deepwriter).
bun run kit -- shell deepwriter
# inside: opencode --version && git --version

# Attach opens a PTY in the same session root (not host checkout PATH):
bun run kit -- attach deepwriter

# optional: start supervisor (background by default; --foreground to attach)
bun run kit -- runtime start
# bun run kit -- runtime start --foreground
```

Session shell and attach require **bubblewrap** on the host (`kit shell` / attach run `bwrap` outside the session). `devenv shell` / direnv puts `bwrap` on PATH and sets `KIT_BWRAP`. Override with `KIT_BWRAP=/path/to/bwrap`.

Restart a stale background supervisor:

```bash
kit runtime start              # background (default)
kit runtime start --foreground # or -f
kit runtime restart
kit runtime status
kit runtime stop
```

Bare `devenv shell` / direnv is monorepo DX only (Bun, git, kit, bubblewrap) — no agent layers.
Agent tools live in the session root: `kit compose` then `kit shell` / `kit attach`.
Inside devenv, `kit` is on PATH and runs `$DEVENV_ROOT/kit/src/index.ts` (same as `bun run kit --`).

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
stays out of the sandbox. Set `KIT_BWRAP_KEEP_ENV=1` to keep it while debugging.

Optional overrides: `KIT_RUNTIME_URL`, `KIT_RUNTIME_TOKEN`, `KIT_RUNTIME_INSECURE_TLS=0`,
`KIT_CONFIG_DIR` / `XDG_CONFIG_HOME` / `KIT_USER_CONFIG`, `KIT_BWRAP`, `KIT_BWRAP_KEEP_ENV`.
Logs: `$XDG_CONFIG_HOME/kit/runtime.log`. User config: `$XDG_CONFIG_HOME/kit/config.toml`.

## Architecture

- **Nix** evaluates layers/agents and **materializes** `.agent/` (kit flake `lib.evalKit` / `lib.materializeAgent`). See [`AGENTS.md`](./AGENTS.md) and the [flake ADR](./docs/adr/2026-08-30-flake-architecture-adr.md) — do not reimplement composition in TypeScript.
- **Root devenv** is monorepo DX only (no agent profiles) — [ADR](./docs/adr/2026-09-01-root-devenv-dx-only-adr.md).
- **Registry** stores flake refs + locks (`flake-ref.json`); pull does not copy trees into materialize.
