# ADR: Flake-native kit composition (layers & agents as flakes)

**Status:** Accepted  
**Date:** 2026-08-30  
**Deciders:** SlopKit maintainers  
**Supersedes:** impure `nix build -f modules/agent/….nix --argstr root …` and Bun-side GitHub skill fetch / `layersJson` path injection as the composition boundary  

## Context

Kit materializes agents with Nix (`modules/agent`: eval, materialize, skills, sandbox, hooks). That is an architectural constraint (see root `AGENTS.md`): TypeScript must not reimplement composition or reconstitute store outputs.

The first implementation called Nix with `--impure` and an absolute workspace `root`, discovered `layers/` and `agents/` by scanning the filesystem, and (briefly) treated GitHub skills as a Bun fetch side-channel. That worked for a monorepo demo but:

- Tied composition to a mutable checkout instead of content-addressed inputs.
- Made local examples a special case vs remotely published layers/agents.
- Encouraged “avoid Nix impurity by making the CLI impure instead.”

We need one model where **bundled examples and third-party remotes are the same kind of thing**.

## Decision addendum (2026-08-31): monorepo locks

Relative `path:./…` flake inputs become **mutable locks**. When Nix resolves a git checkout as `git+file://…` and rewrites `flake.lock`, some Nix versions fail with `lock file contains mutable lock` ([NixOS/nix#12320](https://github.com/NixOS/nix/issues/12320)).

**In this monorepo:** the umbrella and example agent flakes take **only `nixpkgs`** as a flake input. Engine, layers, and sibling modules are **`import`ed** from the checkout. Standalone `layers/*/flake.nix` and `agents/*/flake.nix` remain for the output contract; published remotes should use `github:` / `git:` inputs (content-addressed), not relative `path:`.

Compose materializes via root packages (`nix build .#agents-<name>[-opencode]`), not nested path-input flakes.

## Decision

**All Nix composition is flake-native.** Layers and agents are **standalone flakes** with a fixed output contract. The composition engine is a **kit flake** (library + materialize). The monorepo root is an **umbrella** that re-exports bundled flakes for convenience. Remote consumers pull layer/agent flakes by URL the same way they pull local `path:` flakes.

### 1. Kit flake (composition engine)

**Location:** this repository’s Nix modules (root flake outputs and/or `modules/agent` as the engine source).

**Inputs:** `nixpkgs` (and later only other *locked* flake inputs the engine itself needs).

**Exports (normative):**

| Output | Role |
|---|---|
| `lib.evalKit` | Evaluate agent/layer modules → metadata (catalog / layer / agent JSON-shaped attrs) |
| `lib.materializeAgent` | Build the `.agent/` derivation (skills, mcp, sandbox, secretspec, hooks, …) |
| `kitModules.options` | Shared `agent.*` option schema (`options.nix` / `layer.nix`) |

The engine **does not** scan a workspace `layers/` or `agents/` directory. Callers pass **explicit flake inputs / modules**.

### 2. Layer flake (local or remote — identical contract)

Each layer is its own flake (e.g. `layers/gitlab/flake.nix`, or `github:org/kit-layer-gitlab`).

**Normative outputs:**

```nix
outputs = { self, nixpkgs, ... }: {
  # Required: one or more agent modules that define agent.layers.<name>
  kitLayers.<name> = import ./default.nix; # Nix module

  # Optional metadata for catalogs / hub (no build side effects)
  kitLayerMeta.<name> = {
    name = "<name>";
    description = "...";
    depends = [ "git" ]; # soft deps; agent flake still wires inputs
  };
};
```

**Rules:**

- A layer may declare **multiple skills** (`skills = [ … ]`); local `path` and GitHub `repo`+`rev`+**SRI `hash`** are both first-class and resolved **inside Nix** (`pkgs.fetchFromGitHub`), never by the CLI.
- Layer flakes must not assume monorepo paths outside `self`.
- Compatibility test: any flake that exposes `kitLayers.<name>` is a valid kit layer.

### 3. Agent flake (local or remote — identical contract)

Each agent is its own flake (e.g. `agents/devops/flake.nix`).

**Normative inputs:** `nixpkgs`, `kit` (engine), plus **one flake input per layer** in the stack (path, git, or github — locked in `flake.lock`).

**Normative outputs:**

```nix
outputs = { self, nixpkgs, kit, layer-base, layer-gitlab, ... }:
let
  system = "x86_64-linux"; # or flake-utils / eachDefaultSystem
  pkgs = nixpkgs.legacyPackages.${system};
in {
  kitAgent = {
    name = "devops";
    description = "...";
    stack = [ "base" "gitlab" "github" ]; # names; depends expanded by kit lib
  };

  packages.${system}.default = kit.lib.materializeAgent {
    inherit pkgs;
    layers = [
      layer-base.kitLayers.base
      layer-gitlab.kitLayers.gitlab
      # …
    ];
    agentModule = import ./default.nix;
    harness = ""; # or "opencode"
  };
};
```

**Rules:**

- Composition is entirely expressed as **flake inputs + lock file**. No Bun `layersJson` map of absolute cache dirs into materialize.
- Remote agents are pullable via `nix build github:org/my-agent#default` (or registry metadata that points at that flake ref).
- Compatibility test: any flake that exposes `kitAgent` + `packages.<system>.default` (materialized agent) is a valid kit agent.

### 4. Monorepo root flake (umbrella)

The repository root flake:

- Exposes the **kit** engine outputs.
- Re-exports bundled `layers.*` / `agents.*` (or documents path URLs to nested flakes).
- Provides `checks` (nix-only composition tests with **no** dependency on `rig/` or `runtime/` Bun trees).
- May provide convenience aliases (`packages.agents.devops`) that build nested agent flakes.

Bundled layers/agents under `layers/*` and `agents/*` **each have their own `flake.nix`**, so they remain publishable/forkable without the umbrella.

### 5. Kit CLI (Bun) role

Allowed:

- Resolve refs, invoke `nix build` / `nix eval` / `nix flake lock` against flake URLs.
- Registry client that records **flake refs + locked revisions/narHashes** (not opaque directory trees as the build input).
- Runtime HTTP / attach / serve orchestration.

Forbidden:

- `--impure -f modules/agent/materialize.nix --argstr root <cwd>` as the supported compose path.
- Fetching GitHub skills (or other build inputs) in TypeScript and injecting paths into Nix.
- Re-copying store outputs into a hand-built `.agent/` tree.
- A second composition/merge engine in TypeScript.

Preferred compose shape:

```bash
nix build .#agents-devops -o .agent
nix build ./agents/devops#default -o .agent
# or remote:
nix build github:example/kit-agent-devops#default -o .agent
```

### 6. What is not a flake input to materialize

| Concern | Owner |
|---|---|
| `rig/` CLI, `runtime/` supervisor | Separate packages/processes; consume flake outputs |
| Session state, TLS certs, API tokens | Runtime / env |
| User secrets (secretspec providers) | Runtime / devenv secrets — not flake.lock |
| Hub website | Separate product (postponed) |

## Alternatives considered

1. **Keep impure root scan** — simplest monorepo DX; rejects remote-first layers/agents and content-addressed builds. **Rejected.**
2. **Umbrella-only outputs without per-layer flakes** — same output *shape*, but nested trees are not independently pullable. **Rejected** in favor of a `flake.nix` per layer/agent.
3. **OCI-only layer distribution** — useful transport later; does not replace Nix module contracts. May wrap flake builds; not the composition ADR.
4. **Bun registry cache → `layersJson`** — externalizes impurity. **Rejected** as the composition boundary (registry may still *mirror* flakes).

## Consequences

**Positive**

- Local examples and remote layers/agents share one contract.
- Builds are pure by default; pins (`rev` + `sha256` / flake lock) detect upstream changes.
- Kit stays a thin orchestrator; Nix owns eval + materialize.
- Nix-only checks can build agent flakes without Bun.

**Negative / costs**

- More `flake.nix` / `flake.lock` files to maintain.
- First-time compose requires flake evaluation (and network for remote inputs).
- Migration: replace impure TS wrappers; update devenv profiles to consume flake/module outputs; retire filesystem discovery in `kit-eval.nix`.

**Migration notes (implementation follow-up)** — done:

1. Kit + nested layer/agent flakes with the contracts above.
2. `lib.evalKit` / `materializeAgent` take explicit modules (no `root` scan); legacy `kit-eval.nix` removed.
3. `rig build` / `nix-eval.ts` / `materialize.ts` use flake outputs; no `--impure --argstr root`.
4. GitHub skills only via `repo`+`rev`+SRI `hash` in layer modules.
5. Registry stores `flake-ref.json` (url + lock); pull does not inject directory trees into materialize.

## References

- Root [`AGENTS.md`](../../AGENTS.md) — Nix owns eval/materialize.
- [`2026-08-30-agentfile-design.md`](../superpowers/specs/2026-08-30-agentfile-design.md) — layer/agent product design (update in lockstep when implementing).
- Skill resolution: `modules/agent/skill-src.nix` (`fetchFromGitHub` + hash).
