# Design: `kit shell` session root (devenv + bwrap)

**Status:** Draft — pending review  
**Date:** 2026-08-31  
**Deciders:** kit maintainers  
**Related:** [flake ADR](./2026-08-30-flake-architecture-adr.md), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

Today `kit shell [<profile>]` enters a **devenv shell on the host checkout**: layer packages on `PATH`, full host filesystem visible. That does not match the intended model:

- Layers define a **filesystem / env** the agent runs in.
- Session **workdir** is chosen at session create (repo clone, persistent dir, or host attach) — not “always the kit monorepo.”
- Interactive shell should **enter that session environment**, not the developer’s laptop tree.

## Goals

1. Layers can contribute a **full subset of devenv configuration** (e.g. `languages.python.enable`, packages, scripts, env) — not only first-class `packages`.
2. Session **root** is built from a **devenv-evaluated** agent/profile (toolchain + packages + env), entered with **bubblewrap / user namespaces** (no sudo).
3. Materialize output is **persisted as `$HOME` contents** and survives suspend/resume.
4. `kit shell` requires an **existing session**: `kit shell <session>` enters that session’s root + workdir.

## Non-goals (this design)

- Firecracker guest layout parity (same *logical* paths later; different backend).
- Replacing `kit attach` in this slice (attach should eventually use the same root; not required to ship together).
- Hub / registry publishing of roots.
- Keeping “devenv shell on monorepo” as the meaning of `kit shell` (may be renamed, e.g. `kit devenv`, in a follow-up).

## Decisions (locked)

| Topic | Choice |
|---|---|
| Root content | Devenv-evaluated agent env as the chroot-like `/` (packages + languages.* + other devenv options layers contribute) |
| Materialize / layer files | Persist under `/home/agent` **as the home root** — no `.agent/` or `/agent` wrapper directory inside the session FS |
| Workdir | Always bind/mount at `/home/agent/workdir`; set at `sessions create` |
| Home | `$HOME=/home/agent` |
| Enter mechanism | bubblewrap / user-ns |
| CLI | `kit shell <session>` — session must already exist |
| Workdir sources | Configurable per session: repository clone, persistent directory, or attached from host |

## Layout

Inside the session root (what the shell sees after bwrap):

```
/                          # FHS-ish root from devenv eval (store-backed, typically read-only binds)
/home/agent/               # $HOME — persisted session home
  AGENTS.md                # materialized layer files (flattened materialize root)
  mcp.json
  stack.json
  runtime.json
  skills/…
  secrets/…
  …                        # whatever materialize emits at its root today
  workdir/                 # session working directory (bind of clone / persist / host path)
```

Notes:

- **No** `/home/agent/.agent/…` and **no** separate `/agent` mount for materialize. The materialize derivation’s root **is** `/home/agent` (minus `workdir`, which is session-owned and must not be overwritten by materialize).
- Materialize may still create **its own** subdirectories (`skills/`, `secrets/`, …). “No wrapper subdirectory” means no extra kit nesting above that tree.
- Host kit monorepo is **not** auto-mounted. Visibility of the project is only via the session workdir configuration.

## Layer → devenv

Layers already have first-class `packages` / `scripts` and a `module` escape hatch. This design requires:

1. **Layers may contribute a full devenv configuration subset** via a supported surface (promote `module` to a real composition path, or equivalent), including options such as:

   ```nix
   languages.python.enable = true;
   languages.python.version = "3.11.3";
   ```

2. Agent/profile evaluation produces a **devenv config** whose closure feeds the session root builder (e.g. `buildFHSEnv` / equivalent package+profile derivation). Recursion hazards (config-dependent imports) must be solved in the Nix modules — not by reimplementing devenv in TypeScript.

3. First-class `packages` remain useful for shared PATH materialize / attach; the **session root** is the devenv-evaluated env, which is a superset.

## Session create

`sessions create` (API + `kit sessions create`) gains an explicit **workdir** (name TBD in implementation plan), for example:

| Kind | Meaning |
|---|---|
| `clone` | Clone a git URL into the session workdir store; mount at `/home/agent/workdir` |
| `persistent` | Reuse a named/persistent directory owned by the runtime |
| `host` | Bind a host path (developer attach) at `/home/agent/workdir` |

Also recorded on the session:

- `agent` (which composition to eval)
- Paths/handles for **rootfs** (devenv/FHS derivation or prepared root) and **home** (persisted materialize + mutable home state)
- Status machine unchanged in spirit (`creating` → `running` / …)

Materialize runs (or is pinned) at session create so `/home/agent` is populated before first `kit shell`.

## `kit shell <session>`

1. Resolve session via runtime API (auto-start runtime as today if needed).
2. Refuse if session missing / stopped / failed (same class of guards as attach).
3. Obtain root + home + workdir mounts from the runtime (or paths the runtime returns).
4. Enter with bwrap roughly:

   - bind root → `/`
   - bind persisted home → `/home/agent`
   - bind workdir → `/home/agent/workdir`
   - `HOME=/home/agent`, cwd `/home/agent/workdir`
   - interactive shell from the root (store bash / devenv shell entry)

5. No requirement that the caller’s cwd is the kit monorepo beyond reaching the CLI and runtime.

## Relationship to current commands

| Today | After |
|---|---|
| `kit shell [<profile>]` → devenv on checkout | **`kit shell <session>`** → bwrap into session root |
| `kit compose` → `.agent` symlink in checkout | Still used for local inspect/compose; session home uses the **same materialize semantics**, placed at `/home/agent` |
| `kit attach` | Host PTY with packages `PATH` today; **should converge** on the same session root later |
| devenv profiles in `devenv.nix` | Remain the authoring/eval surface for agent envs that feed roots |

Rename of “dev shell on monorepo” (if kept) is a small follow-up (`kit devenv` or docs-only).

## Implementation sketch (not a plan)

1. Nix: build session root from devenv-evaluated agent; define home population from `materializeAgent` into a writable home dir template.
2. Runtime: session record fields for workdir kind/source, home path, root path; create populates them.
3. Kit CLI: change `shell` subcommand to session-targeted bwrap enter; wire workdir flags on `sessions create`.
4. Tests: Nix check that root+home layout contract holds; runtime/CLI test that shell enter uses `/home/agent/workdir` and `$HOME`.

## Open points (resolve in implementation plan)

- Exact `sessions create` flag names and API JSON for workdir kinds.
- Whether home persistence is a directory on disk, volume, or store+overlay.
- How much of devenv `enterShell` / processes runs inside bwrap vs host.
- Unifying `attach` PTY with this root in the same milestone or immediately after.

## Success criteria

- Enabling `languages.python` (or equivalent) in a layer/agent devenv config makes `python` available **inside** `kit shell <session>`, not only on the host devenv profile.
- `/home/agent` contains materialized agent files at its root (no `.agent` wrapper).
- cwd is `/home/agent/workdir` and reflects the workdir chosen at session create.
- Host monorepo is not visible unless it was explicitly attached as that workdir.
