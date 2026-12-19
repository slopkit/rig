# Design: rig box — a runner that is also a T3 Code environment

**Status:** Draft
**Date:** 2026-12-19
**Track:** M4, as two parallel tracks (NixOS module, `rig box setup`), plus the SSH server channels as a third, optional track
**Related:** [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [agents as models](./2026-12-19-acp-agents-as-models-design.md), [run, export, overlays](./2026-11-29-run-export-overlays-design.md)

## Goal

One command or one NixOS option turns a Linux host into a box: `rig-runtime`
and `t3 serve` run as the same user, T3 has a "Rig" provider whose models are
the box's agents, and the user can reach it from T3 desktop, web or mobile.

## Components on a box

| Component | How it runs | Notes |
|---|---|---|
| `rig-runtime` | user service | admin Unix socket; `RIG_RUNTIME_PLAIN=1` on loopback |
| `t3` | user service (`t3 serve`, or `t3 up` on non-NixOS) | pinned version |
| T3 browser | `t3 browser setup` once | headless Chromium for previews |
| Caddy (optional) | system service | one hostname, ACME HTTP-01, proxies to T3 |
| T3 Connect (optional) | `t3 connect --for <email>` | user approves once from another device |
| harness credentials | secretspec on the box (`rig secrets set`) | runner-level secrets |

## NixOS module

`services.rig-box` in rig's flake:

```nix
services.rig-box = {
  enable = true;
  user = "wito";
  agents = [ "wito-opencode" "claude-code" ];   # [acp] agents
  t3.package = pkgs.t3code;                    # Nix-packaged, pinned
  t3.hostname = "t3.box.example.com";          # optional Caddy route
  t3.connectFor = "me@example.com";            # optional
};
```

It enables nix-ld so a T3 release archive downloaded by the desktop SSH launcher
can start, writes the runtime and T3 user units, seeds the T3 provider (below)
and enables Caddy when a hostname is set.

## `rig box setup` (other Linux)

Interactive by default, `--yes` for scripts. Steps, each skipped when done:

1. Check bwrap and unprivileged user namespaces; print the fix when missing.
2. Install and start the runtime as a user service (systemd user unit).
3. Install T3 with the official installer and run `t3 up` without the browser.
4. Run `t3 browser setup` (needs sudo; printed, not run silently).
5. Seed the T3 provider.
6. Print the three routes: SSH host for the desktop launcher, the Caddy snippet,
   and `t3 connect --for`.

## Seeding the T3 provider

Upsert into T3's `<stateDir>/settings.json` (T3 reloads it live):

```json
{"providerInstances": {"rig": {"driver": "acpRegistry", "displayName": "Rig",
  "config": {"source": "local", "commandPath": "/path/to/rig", "commandArgs": ["acp"]}}}}
```

Guarded: T3's version must be one rig was tested with and the existing
`acpRegistry` config, if any, must parse. On mismatch print the wizard rows
instead (`rig-cli/src/acp/editor.rs` `t3_fields`). Idempotent; never touches
other provider instances.

## Routes

- **SSH launcher:** works against the host's sshd. Open question below on
  version matching.
- **Direct URL:** Caddy terminates TLS for one hostname and proxies to T3's
  loopback port. Pair with `t3 pair`.
- **Connect:** `t3 connect --for`; counts against the account's host cap.

## Rig SSH server channels (optional track)

Independent of T3: the built-in russh server (`ssh_server.rs`) gains
session-addressed `exec`, `shell` with a PTY, and `direct-tcpip` to the
session's loopback. The SSH username names the session or agent; an unknown
agent name creates a session from the agent's defaults. Auth stays public keys
bound to tokens. This makes `ssh <session>@runner` and
`ProxyCommand ssh vps rig runner dial-stdio` useful without the box.

## Tests

- NixOS VM test (`nix flake check`): boots the module with the `echo` agent,
  waits for T3, checks the seeded provider, runs the ACP probe through T3's
  settings, starts a thread turn, asserts a rig session bound to the worktree.
- Debian container smoke test of `rig box setup --yes` in CI.
- Manual: desktop SSH launcher, Caddy URL from `app.t3.codes`, mobile via
  Connect, a preview of a dev server started by an agent.

## To verify

- The desktop SSH launcher requires `t3 --version` to equal the desktop's. With
  the box's pinned T3 it may download its own version into `~/.t3/runtime`
  (nix-ld) and start a second server, or adopt the running one through
  `~/.t3/userdata/server-runtime.json`. Decide whether the box should then
  follow desktop versions or document "use Connect or the URL route".
- `t3 browser setup` on NixOS (AppArmor is not used there).
- Whether a T3 Nix package exists upstream or rig packages the release archive
  (autoPatchelf).
