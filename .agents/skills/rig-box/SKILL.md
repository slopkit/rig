---
name: rig-box
description: Use when changing `rig box setup|status|token` (`rig-cli/src/rigbox/`), a box add-on (`layers/*/box/`), the NixOS `services.rig-box` modules (`nix/rig-box/`), the T3 Code pin or provider seeding, an add-on's scoped runtime token, or the box tests.
---

# Rig boxes

A box runs `rig-runtime` as a service of one user. The `t3-env` add-on runs `t3 serve`
beside it, and T3's "Rig" provider launches the host's `rig acp`. Two installers build the
same box: `rig box setup [--with t3-env]` on any Linux, `nixosModules.rig-box` or
`rig-box-t3-env` on NixOS. The design and its as-implemented sections, including
every step, file, port and the token convention, are in
[`docs/superpowers/specs/2026-12-19-rig-box-design.md`](../../../docs/superpowers/specs/2026-12-19-rig-box-design.md);
the decision is [`docs/adr/2026-12-19-t3-code-box-adr.md`](../../../docs/adr/2026-12-19-t3-code-box-adr.md).
Update the spec's as-implemented sections in the same change.

## Invariants

- **The box core knows no add-on.** T3 code goes in `layers/t3-env/box/`; `rig-cli/src/rigbox/`
  and `nix/rig-box/` stay free of it, apart from the one line that lists the add-on in
  `addon.rs`. Add-on code is compiled into `rig`: never run code from an image or a registry
  on the host.
- **A box keeps its add-ons.** Setup and status include one that `AddOn::present` finds,
  without `--with`.
- **The two installers stay one box.** Port, token files, file modes, token scopes and the
  seeding rules match between the Rust steps and the NixOS modules. Provider seeding
  exists twice (`settings.rs` and `seed-t3.py` in `layers/t3-env/box/`), with the same tested
  range, suffix rule, field check and upsert: change both.
- **Bump T3 in both installers together:** `T3_PINNED_VERSION` (`layers/t3-env/box/mod.rs`),
  `t3code.nix` next to it (version and both hashes), and `TESTED_MIN`/`TESTED_MAX` in both seeding copies when the new
  release line leaves the range.
- **Ask, never escalate.** Every setup step checks first and is skipped when done; every change
  is a question that `--yes` answers; without a terminal and without `--yes` nothing changes.
  Anything that needs root (sysctls, AppArmor profile, lingering, `t3 browser setup`) is
  printed, never run. Exit `1` only when a step is `blocked`.
- **T3 never holds the administrative token.** T3's environment carries a JWT with exactly
  `acp`, `session:create`, `upload`. A re-mint uses `replaces: <old token>` so T3's threads
  keep their sessions. A JWT in `RIG_RUNTIME_TOKEN` never starts a runtime.
- `rig_core::acp_config` is the one Rust reader and writer of the `[acp] agents` list
  (`rig_runtime_core::acp_catalog` re-exports its reader). Writers keep the file's other keys
  and comments; the NixOS module's `agents` option writes the same key.
- Keep `t3.baseDir` at `~/.t3`: the desktop SSH launcher adopts the server named in
  `~/.t3/userdata/server-runtime.json`.
- `nix/rig.nix` pins the `slopkit-analytics` git dependency's hash; it changes whenever
  `Cargo.lock` moves that dependency.

## Testing a change

1. `cargo test --manifest-path rig-cli/Cargo.toml --test cli_box` (better: `mbx test`): setup
   runs with `PATH` holding only stub `systemctl`, `loginctl`, `bwrap` and `t3`, plus an
   in-process stub of `/healthz` and `/v1/tokens`. A step that calls an unstubbed binary fails
   here instead of reaching the host; add a stub when a step needs a new tool.
2. `scripts/test-box-setup.sh [--binary dist/rig-linux-x64] [--apt]` runs setup as a non-root
   user in `debian:stable-slim` under podman or docker (`--apt` installs the real bubblewrap).
   No CI job runs it, since no runner has a container engine: run it by hand before changing
   the setup steps.
3. `nix build --no-link .#checks.x86_64-linux.rig-box` is the end-to-end NixOS VM test (KVM,
   builds rig from source, offline). It covers the units, seeding and its idempotence, the
   token convention, `rig acp` against `[acp] agents`, a real T3 thread turn, `rig shell .`,
   revoking and re-minting T3's token, and a second ACP client with a bag-carrying JWT
   (`nix/rig-box/test.nix`). Run it for any change to the module, the token, or what a T3
   thread does.
