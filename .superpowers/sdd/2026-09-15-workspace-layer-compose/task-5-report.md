# Task 5 report

## Implemented

- Removed the `rig stack` command, help entry, import, and exported `stackOf`
  helper.
- Added `rig inspect <name|path>` lookup precedence:
  explicit filesystem paths, local workspace catalog names, then pulled
  SQLite image references.
- Explicit paths include relative (`./`, `../`) and absolute paths. Image
  URLs and `name@tag` values remain pulled references.
- Pulled cards can be inspected without a workspace.
- Local and pulled output uses common headings and identifies the source.
  Pulled output includes image, store paths, stack/compose metadata, skills,
  MCP, secrets, and sandbox information.
- Updated Nix catalog evaluation for the workspace output contract
  (`.#rig.catalog`), while normalizing compose metadata to the existing
  stack-facing CLI types.
- Kept build workspace-only by validating the original invocation directory
  before the source checkout fallback can be used.

## Tests

Tests were written before implementation and initially failed because the new
inspect exports did not exist. Focused tests now pass:

```text
25 pass, 0 fail
```

This covered inspect lookup/formatting, help and root regressions, and the Nix
evaluation contract. A separate smoke test inspected a pulled card from a
temporary data directory while running from a directory with no workspace.
The build command was also checked from a non-workspace directory and was
rejected before evaluation.

## Concerns

- The existing Nix evaluation tests take about 45 seconds in this checkout
  because each test invokes Nix; no broad test suite was run.
- Pulled layer details are available when the layer has its own SQLite card
  row. Layers only embedded in an agent card remain represented through the
  agent card's layer metadata, as before.

## Review follow-up

- Pulled `name@tag` and URL refs are now resolved from SQLite before any
  catalog evaluation, so an invalid or unavailable `RIG_ROOT` cannot block
  pulled inspection.
- Public Nix evaluation fields and inspect headings now use `compose` and
  `composeDeclared`; old stack names are not used by the Nix evaluation API.
- Focused verification passed:

```text
42 pass, 0 fail
```

This included inspect, help, root, Nix evaluation, session-agent, and card
build tests. The new regression test sets an invalid `RIG_ROOT` and confirms a
pulled `name@tag` still inspects successfully.
