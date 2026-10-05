# Design: pull a layer and compose it in a workspace

**Status:** Draft (review)
**Date:** 2026-09-15
**Related:** [flake architecture ADR](../../adr/2026-08-30-flake-architecture-adr.md), [Nix binary cache images](./2026-09-02-nix-binary-cache-images-design.md), root [`AGENTS.md`](../../../AGENTS.md)

## Problem

A kit workspace can pull a published layer and it can compose local layers into an agent. Those are two disconnected transports.

- `rig pull https://repo.slopkit.dev/layers/git@latest` fetches `card.json` and package NARs into the dest store. That is enough to **run** a pulled image. It does not feed `lib.eval` / `materializeAgent`.
- Flake-ref pull (`registry/name@tag` + `rig.toml` `layers.baseUrl`) caches `flake-ref.json` and prints a path. It does not edit the workspace flake.
- Starter workspace `kitLayers` only inherits bundled engine layers plus a sample `notes` agent. Third-party layers have no hook. Root catalog and `agents/<name>/flake.nix` `layerModules` can drift.

Published sample cards (e.g. `git@latest`) have `storePath` and a binary cache. They have no flake URL. A NAR session root is not a Nix module.

## Goal

A reader with a workspace can:

1. `rig add git@latest` (or another published layer)
2. List it on a local agent (`compose = [ layers.git ]`)
3. `rig build` / `rig inspect` see it
4. A session of that catalog agent runs with that layer in the compose list

Third-party layers use the same path as samples. Do not catalog published images in docs.

## Decision

One named image (`https://repo.slopkit.dev/layers/git@latest`) carries **two payloads**:

| Payload | Role |
|---|---|
| `card.json` + binary cache NARs | Run and package cache (`nix copy` of `storePath`) |
| Flake archive (`flake.url` + `narHash` on the card) | Compose (Nix module) |

Nix still merges. The CLI does not merge layers, does not copy dest-store NARs into `.agent`, and does not `import` a session-root store path as a module.

`rig pull` caches both (NARs + prefetch archive). It does not edit the workspace.

`rig add` does that pull, then adds a flake input locked to the archive.

## Public Nix names

Drop leftover `kit` names on the authoring contract. No users yet; change it.

| Old | New |
|---|---|
| Flake input `kit` | `rig` |
| `kit.kitLayers.<name>` | Workspace catalog `{ layers }.<name>`; layer flake output `layer` |
| `.#kitCatalog` | `.#rig.catalog` |
| `kit.lib.evalKit` | `rig.lib.eval` |
| `kit.lib.materializeAgent` | `rig.lib.materializeAgent` |
| `agent.stack` + `agent.layers.<name>.enable` | Agent file `compose = [ layers.… ]` |
| `depends = [ "git" ]` (strings) | Layer file `compose = [ layers.git ]` |
| `rig workspace init` / `rig layer new` | `rig new workspace` / `rig new layer` / `rig new agent` |
| `rig stack` | gone; `rig inspect` shows the resolved layer list |

Umbrella flake in this monorepo still composes **in-tree** bundled agents from local modules. That is not the workspace compose story. Workspaces do not `inherit git` from the engine.

`base` is the exception: `rig.lib.workspace` always prepends `inputs.rig.layers.base`. Agents do not list `base`. The engine flake exports an attrset `layers.<name>` (many in-tree modules). A **published** layer flake exports a single `layer` output. `rig add git` binds `layers.git = inputs.git.layer`.

## Empty workspace

`rig new workspace [dir]` writes only:

```nix
{
  description = "rig workspace";
  inputs.rig.url = "git+https://gitlab.techtailors.net/slopkit/rig?ref=main";
  inputs.nixpkgs.follows = "rig/nixpkgs";
  outputs = args: args.rig.lib.workspace args;
}
```

No sample `notes` layer or agent. `slopkit/rig-workspace` matches this.

`rig.lib.workspace` is the **only** compose list. The engine does not scan a tree by itself; this helper is the caller. It collects:

- Extra flake inputs whose output is `layer` (a Nix module). Input `git` becomes `layers.git = inputs.git.layer`.
- `./layers/<name>/default.nix` → `layers.<name>`.
- `./agents/<name>/default.nix` → agent `name`.

