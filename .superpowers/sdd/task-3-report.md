# Task 3 Report: Nix backend create prepares session FS

## Status

Complete. Nix session creation now resolves the selected agent's materialize
and root outputs, prepares the per-session filesystem, and returns the
resulting filesystem paths on the session record.

## TDD evidence

1. Added `runtime/tests/nix-session-fs.test.ts` using an injected output
   resolver and temporary materialize/root directories.
2. Initial run failed because `createNixBackend` did not accept dependency
   options and treated the options object as the workspace path.
3. Implemented output resolution and `prepareSessionFs` wiring; the focused
   test passed.
4. Added tests for explicit workdir propagation and early host-path
   validation. Both failed as expected: the store discarded `workdir`, and
   the handler resolved outputs before rejecting a missing host path.
5. Wired `workdir` through the handler/store and validated host paths. All
   three focused tests passed.
6. Full-suite regression runs exposed legacy tests coupled to the formerly
   no-op Nix backend. Unit tests now inject a lightweight backend; TLS
   integrations use the root-enabled `unslop-sample` agent.

## Implementation

- `createNixBackend` accepts `{ workspaceRoot?, resolveOutputs? }` while
  retaining the prior string workspace-root call form.
- The default resolver runs `nix build <flake>#agents-<agent>` and
  `nix build <flake>#agents-<agent>-root` with `--print-out-paths --no-link`,
  checks command status, and rejects empty output.
- Create defaults omitted workdirs to
  `{ kind: "persistent", name: sessionId }`.
- Create calls `prepareSessionFs` and stores both the normalized `workdir`
  and prepared `fs` on `SessionRecord`.
- `SessionStore.create` and the session handler accept and forward `workdir`.
- The handler rejects nonexistent host workdirs before invoking the backend.

## Verification

- `bun test runtime/tests/nix-session-fs.test.ts`: 3 pass, 0 fail.
- `bun test runtime/tests`: 27 pass, 0 fail.
- `bun run test`: 57 pass, 0 fail.
- Direct output resolution:
  `nix build .#agents-unslop-sample --print-out-paths --no-link` and
  `nix build .#agents-unslop-sample-root --print-out-paths --no-link`
  both succeeded.

## Commits

- `7dc7340 feat(runtime): nix session create seeds home volume and pins root`
- `0ce27d4 feat(runtime): accept workdir when creating sessions`
- `e843843 test(runtime): isolate session tests from nix builds`
- `891a484 test(runtime): clean read-only materialized fixtures`
- `517f46e test(kit): use root-enabled agent in serve test`

## Concerns

- Task 2 exposes `agents-unslop-sample-root` only. Default Nix creation for
  other catalog agents (including `devops`) will fail until they expose
  matching `agents-<name>-root` outputs.
- Materialize output permissions are copied from the read-only Nix store.
  Integration cleanup makes those fixture trees writable before removal;
  whether session-home seed content should be writable is a follow-up
  filesystem-policy decision.

## Important review fixes

- Removed the unchecked HTTP `CreateSessionBody` cast. The session handler now
  accepts unknown input and parses `workdir` before filesystem or backend work.
- Added exact runtime validation for host (`kind`, `path`), clone (`kind`,
  `url`, optional `ref`), and persistent (`kind`, `name`) workdir objects.
  Unknown kinds, missing or mistyped fields, and extra fields return
  `{ "error": "invalid workdir" }` with HTTP 400.
- Added a defensive failure in `prepareWorkdir` so an invalid kind cannot
  produce an undefined host path even if an internal caller bypasses the HTTP
  boundary.
- TDD red run: `bun test runtime/tests/nix-session-fs.test.ts` failed 1 test
  because an unsupported kind reached output resolution.
- TDD green run: `bun test runtime/tests/nix-session-fs.test.ts`: 4 pass,
  0 fail.
- Regression run: `bun test runtime/tests`: 28 pass, 0 fail.

### Review-fix commits

- `06392d9 test(runtime): cover malformed workdir input`
- `54a9bde fix(runtime): validate session workdir input`
