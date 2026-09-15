# Task 2 report: bundled flakes and agent definitions

## Status

Implemented and verified on `feat/workspace-layer-compose`.

## Changes

- Kept every bundled layer flake on the standalone `layer = import ./default.nix` output contract.
- Converted every bundled agent flake to pass a named layer-module attrset to the engine, so agent `compose` entries resolve through the new `layers.<name>` contract.
- Removed `kitAgent` and `stack` from bundled agent flakes. Each now exports its composed agent module as `agent`.
- Moved the umbrella layer catalog to `rig.layers`; `rig.catalog` remains the evaluated catalog of layers and agents.
- Added a Nix check that verifies the umbrella `rig.layers` output.
- Confirmed `layers/opencode` has no import outside its layer tree; all bundled layer module imports are tree-local.

## Verification

- `nix flake check --no-update-lock-file` — passed.
- `nix flake check --no-update-lock-file ./layers/* ./agents/*` (executed per flake) — passed.
- `nix build --no-link --no-update-lock-file .#agents-devops .#agents-deepwriter .#agents-slack-agent-root` — passed.
- `git diff --check` — passed.
- IDE lints for edited Nix files — no errors.

## Concerns

- Nix reports the existing `rig` and `modules` top-level outputs as unknown flake-output names; this is pre-existing and does not fail the check.
- The engine still uses historical `kit-agent-*` derivation names internally; changing those names was outside this task’s bundled-flake contract scope.

## Review follow-up

- Removed the root-flake override that replaced the workspace's evaluated
  `rig.layers` catalog with raw modules. The root now publishes
  `workspace.rig` unchanged.
- Layer catalog exports now serialize dependency composition as layer names,
  avoiding raw recursive module values in the public catalog.
- Added root Nix checks for a bundled layer, nested `gitlab -> git`
  composition, and bundled `devops`/`deepwriter` agent composition including
  the evaluated OpenCode ACP service.
- Updated workspace discovery to ignore ancillary directories that do not
  contain a `default.nix` (the checkout contains a non-layer `layers/s3`
  directory).

Focused review checks:

- `nix build -L --no-link --no-update-lock-file .#checks.x86_64-linux.bundled-layer-compose .#checks.x86_64-linux.bundled-agent-compose` — passed.
