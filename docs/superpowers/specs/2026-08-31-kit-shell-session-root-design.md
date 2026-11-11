# Design: `rig shell` session root (devenv + bwrap)

**Status:** Accepted  
**Date:** 2026-08-31  
**Deciders:** SlopKit maintainers  
**Related:** [flake ADR](../../adr/2026-08-30-flake-architecture-adr.md), root [`AGENTS.md`](../../../AGENTS.md), [implementation plan](../plans/2026-08-31-session-shell-root.md)

## Problem

The old `kit shell [<profile>]` entered a **devenv shell on the host checkout**: layer packages on `PATH`, full host filesystem visible. That does not match the intended model:

- Layers define a **filesystem / env** the agent runs in.
- Session **workdir** is chosen at session create (repo clone, persistent dir, or host attach) — not “always the rig monorepo.”
- Interactive shell should **enter that session environment**, not the developer’s laptop tree.

## Goals

1. Layers can contribute a **full subset of devenv configuration** (e.g. `languages.python.enable`, packages, scripts, env) — not only first-class `packages`.
2. Session **root** is built from a **devenv-evaluated** agent/profile (toolchain + packages + env), entered with **bubblewrap / user namespaces** (no sudo).
3. Materialize output is **persisted as `$HOME` contents** and survives suspend/resume.
4. `rig shell` requires an **existing session**: `rig shell <session>` enters that session’s root + workdir.
5. **`rig attach` uses the same session root** in this milestone (PTY inside the bwrap/guest-shaped FS, not host PATH).
6. **Simulate Firecracker as closely as possible** on the `nix` backend: same layout, home/workdir semantics, and in-root processes — different isolation mechanism only.

## Non-goals (this design)

- Implementing the real Firecracker VMM / block devices in this slice (layout and persistence *model* must match what FC will use later).
- Hub / registry publishing of roots.
- Keeping “devenv shell on monorepo” as the meaning of `rig shell` (session shell only; root devenv has no agent profiles).

## Decisions (locked)

| Topic | Choice |
|---|---|
| Root content | Devenv-evaluated agent env as the chroot-like `/` (packages + languages.* + other devenv options layers contribute) |
| Materialize / layer files | Persist under `/home/agent` **as the home root** — no `.agent/` or `/agent` wrapper directory inside the session FS |
| Workdir | Always bind/mount at `/home/agent/workdir`; set at `sessions create` |
| Home | `$HOME=/home/agent` |
| Home persistence | **Same model Firecracker will use later** (guest-visible disk/volume for `/home/agent`; on `nix`/bwrap this is the equivalent bind of that volume — not an ad-hoc overlay unique to bwrap) |
| Enter mechanism | bubblewrap / user-ns (`nix` backend); Firecracker guest later shares the same paths |
| Devenv `enterShell` / processes | **All inside the root** (bwrap today, guest later) — nothing host-side for agent env activation or layer processes |
| Attach PTY | **Same milestone** — attach opens a PTY in this session root (not host `$SHELL` / checkout `.agent` PATH) |
| CLI | `rig shell <session>` — session must already exist |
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
- Materialize may still create **its own** subdirectories (`skills/`, `secrets/`, …). “No wrapper subdirectory” means no extra nesting above that tree.
- Host rig monorepo is **not** auto-mounted. Visibility of the project is only via the session workdir configuration.
- `/nix/store` is no longer always read-only: sessions whose overlay state was prepared get a writable per-session store (overlay over the shared store plus a writable `/nix/var/nix`) — see [writable per-session Nix store](./2026-10-08-writable-session-nix-store-design.md).
- “FHS-ish” means `/bin` plus a `/usr/bin` mirror of it, not a FHS root: a `buildEnv` links packages under `/bin`, and the root builder then symlinks each `/bin` entry into `/usr/bin`, so a script whose shebang is `#!/usr/bin/env bash` or `#!/usr/bin/python3` runs inside the session. `pathsToLink` still carries `/usr`, so a package's own `/usr/lib` files land there, but the mirror covers `/bin` entries only — nothing is added to `/usr/local/bin`.

## Layer → devenv

Layers already have first-class `packages` / `scripts` and a `module` escape hatch. This design requires:

1. **Layers may contribute a full devenv configuration subset** via a supported surface (promote `module` to a real composition path, or equivalent), including options such as:

   ```nix
   languages.python.enable = true;
   languages.python.version = "3.11.3";
   ```

2. Agent/profile evaluation produces a **devenv config** whose closure feeds the session root builder (e.g. `buildFHSEnv` / equivalent package+profile derivation). Recursion hazards (config-dependent imports) must be solved in the Nix modules — not by reimplementing devenv in TypeScript.

3. First-class `packages` remain a convenience for compose/catalog; **session shell and attach** use the devenv-evaluated root (superset), not host PATH injection.

## Session create

`sessions create` (API + `rig session create`) gains an explicit **workdir** (name TBD in implementation plan), for example:

