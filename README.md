# kit monorepo

Three products (see [`AGENTS.md`](./AGENTS.md)):

| Project | Path | Role |
|---|---|---|
| **kit** | [`kit/`](./kit/) | CLI — compose, pull/push, materialize, call runtime |
| **runtime** | [`runtime/`](./runtime/) | Supervisor + backends (`firecracker`, `nix`, …) |
| **hub** | [`hub/`](./hub/) | Website — **postponed** (scaffold; see [`hub/AGENTS.md`](./hub/AGENTS.md)) |

Shared Nix definitions: `modules/`, `layers/`, `agents/`.

## Requirements

- [Bun](https://bun.sh) ≥ 1.1
- Optional: Nix + [devenv](https://devenv.sh) + [secretspec](https://secretspec.dev) for `kit build` / `shell` / `up`

## Quick start (kit CLI)

```bash
bun install          # workspace: kit + runtime
bun run kit -- help
bun run kit -- list-layers
bun run kit -- list-agents
bun run kit -- inspect gitlab
bun run kit -- stack devops          # expands depends → base git gitlab github
bun run kit -- pull local/gitlab@latest
bun run kit -- push ./layers/gitlab local/gitlab@latest
bun run kit -- compose devops
bun run kit -- compose devops --harness opencode   # writes OpenCode hooks plugin
bun test
bun run test:nix     # Nix-only: materialize/eval without kit TypeScript
bun run e2e          # compose → registry → serve → sessions/ACP/attach/suspend
```

`test:nix` runs `scripts/test-nix.sh` → `nix build -f modules/agent/tests`. It copies only `modules/`, `layers/`, and `agents/` into a clean tree (no `kit/`, `runtime/`, or `package.json`) and builds agents there. If composition depends on Bun, that check fails.
Registries: copy or edit [`kit.toml`](./kit.toml) (see [`kit.toml.example`](./kit.toml.example)). Layer refs look like `registry/name@tag` (prefer `@latest`).

## Runtime (supervisor)

```bash
# Option A — kit serve (auto-generates .kit/certs, default token=dev)
bun run kit -- serve --port 17443

# Option B — manual
bun run scripts/gen-dev-certs.ts
export KIT_TLS_CERT=.kit/certs/dev.crt KIT_TLS_KEY=.kit/certs/dev.key
export KIT_RUNTIME_TOKEN=dev
bun run runtime

# client:
export KIT_RUNTIME_URL=https://127.0.0.1:17443 KIT_RUNTIME_TOKEN=dev KIT_RUNTIME_INSECURE_TLS=1
bun run kit -- sessions create --agent devops --name demo --prompt "hello"
bun run kit -- attach demo
```

See [`runtime/README.md`](./runtime/README.md).

## Architecture

- **Nix** evaluates layers/agents and **materializes** `.agent/` (`modules/agent/kit-eval.nix`, `materialize.nix`). See [`AGENTS.md`](./AGENTS.md) — do not reimplement composition in TypeScript.
- **kit** never embeds the supervisor — it talks to **runtime** over TLS + API token.
- Portable hooks materialize for **OpenCode** in v1 (`kit compose --harness opencode`).
- Full decisions: [`AGENTS.md`](./AGENTS.md). Roadmap: [`docs/superpowers/roadmap.md`](./docs/superpowers/roadmap.md).
