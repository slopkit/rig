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
```

Registries: copy or edit [`kit.toml`](./kit.toml) (see [`kit.toml.example`](./kit.toml.example)). Layer refs look like `registry/name@tag` (prefer `@latest`).

## Runtime (supervisor)

```bash
openssl req -x509 -newkey rsa:2048 -nodes \
  -keyout /tmp/kit-key.pem -out /tmp/kit-cert.pem -days 365 -subj /CN=localhost

export KIT_TLS_CERT=/tmp/kit-cert.pem KIT_TLS_KEY=/tmp/kit-key.pem
export KIT_RUNTIME_TOKEN=dev
bun run runtime

# other terminal:
export KIT_RUNTIME_URL=https://127.0.0.1:7443 KIT_RUNTIME_TOKEN=dev KIT_RUNTIME_INSECURE_TLS=1
bun run kit -- sessions create --agent devops --name demo --prompt "hello"
bun run kit -- attach demo
```

See [`runtime/README.md`](./runtime/README.md).

## Architecture

- **Nix** is the source of truth for layers/agents; OCI is optional export.
- **kit** never embeds the supervisor — it talks to **runtime** over TLS + API token.
- Portable hooks materialize for **OpenCode** in v1 (`kit compose --harness opencode`).
- Full decisions: [`AGENTS.md`](./AGENTS.md). Roadmap: [`docs/superpowers/roadmap.md`](./docs/superpowers/roadmap.md).
