# kit monorepo

Three products (see [`AGENTS.md`](./AGENTS.md)):

| Project | Path | Role |
|---|---|---|
| **kit** | [`kit/`](./kit/) | CLI — compose, pull/push, materialize, call runtime |
| **runtime** | [`runtime/`](./runtime/) | Supervisor + backends (`firecracker`, `nix`, …) |
| **hub** | [`hub/`](./hub/) | Website — **postponed** (scaffold; see [`hub/AGENTS.md`](./hub/AGENTS.md)) |

Shared Nix definitions: `modules/`, `layers/`, `agents/`.

## Quick start (kit CLI)

```bash
bun run kit -- list-layers
bun run kit -- list-agents
bun run kit -- inspect gitlab
bun run kit -- stack devops
bun test
```

Architecture and decisions: [`AGENTS.md`](./AGENTS.md).  
Plan: [`docs/superpowers/plans/2026-08-30-kit-v1-foundation.md`](./docs/superpowers/plans/2026-08-30-kit-v1-foundation.md).