Each assembled layer also carries its own source directory. The workspace injects `source` as a default with the directory the module came from (`layers/<name>`, a flake input's `outPath`, or `layers/base`), and a layer may set `source` itself (`source = ./.` in a standalone layer flake). `rig.lib.eval` exports it as the catalog entry's `dir`, so `rig publish` archives that directory and a consumer passing `layerModules` alone never enumerates sibling layers. `layerDirs` remains as a fallback for a module that carries no `source`.

It exports `packages.agents-<name>` and `packages.agents-<name>-root` per agent, plus `rig.catalog`. `rig build` evals the root. Detection of a workspace is “flake calls `rig.lib.workspace`”, not “both `agents/` and `layers/` exist”.

One workspace holds many layers and agents. `rig build notes` and `rig push …/agents/notes@latest` still take **one** name.

## Commands

```
rig new workspace [dir]
rig new layer <name>
rig new agent <name>
rig workspace update [--input NAME [--ref REF]] [--no-agents]
rig add git@latest
rig inspect <name|path>
```

Delete `rig stack`. Inspect prints the resolved layer list (and the rest of the metadata). No `--stack` flag.

`rig workspace update` owns the lock mechanics a consumer repo would otherwise hand-roll in CI: the workspace root flake and every `agents/*/flake.nix` get `nix flake update`; `--input NAME` narrows to one input (`flake lock --update-input`), `--ref REF` pins it via `--override-input`, and a flake whose lock does not declare that input is skipped with a message. `--no-agents` updates only the root flake. A missing `flake.nix` is an error, not a scaffold.

### `rig inspect`

Works **without** a workspace. Lookup, first match wins:

1. **Path** (`./layers/lol`, `./lol`, `layers/lol`, `agents/notes`, absolute): a directory or a `default.nix`. Layer vs agent from the file (agent has `name` + `compose = [ … ]`; layer is the module body). Print `path:` as the resolved directory. Missing path: `no layer or agent at ./lol`.
2. Bare `name`: if cwd is a workspace and `name` is a local layer or agent, that wins (layers before agents, same as today).
3. Else a pulled image in SQLite: `name@tag`, image URL, or bare `name` (`@latest` if several tags).
4. Else: not found. Hint `rig add` / `rig pull` / `rig new`.

`name@tag` and URLs skip the workspace catalog and inspect the pulled card. They are not treated as paths.

Pulled output uses the stored `card.json` (description, compose list, skills, MCP, secrets, `image`, `storePath`). Local output uses `.#rig.catalog` / `rig.lib.eval`. Same headings so local vs pulled is obvious (`path: agents/notes` vs `image: https://…/layers/git@latest`).

`rig inspect` is not `needKit`. `rig build` still needs a workspace.

`rig new layer` / `rig new agent` with no workspace in cwd (or the given dir) write the empty flake first, then the file. Already in a workspace: only the new layer or agent. Refuse an existing name.

`rig add <name>@<tag>` (tag defaults to `latest`):

1. Resolve the image card (same as `rig pull`)
2. Fail if the card has no `flake` (`url` + `narHash`): pull for run still works
3. Prefetch the archive into the Nix store; realize package NARs when `storePath` is present
4. Add flake input `<name>` locked to that archive
5. Do not edit `agents/*/default.nix`
6. Do not recurse `compose` dependencies (if `gitlab` composes `git`, the user adds `git` too, or eval fails)

## Authoring files

Layer file. The name is the directory or the `rig add` input. The file is the module body. No `rig.layers.notes = { … }` wrapper.

```nix
# layers/notes/default.nix
{ pkgs, ... }:
{
  description = "Scratch notes conventions.";
  packages = [ pkgs.hello ];
}

# layers/gitlab/default.nix
{ layers, pkgs, ... }:
{
  description = "GitLab CLI and forge conventions.";
  compose = [ layers.git ];
  packages = [ pkgs.glab ];
}
```

Agent file. `compose` is a list of **modules**, later wins. No `stack`, no `enable`.

```nix
# agents/notes/default.nix
{ layers }:
{
  name = "notes";
  description = "What this agent is for.";
  compose = [
    layers.notes
    layers.git
  ];
}
```

`rig.lib.workspace` imports agent and layer files with `pkgs` and the catalog attrset `layers` in scope (`specialArgs`, or function args if the file is a function). The explicit `layers.git` references make missing modules easier to identify.

Eval prepends each listed module’s own `compose` list (then implicit `base`). `compose = [ layers.gitlab ];` still includes `git` if gitlab’s file lists it. Optional helpers are not required.

Each catalog entry keeps its **name** (directory or input) for errors, cycles, and materialize. The module file does not repeat that name.

Published layer flake:

```nix
{ self }: {
  layer = import ./default.nix;
}
```

The archive is self-contained (`self` only). A layer that imports outside its tree (today: `layers/opencode` → `../../modules/agent/collect.nix`) fails publish until that import lives in the layer.

## Publish and pull

On layer publish, upload the existing cache NARs and card, plus a flake archive of the layer directory. Set `card.flake = { url, narHash }` (sibling object is fine; the card must point at it).

`rig pull git@latest` realizes NARs, prefetches the archive, records the image. No flake.nix edit.

Layer cards without `flake` remain pullable for run. They cannot be `rig add`ed.

## Errors

Engine `throw`s in plain language so raw `nix build` is readable. `rig build` / `inspect` / `add` / `new` / `publish` always name the command and the agent or layer. Unknown failures print `rig: while <command> <target>:` plus the Nix text. No stack traces unless `RIG_DEBUG=1`. Compiler/linker failures keep the Nix log, prefixed `while building agent 'notes' (layer 'git'):`.

Engine:

| Case | Message |
|---|---|
| Missing `layers.git` / undefined `git` | `layer 'git' is not in this workspace` + `rig add git@latest` / `rig new layer git` + `available: …` |
| Cycle | `layer cycle: gitlab → git → gitlab` |
| Duplicate name (`./layers/git` and input `git`) | `layer 'git' is defined twice (layers/git and flake input git)` |
| Input has no `layer` output | `flake input 'git' has no 'layer' output` |
| Wrong type | `layer 'git' must be a Nix module (got ${type})` |
| Missing agent | `agent 'notes' not found (agents/notes). Create it: rig new agent notes` |
| File path clash / bad sandbox | Keep current engine text; include layer names |
| Publish import outside `self` | `layer 'opencode' imports a path outside the layer (…); the flake archive must be self-contained` |
| `rig add` and card has no `flake` | `layer 'git' has no flake archive; rig pull still works for run` |

CLI maps Nix leftovers to the same tone: `undefined variable` / `attribute missing` → missing-layer; narHash mismatch → archive does not match the card lock; missing `flake.nix` → not a workspace, `rig new workspace`; missing flake input → `rig add …`; HTTP 404 → no layer at repo; DNS/network → could not reach host; unfree → name the package; missing system attr → host vs have.

`add` / `new` CLI errors (existing name, dest not empty) use the same tone.

## Tests

Failing tests first. Nix checks (`bun run test:nix`) on a fixture workspace that calls `rig.lib.workspace`: empty (only implicit `base`); local layer + agent; extra input with `layer` output on `{ layers }`; nested `compose = [ layers.git ]` expansion; cycle; duplicate name; missing `layer` output; existing file-clash / sandbox engine checks.

CLI: `rig new workspace` empty flake; `rig new layer` / `rig new agent` scaffold + auto-init; refuse existing names; `rig add` against a fake registry with `flake` on the card (input + lock) and without (add message); `build` / `inspect` see the layer after add + list; `inspect` on a pulled image with no workspace; `inspect git@latest` uses the pulled card even inside a workspace; `inspect ./layers/lol` and `inspect ./lol`; no `rig stack` command; stderr fixtures for mapped Nix leftovers.

## Out of scope

- Website how-to (`slopkit/rig-website`) until this path is verified.
- Composing from a dest-store NAR / session-root path.
- `inherit git` from the engine as the workspace compose path (third-party would not work). `base` remains implicit from the `rig` input.
- Recursing `rig add` along layer `compose` lists.
- Editing agent files from `rig add`.
- `rig stack` (removed).
- Secrets / `scopes.s3` / push credentials.

## Repos

| Repo | Change |
|---|---|
| `slopkit/rig` | Engine `rig.lib.workspace` / `rig.lib.eval`, public rename, publish flake archive + `card.flake`, CLI `new` / `add`, error mapping, Nix + Bun tests, make `opencode` (and any other layer) self-contained |
| `slopkit/rig-workspace` | Empty flake only; no notes sample |
| `slopkit/rig-website` | Later, after the CLI path works |
