# kit monorepo

Three products (see [`AGENTS.md`](./AGENTS.md)):

| Project | Path | Role |
|---|---|---|
| **kit** | [`kit/`](./kit/) | CLI — compose, pull/push, materialize, call runtime |
| **runtime** | [`runtime/`](./runtime/) | Supervisor + backends (`firecracker`, `nix`, …) |
| **hub** | [`hub/`](./hub/) | Website — **postponed** (scaffold; see [`hub/AGENTS.md`](./hub/AGENTS.md)) |

Shared Nix: **separate flakes** — engine `modules/agent`, each `layers/*`, each `agents/*`, umbrella root (see [flake ADR](./docs/superpowers/specs/2026-08-30-flake-architecture-adr.md)).

## Requirements

- [Bun](https://bun.sh) ≥ 1.1
- [Nix](https://nixos.org) with flakes (composition / `kit compose`)
- Optional: [devenv](https://devenv.sh) + [secretspec](https://secretspec.dev) for `kit build` / `devenv` / `up`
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
nix build .#agents-unslop-sample-opencode -o .agent
nix flake check
bun test
bun run test:nix     # nix flake check (no Bun in composition)
bun run e2e

# Sample agent: pstack unslop + OpenCode + DeepSeek + git/SSH secrets
bun run kit -- compose unslop-sample --harness opencode
export DEEPSEEK_API_KEY=sk-...   # required
bash scripts/run-unslop-sample.sh

# Host devenv shell for an agent profile (layer packages on PATH)
bun run kit -- devenv unslop          # alias → unslop-sample
bun run kit -- devenv unslop-sample
```

`test:nix` runs `nix flake check` — agent packages and checks must not need the Bun tree.

## Runtime (supervisor)

Local DX is zero-config. `sessions create` / `list` / … auto-start a background
runtime if needed. Connection details go to `$XDG_CONFIG_HOME/kit/runtime.json`
(default `~/.config/kit/runtime.json`):

```bash
# Choose exactly one workdir mode; clone also accepts --workdir-ref <ref>.
bun run kit -- sessions create --agent unslop-sample --name unslop \
  --workdir-host "$PWD" --prompt "hello"
# Alternatives:
#   --workdir-clone https://example.com/project.git --workdir-ref main
#   --workdir-persistent unslop-project
bun run kit -- sessions list

# Enter the session root ($HOME=/home/agent, cwd /home/agent/workdir) via bubblewrap:
# layer packages are on PATH (git, opencode, bash, … for unslop-sample).
bun run kit -- shell unslop
# inside: opencode --version && git --version

# Attach opens a PTY in the same session root (not host checkout PATH):
bun run kit -- attach unslop

# optional: start supervisor (background by default; --foreground to attach)
bun run kit -- runtime start
# bun run kit -- runtime start --foreground
```

Session shell and attach require **bubblewrap** on PATH (or set `KIT_BWRAP=/path/to/bwrap`).
For local agent authoring on the host checkout, use `kit devenv [<profile>]` instead of
`kit shell`.

Restart a stale background supervisor:

```bash
kit runtime start              # background (default)
kit runtime start --foreground # or -f
kit runtime restart
kit runtime status
kit runtime stop
```

Bare `devenv shell` is monorepo DX only (Bun, git, kit) — agent layers are not
imported there. Use `kit devenv <profile>` / `devenv --profile … shell` for an
agent host env. Inside either shell, `kit` is on PATH / aliased to `bun run kit --`.

## Direnv

[`.envrc`](./.envrc) loads the **project** devenv when you `cd` into the repo
(still no agent layers). Requires [direnv](https://direnv.net) with its shell
hook, and [devenv](https://devenv.sh) on `PATH`.

```bash
# once per clone (after reviewing .envrc)
direnv allow
```

Uses `--secretspec-provider dotenv` so activation does not need a keyring for
the empty root secret set. Agent host env stays explicit: `kit devenv <profile>`
(or edit `.envrc` to `use devenv --profile <name>` temporarily).

Session processes run with `--clearenv`, so the host environment (tokens, agent sockets)
stays out of the sandbox. Set `KIT_BWRAP_KEEP_ENV=1` to keep it while debugging.

Optional overrides: `KIT_RUNTIME_URL`, `KIT_RUNTIME_TOKEN`, `KIT_RUNTIME_INSECURE_TLS=0`,
`KIT_CONFIG_DIR` / `XDG_CONFIG_HOME`, `KIT_BWRAP`, `KIT_BWRAP_KEEP_ENV`.
Logs: `$XDG_CONFIG_HOME/kit/runtime.log`.

## Architecture

- **Nix** evaluates layers/agents and **materializes** `.agent/` (kit flake `lib.evalKit` / `lib.materializeAgent`). See [`AGENTS.md`](./AGENTS.md) and the [flake ADR](./docs/superpowers/specs/2026-08-30-flake-architecture-adr.md) — do not reimplement composition in TypeScript.
- **Registry** stores flake refs + locks (`flake-ref.json`); pull does not copy trees into materialize.
- **kit** never embeds the supervisor — it talks to **runtime** over TLS + API token.
- Portable hooks materialize for **OpenCode** in v1 (`kit compose --harness opencode`).
- Full decisions: [`AGENTS.md`](./AGENTS.md). Roadmap: [`docs/superpowers/roadmap.md`](./docs/superpowers/roadmap.md).
