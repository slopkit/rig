# kit

Declarative **layered agents** — compose skills, MCP, secrets, packages, sandbox policy, and hooks the way Docker composes image layers and Nix composes modules.

Built on **Nix modules**, **devenv**, **secretspec**, with a Bun **`kit`** CLI and supervisor. Architecture: [`AGENTS.md`](./AGENTS.md).

## Quick start

```bash
# Needs: Bun, Nix, devenv (https://devenv.sh/getting-started/)
bun install   # optional; bin runs via bun
bun run kit -- list-layers
bun run kit -- list-agents
bun run kit -- inspect gitlab
bun run kit -- stack devops

bun test
```

```bash
devenv --profile devops shell
# or
bun run kit -- shell devops
```

## Mental model

| Docker / Nix | kit |
|---|---|
| Image layer / module | **Layer** (`layers/gitlab`, …) |
| Dockerfile stack | **Agent stack** (`agents/devops`) |
| Registry | **Named registries** (nix +/or OCI) — remote fetch in v1 |
| Container runtime | **Backends**: `firecracker` (prod) / `nix` (debug) |

## Docs

- Design: `docs/superpowers/specs/2026-08-30-agentfile-design.md`
- Plan: `docs/superpowers/plans/2026-08-30-kit-v1-foundation.md`
- Roadmap: `docs/superpowers/roadmap.md`
