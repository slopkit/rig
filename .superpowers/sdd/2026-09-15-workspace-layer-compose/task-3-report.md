# Task 3 report

## Implemented

- Added `rig new workspace [dir]` with the minimal `rig.lib.workspace` flake.
- Added `rig new layer <name>` and `rig new agent <name>` scaffolding.
- Added automatic empty-workspace initialization for `new layer` and `new agent`.
- Added safe name validation, duplicate artifact checks, and non-empty destination refusal.
- Empty workspaces are detected from the `rig.lib.workspace` flake contract.
- Agent scaffolds use `compose` and explicit `layers.<name>` references for existing local layers.
- Added command help and focused CLI coverage.

## Verification

- Focused tests: `bun test rig/tests/cli/new.test.ts rig/tests/cli/workspace.test.ts rig/tests/cli/root.test.ts rig/tests/cli/help.test.ts`
  - 27 passed, 0 failed.
- Full CLI suite: `bun test rig/tests/cli`
  - 196 passed, 11 failed.
- `git diff --check`: passed.
- IDE lints for changed TypeScript files: no errors.

## Concerns

The full CLI suite has 11 failures outside this task. The failures are existing branch-contract issues in Nix/catalog and session tests: the checkout does not expose the legacy `.#kitCatalog` attribute, the cross-build assertion expects `pkgsCross` in the umbrella flake, and session tests consequently fail during catalog evaluation. The focused Task 3 tests pass.

## Fix round 1

- Exported the workspace helper explicitly from the repository root as `lib = engine.lib`, matching generated workspaces' `args.rig.lib.workspace` contract.
- Resolved ancestor workspaces before auto-initializing `rig new layer|agent`; nested invocations now write into the existing workspace.
- Rejected extra `rig new workspace` positionals and destinations outside the invocation directory while retaining non-empty destination refusal.
- Added comment/string-aware workspace contract detection and regression coverage.

Verification:

- `bun test rig/tests/cli/new.test.ts rig/tests/cli/workspace.test.ts rig/tests/cli/root.test.ts rig/tests/cli/help.test.ts` — 30 passed, 0 failed.
- `nix eval .#lib.workspace` — passed.
- `git diff --check` — passed.
- IDE lints for changed files — no errors.
