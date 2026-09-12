# Agentfile — Layered Agent Composition

## Problem

AI agents need reusable, composable capability packs (skills, MCP servers, secrets).
Today those pieces are copied ad hoc. We want Docker/Nix-style layers: declare once,
compose many agents.

## Goals

- Define **layers** that each contribute skills, background MCP processes, and secret declarations.
- Compose layers into **agents** (ordered stacks), like image layers or Nix module imports.
- Use **Nix modules**, **devenv** (profiles + processes), and **secretspec** (`extends`, scopes) as the substrate.
- Ship example `gitlab` and `github` layers plus composed agents.

## Non-goals (v1)

- Hosting / orchestrating LLM inference.
- A web UI or marketplace.
- ~~Packaging arbitrary remote layer registries (local + flake imports first).~~ → Flake-native layers/agents are the distribution model; see [flake architecture ADR](../../adr/2026-08-30-flake-architecture-adr.md).

## Approaches considered

1. **Pure devenv profiles only** — layers as `--profile` flags. Simple, but weak typing for skills/MCP/secrets and no first-class agent artifact.
2. **Custom Nix module system (`agent.*`) + devenv profiles + secretspec extends** (recommended) — layers are typed Nix modules; profiles activate them; secretspec inherits per-layer manifests; MCP runs as devenv processes.
3. **New DSL / YAML compiler** — friendly syntax, but duplicates Nix module merge semantics and fights the requested stack.

## Design (recommended)

### Layer

A layer is a Nix module under `layers/<name>/` that sets `agent.layers.<name>`:

- `skills` — paths to `SKILL.md` (and related files)
- `mcp.<server>` — command, args, optional secretspec scope, env
- `secretspec` — path to that layer’s `secretspec.toml` fragment
- optional extra devenv `module` contributions (packages, scripts)

### Agent

An agent is an ordered `stack` of layer names (plus metadata). Activating an agent:

1. Enables those layers (merge order = stack order; later wins on conflicts).
2. Materializes skills into `.agent/skills/`.
3. Writes MCP client config to `.agent/mcp.json`.
4. Points secretspec at a root manifest that `extends` the active layers.
5. Registers MCP servers as devenv `processes`, started via `secretspec run --scope …`.

### Activation

~~devenv **profiles** mirror layers and agents (`gitlab`, `github`, `devops`)~~ —
**superseded.** Root devenv no longer hosts agent profiles; see
[`2026-09-01-root-devenv-dx-only-adr.md`](../../adr/2026-09-01-root-devenv-dx-only-adr.md).

Activation today:

```bash
rig build devops                   # materialize via agent flake
rig session create --agent devops --name demo --workdir-host "$PWD"
rig shell demo                     # session root (layer packages on PATH)
rig attach demo
```

### CLI

`rig` (Bun) wraps inspect/build/sessions/shell/attach/runtime for the same compositions.

## Decisions locked in brainstorming (2026-08-30)

Canonical copy for agents: **`AGENTS.md`** at repo root.

| Topic | Decision |
|---|---|
| Definition | Nix modules + devenv + secretspec; Nix source of truth; OCI optional export |
| Projects | **`rig`** (CLI), **`runtime`** (supervisor/backends), **`hub`** (website, **postponed** — scaffold + `hub/AGENTS.md`) |
| CLI | `rig` — does not embed runtime; calls runtime over TLS + token |
| Registries | Named registries (nix +/or OCI); **remote layer fetch in v1** (core); **hub** website deferred (roadmap) |
| Layers | depends, skills (local **or GitHub repo** via skills CLI model), packages, mcp, secrets, env, files, **sandbox**, hooks, … |
| Sandbox | **Default deny**; egress allow by domain/IP/CIDR; write allow by path; **union of allows — later layers may widen** |
| Files | Conflicts = error unless identical; **mergeable** paths (e.g. `AGENTS.md`) concat in stack order |
| Hooks | Portable events; materialize via hooks module — **OpenCode v1**; other harnesses roadmap |
| Sessions | **Named** (+ id); create may include initial work |
| Auth | **TLS required**; **API token** enough for v1 |
| Harness UI | **tty** and/or **web** per agent; TTY↔web fallback on **roadmap** |
| Warm/cold | Public/global templates **cold**; warm after start + initial config |
| Tags | Arbitrary tags; prefer **`name@latest`**; digests for pins |
| Audit | **Roadmap** |
| Streaming API | **ACP**; `rig attach` = harness UI (remote over TLS+token) |
| Workers | Supervisor owns sessions; CI attaches |
| Backends | **`firecracker`**, **`nix`**; future backends unlocked |
| Suspend (v1) | **Firecracker** only — durable microVM memory snapshots; `nix` has no RAM suspend |
| Cross-platform MicroVM | **Deferred, unlocked** — see roadmap |
| K8s / containers | See roadmap: **container** backend (no RAM suspend); K8s+FC options — unlocked |

## Layer capability model

### Capabilities

`depends`, `skills`, `packages`, `mcp`, `secrets`/`secretspec`, `env`, `files`, `sandbox`, `services`, `processes`, `hooks`, `triggers`, `triggerProvider`, `module`.

### Skills

- Local path to `SKILL.md` / skill dir, **or**
- **GitHub repository** via `pkgs.fetchFromGitHub`: `repo` + required **`rev`** + SRI **`hash`** (`sha256-…`), optional `skill` subdirectory. Nix validates the tree hash; rig does not fetch skills.

### Sandbox (default deny)

- **Network egress:** deny all unless allowed by domain, IP, or subnet (CIDR).
- **Writes:** deny all except supervisor ephemeral paths + layer/agent `fs.writeAllow` paths.
- Stack merge: **union of allows — later layers may widen**. Optional denies with later-wins on the same selector.
- Enforced per backend (Firecracker + guest controls; `nix` best-effort / documented limits).

### Files: merge vs conflict

- **Mergeable** (default set includes `AGENTS.md`; configurable): concatenate contributions in **stack order** (earlier base → later overlay), with separators/provenance.
- **All other paths:** two layers writing the same path → **error** unless content is **byte-identical**.
- Identical content: accept once (no duplicate error).

### Hooks module

Portable hook ids → harness-native install. **v1 target: OpenCode** plugins. Discovery: `docs/superpowers/research/2026-08-30-harness-hooks.md`. Other harnesses on roadmap.

### Remote layers (v1)

`rig pull` / build resolves `registry:layer` refs through named registries into the local cache, then into the Nix layer graph. Local and remote layers compose identically.

## Supervisor session API (sketch)

```
POST /v1/sessions
  { name?: string, agent, backend: "firecracker"|"nix", work?: { … }, … }
  → { id, name, acpUrl, attachUrl }

GET  /v1/sessions/:id
GET  /v1/sessions/by-name/:name
POST /v1/sessions/:id/suspend|resume
DELETE /v1/sessions/:id

# Remote harness UI:
#   rig attach <name|id> --supervisor <url>
#   → authenticated WebSocket/SSH PTY relay to harness
```

## Example

```
layers/gitlab  → SKILL + GitLab MCP + GITLAB_TOKEN + glab + depends(git) + config
layers/github  → SKILL + GitHub MCP + GITHUB_TOKEN
agents/devops  → stack = [base, gitlab, github]
```
