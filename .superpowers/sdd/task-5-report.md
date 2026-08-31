# Task 5 Report: Attach PTY uses session bwrap

## Status

Complete for the requested attach wiring. Sessions with `fs` now launch the
attach command through `bwrapEnterArgs`; records without `fs` retain the host
`script`/PATH path. `KIT_ATTACH_SHELL` remains the shell selected inside the
sandbox.

## TDD evidence

1. Reworked the WSS test around an injected Nix backend/session filesystem.
   The first run failed because attach printed host paths
   (`HOME=/home/ubuntu`, `pwd=/workspace`) instead of `/home/agent`.
2. Added a focused runtime test using `KIT_ATTACH_SHELL`. Its first run failed
   for the same reason, proving the override still ran on the host.
3. Wired `openAttachPty` to `bwrapEnterArgs` when `session.fs` exists and
   reran both focused tests successfully.
4. The tests inject a validating `bwrap` executable so they are deterministic
   on machines without bubblewrap while still checking root/home/workdir argv,
   filesystem content, WSS relay, and override propagation.

## Implementation

- Session-backed attaches pass `rootStorePath`, `homeDir`, and
  `workdirHostPath` to `bwrapEnterArgs`.
- The interactive `script -qfc` command runs after entering bwrap.
- Spawned shell/session metadata is now supplied in `Bun.spawn` environment,
  making it available to both bwrap and legacy paths.
- Legacy sessions without `fs` keep the prior host `env ... script` command.

## Verification

- `bun test runtime/tests/attach-ws.test.ts`: 1 pass, 0 fail.
- `bun test runtime/tests/attach-runtime.test.ts`: 3 pass, 0 fail.
- `bun test runtime/tests`: 31 pass, 0 fail.
- `bun run test`: 61 pass, 0 fail.

## Commit

- `22b5493 feat(runtime): attach PTY enters session bwrap root`

## Concerns

- The current host environment does not put `bwrap` on PATH; deployment must
  provide the host-side executable.
- A direct check of `agents-unslop-sample-root` exposed upstream root-image
  gaps: bubblewrap cannot create `/dev` or `/home/agent` beneath its read-only
  root, and the root does not contain `script`. The attach wiring is covered
  with injected argv validation, but an actual generated-root attach needs
  those Task 2/4 filesystem/runtime gaps fixed before it can work end to end.

## Critical finding resolution (2026-08-31)

- `bwrapEnterArgs` now resolves `KIT_BWRAP`, then `Bun.which("bwrap")`, creates
  required mount-point directories in argv order, and exposes `/nix/store`.
- The generated root now includes `util-linux` plus placeholders for
  `/home/agent`, `/tmp`, `/dev`, `/proc`, and `/nix/store`.
- `nix build .#agents-unslop-sample-root --print-out-paths --no-link`:
  `/nix/store/msbpkmkivc2q47vzr1vzxlzjvpb4lfjf-kit-agent-unslop-sample-root`.
- Requested focused suite: 6 pass, 0 fail.
- Real bubblewrap smoke against that root: 2 pass, 0 fail. The active
  integration assertion ran `echo "$HOME"; pwd; command -v script; test -f
  "$HOME/stack.json"` and verified `/home/agent`, `/home/agent/workdir`, and
  `/bin/script`.
- Commits: `2f986b2`, `9e9331e`, `674d1a1`.
