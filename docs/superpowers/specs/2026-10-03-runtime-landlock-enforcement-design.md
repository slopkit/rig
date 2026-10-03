# Runtime landlock enforcement (nix backend) — design

- **Date:** 2026-10-03
- **Status:** Deferred (nix sandbox is advisory today)

## Problem

The `nix` backend's real isolation is bubblewrap: `--ro-bind <root> /`,
`--bind <home> /home/agent`, `--bind <workdir> /home/agent/workdir`,
`--tmpfs /tmp`, and `--clearenv`. The layer-declared sandbox
(`fsWriteAllow` / `networkAllow`) is loaded onto the session record but **not
enforced**; the gaps are reported on `SessionRecord.sandbox.gaps`.

## Why `pre_exec` was rejected

Applying landlock in a child `pre_exec` runs **before `exec bwrap`**, on the
**host** mount namespace. bwrap then builds a new namespace:

- `--tmpfs /tmp` is a fresh inode, so a landlock rule for the host `/tmp` does
  not cover it — writes to `/tmp` would be denied (breaks harnesses).
- Guest paths (`/home/agent/...`) do not exist yet, so they cannot be granted.
- Landlock is object/inode-based; granting the host home does not reliably
  cover the post-`pivot_root`/bind view.

## Design

A small static helper, **`rig-enter`**, is executed by bwrap as the command
wrapper:

```
bwrap ... -- /path/to/rig-enter --policy /run/rig-sandbox.json -- <command...>
```

`rig-enter`:

1. Sets `PR_SET_NO_NEW_PRIVS` (required for landlock).
2. Reads the policy (allow-reads-everywhere; write paths = static prefixes of
   `fsWriteAllow` plus essential paths `/home/agent`, `/tmp`, `/dev/null`,
   the XDG dirs under `$HOME`, and `/run` if needed).
3. Builds a landlock ruleset handling the write access rights
   (`WRITE_FILE`, `REMOVE_FILE/DIR`, `MAKE_*`, `REFER` where supported) and
   adds `PathBeneath` rules for the allowlist. Reads are not handled, so they
   stay unrestricted.
4. `execvp`s the real command.

Globs (`/workspace/*`) are mapped to their longest **static directory prefix**;
patterns with no static prefix fail the build (materialize-time check).

Network egress stays **advisory** until a netns/proxy design lands
(each session shares the host netns today).

## Packaging

`rig-enter` is a Rust bin in `runtime-rs` and is added to the session root by
`lib.sessionRootAgent` (under `/libexec/rig-enter`). `Capabilities.fs_enforce`
for `nix` becomes `true` only when the helper is present in the root;
otherwise enforcement is skipped and the gap is reported.

## Tests

- Pure rule computation (static-prefix mapping, essential paths, glob
  rejection) as unit tests.
- A host-gated integration test (like `bwrap.test.ts`'s `RIG_BWRAP_TEST_ROOT`)
  that runs `rig-enter` and asserts writes outside the allowlist fail while
  reads succeed.
