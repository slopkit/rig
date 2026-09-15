# Task 1 report

## Files changed

- Added `modules/agent/workspace.nix` and the workspace fixture under
  `modules/agent/tests/workspace/`.
- Replaced the engine public contract with `lib.eval`, `lib.workspace`, and
  `layers`; added ordered `compose` and resolved composition metadata.
- Updated materialization and session-root callers to consume resolved compose
  names.
- Migrated the umbrella flake, bundled layer flakes, layer modules, and agent
  modules from `kit`/`stack` authoring to `layer`/`compose`.

## Tests

- `nix flake check -L ./modules/agent` — passed; five focused checks ran:
  empty workspace, local composition, nested composition, workspace helper,
  and cycle rejection.
- `nix build -L .#packages.x86_64-linux.agents-devops` — passed.
- `nix flake check -L --no-build .` — passed evaluation of the umbrella
  workspace packages/checks. The command omitted incompatible `aarch64-linux`
  checks on this host.
- `ReadLints` — no linter errors for edited engine and flake files.

## Design decisions

- Layer modules are evaluated into named layer records before agent
  evaluation. Agent and layer `compose` entries therefore retain names for
  cycle and diagnostic handling while still being module-valued authoring
  references.
- `base` is inserted by the resolver and is not required in agent files.
- Workspace-local layers and extra flake inputs are collected into one named
  catalog. An input is accepted only through its `layer` output.

## Concerns

- The existing OpenCode module depended on the old agent-wide `config` and
  stack evaluation model. It was reduced to its package/service contract in
  this migration; the later harness/config-generation task must restore
  generated OpenCode files against the new compose metadata.
- The umbrella flake currently exposes workspace packages as checks for
  evaluation compatibility; the later task should restore dedicated
  behavior-oriented umbrella checks.
- Duplicate-name, missing-layer-output, and invalid-input assertions are
  implemented in the helper/resolver path but are not all represented by
  separate focused derivations yet.

## Review fixes

- The umbrella flake now exports `workspace.layers` as `rig.layers` and keeps
  dedicated engine checks under `checks`; workspace agent packages remain under
  `packages`.
- Removed remaining `stack`, `AGENTFILE_STACK`, `stack.txt`, and stack banner
  terminology from the devenv engine path and renamed touched internal
  compose-order variables/comments.
- Added independent focused assertions for a remote-style `layer` input,
  missing composed layer, duplicate local/input names, invalid module values,
  and cycle handling.

### Review-fix verification

- `nix flake check -L ./modules/agent` — passed; five checks ran.
- `nix flake check -L --no-build .` — passed; dedicated workspace checks and
  workspace package derivations evaluated successfully.
- `nix build -L .#packages.x86_64-linux.agents-devops` — passed.
- `ReadLints` — no diagnostics on edited engine files.

## Scoped re-review fixes

- Renamed the stale `Stack collect` comment in `modules/agent/collect.nix`.
- Corrected `composeed` to `composed` in `modules/agent/layer.nix`.
- Validation: terminology assertions passed and
  `nix flake check --no-build ./modules/agent` passed. The check omitted
  incompatible `aarch64-linux` on this host.
