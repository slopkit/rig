# Task 6 report

## Implemented

- Added `rig/src/lib/errors.ts` with narrow translations for missing layers,
  dependency cycles, missing flake outputs and inputs, lock/hash mismatches,
  missing workspaces, registry 404/network failures, unfree packages, and
  unsupported systems.
- Unknown Nix failures retain their original text and receive a command/target
  prefix. Compiler and linker output is not rewritten.
- Connected error formatting to Nix evaluation and the build/add/new command
  paths. Missing agents and layers include the relevant `rig new` remedy;
  missing layers also include `rig add` and available names when known.
- Updated help, README, and public usage text to use `rig new`, `rig add`,
  `rig inspect`, compose terminology, and `rig` workspace wording. No
  supported `rig stack` reference remains in the public surfaces.
- Added message/help tests and updated affected contract assertions.

## Verification

- `bun test rig/tests/cli/errors.test.ts rig/tests/cli/help.test.ts rig/tests/cli/workspace.test.ts rig/tests/cli/root.test.ts`: passed.
- `bun test --timeout 30000 rig/tests`: 415 passed, 6 failed. The failures
  were existing unrelated fixture/environment issues (cross-build fixture,
  session shell fixture, materialize output, and registry default config);
  the root-workspace assertion was updated for the intentional wording change.
- A later focused run including `nix-eval.test.ts` passed the non-Nix tests, but
  all four Nix evaluations hit Bun's five-second per-test timeout while Nix was
  evaluating the flake. Earlier in the full run those same evaluations passed
  after roughly 10–11 seconds.
- `git diff --check`: passed.

## Review follow-up

- Fixed out-of-scope context variables in `needKit()` and the `rig add`
  failure path. Missing-workspace and add failures now use the correct
  command/ref context.
- Restricted undefined-variable and missing-attribute layer translation to
  evidence of a layer reference or an explicit layer context. `pkgs` and
  unrelated authoring diagnostics remain intact.
- Routed cycles, missing layer outputs/inputs, duplicate definitions, and
  card-lock mismatches through `formatRigError`, while preserving unknown
  compiler/linker text with command and target context.
- Corrected workspace help: legacy cloning is shown as `rig workspace init`;
  `rig new workspace` is documented as creating an empty workspace.

### Review-fix verification

- Focused review tests: `12 pass`.
- Manual `rig list-layers` from an empty directory: actionable
  `rig new workspace` guidance, no crash.
- Manual `rig add <ref>` from an empty directory: actionable workspace
  guidance, no out-of-scope-variable crash.
- Manual help: `rig workspace --help` documents legacy cloning and
  `rig new --help` documents empty workspace creation.
- `git diff --check`: passed.