| Kind | Meaning |
|---|---|
| `clone` | Clone a git URL into the session workdir store; mount at `/home/agent/workdir` |
| `persistent` | Reuse a named/persistent directory owned by the runtime |
| `host` | Bind a host path (developer attach) at `/home/agent/workdir` |

Also recorded on the session:

- `agent` (which composition to eval)
- Paths/handles for **rootfs** (devenv/FHS derivation or prepared root) and **home** (persisted materialize + mutable home state)
- Status machine unchanged in spirit (`creating` → `running` / …)

Materialize runs (or is pinned) at session create so `/home/agent` is populated before first `rig shell`.

## `rig shell <session>`

1. Resolve session via runtime API (auto-start runtime as today if needed).
2. Refuse if session missing / stopped / failed (same class of guards as attach).
3. Obtain root + home + workdir mounts from the runtime (or paths the runtime returns).
4. Enter with bwrap roughly:

   - bind root → `/`
   - bind persisted home volume → `/home/agent` (FC-shaped persistence)
   - bind workdir → `/home/agent/workdir`
   - `HOME=/home/agent`, cwd `/home/agent/workdir`
   - run devenv activation / `enterShell` **inside** the root
   - interactive shell from the root (store bash / devenv shell entry)

5. Layer **processes** (MCP, etc.) start **inside** the same root, not on the host.
6. No requirement that the caller’s cwd is the rig monorepo beyond reaching the CLI and runtime.

## `rig attach` (same milestone)

Attach PTY uses the **same** session root and home/workdir mounts as `rig shell`:

- Spawns the interactive shell **inside** bwrap (nix) / guest (firecracker), not `script` on the host with checkout `.agent` PATH.
- Overrides like `RIG_ATTACH_SHELL` remain escape hatches for debug only; default path is session-root bash + in-root env.
- Websocket attach protocol unchanged; only the PTY spawn side moves into the session FS.

## Relationship to current commands

| Today | After |
|---|---|
| `kit shell [<profile>]` → devenv on checkout | **`rig shell <session>`** → bwrap into session root |
| `rig build` → `.agent` symlink in checkout | Still used for local inspect/build; session home uses the **same materialize semantics**, placed at `/home/agent` |
| `rig attach` | **Same session root** as `rig shell` (this milestone) |
| devenv profiles in `devenv.nix` | **Removed** — root devenv is monorepo DX only; agent envs are compose + session roots |

**Related ADRs:** root devenv is monorepo DX only — no agent profiles
([`2026-09-01-root-devenv-dx-only-adr.md`](../../adr/2026-09-01-root-devenv-dx-only-adr.md)).

## Implementation sketch (not a plan)

1. Nix: build session root from devenv-evaluated agent; seed `/home/agent` from `materializeAgent` into the persisted home volume.
2. Runtime: session record fields for workdir kind/source, home volume, root path; create populates them; start in-root processes.
3. Rig CLI: `shell` → session bwrap enter; `attach` → PTY in same root; workdir flags on `sessions create`.
4. Tests: layout contract; shell + attach both see `/home/agent/workdir`, `$HOME`, and in-root toolchains; host monorepo not visible unless host-attached workdir.

## Resolved API

See [`../plans/2026-08-31-session-shell-root.md`](../plans/2026-08-31-session-shell-root.md) for the full implementation plan. Locked choices:

| Topic | Resolution |
|---|---|
| Workdir on create | `workdir.kind` = `host` \| `clone` \| `persistent`; CLI flags `--workdir-host`, `--workdir-clone` (+ `--workdir-ref`, `--workdir-depth`), `--workdir-persistent`; default `{ kind: "persistent", name: "<session-id>" }`. A clone is `git clone --depth 1` unless `depth` is set: `depth: 0` (or `RIG_CLONE_DEPTH=0`) fetches the full history, which a reviewer needs for a merge base |
| Session FS record | `SessionRecord.fs` = `{ homeDir, workdirHostPath, rootStorePath }` |
| On-disk layout | `$RIG_DATA_DIR/sessions/<id>/{home,workdir}` + `root-path` file (FC-isomorphic home volume) |
| Enter | Shared `bwrapEnterArgs` for `rig shell`, `rig attach`, and in-root processes; `RIG_BWRAP` overrides bubblewrap binary |
| Host devenv | Root `devenv.nix` is monorepo DX only (no agent profiles) |

## Success criteria

- Enabling `languages.python` (or equivalent) via layer `packages` makes `python` available **inside** `rig shell <session>` and **`rig attach`**.
- `/home/agent` contains materialized agent files at its root (no `.agent` wrapper).
- cwd is `/home/agent/workdir` and reflects the workdir chosen at session create.
- Host monorepo is not visible unless it was explicitly attached as that workdir.
- Devenv `enterShell` side effects and layer processes run inside the root, not on the host.
- Attach and shell share one session filesystem view.
