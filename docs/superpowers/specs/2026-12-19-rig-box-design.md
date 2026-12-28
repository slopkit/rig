# Design: rig box — a runner that is also a T3 Code environment

**Status:** Draft
**Date:** 2026-12-19
**Track:** M4, as two parallel tracks (NixOS module, `rig box setup`), plus the SSH server channels as a third, optional track
**Related:** [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [agents as models](./2026-12-19-acp-agents-as-models-design.md), [run, export, overlays](./2026-11-29-run-export-overlays-design.md)

**Amended 2026-12-27:** T3 Code is an add-on (see [Add-ons](#add-ons)). A plain setup, and `nixosModules.rig-box`, run the runtime only. Where this document describes the T3 steps, it describes the `t3-env` add-on.

## Goal

One command or one NixOS option turns a Linux host into a box: `rig-runtime`
and `t3 serve` run as the same user, T3 has a "Rig" provider whose models are
the box's agents, and the user can reach it from T3 desktop, web or mobile.

## Components on a box

| Component | How it runs | Notes |
|---|---|---|
| `rig-runtime` | user service | plain HTTP on loopback `127.0.0.1:7443` (`RIG_RUNTIME_PLAIN=1`), administrative token in `~/.config/rig/box-admin-token`, T3's scoped JWT in `~/.config/rig/box-runtime-token` (ADR rule 1 as amended; see [T3's scoped token](#t3s-scoped-token)) |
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

### As implemented (M4b)

`rig box setup [--yes] [--agents a,b] [--with t3-env] [--set key=value]` and
`rig box status [--with t3-env] [--json]` (`rig-cli/src/cli/commands/rigbox.rs`,
`rig-cli/src/rigbox/`). Three steps: sandbox, runtime unit, `[acp] agents` (from
`--agents`). The `t3-env` add-on (`layers/t3-env/box/`) adds four: T3, browser
(printed), provider seed, routes. Its settings are `hostname`, `connect-for` and
`version` (a T3 version or `latest`).
Every change is asked for; `--yes` answers, and without a terminal nothing
changes. Root-only fixes are printed, never run.

- **Sandbox.** The check runs `bwrap --unshare-user --ro-bind / / … true`;
  only a failure reads `kernel.unprivileged_userns_clone`,
  `user.max_user_namespaces` and `kernel.apparmor_restrict_unprivileged_userns`
  to explain it. The AppArmor fix is a `userns` profile for the bwrap path
  (or the global sysctl).
- **Runtime access** (decided 2026-12-19, same convention as the NixOS
  module): plain HTTP on `127.0.0.1:7443` (`RIG_RUNTIME_PLAIN=1`,
  `RIG_RUNTIME_PORT`), the administrative token generated once and read by
  the unit at start, `runtime.json` written by the runtime start. T3's server
  gets `RIG_RUNTIME_URL` and `RIG_RUNTIME_TOKEN` in its environment (on other
  Linux through `~/.t3/service.env`), and the `rig acp` it starts per thread
  inherits them; the provider instance carries no environment of its own.
  ~~Not a minted JWT~~ Superseded: T3's token is a minted JWT, see
  [T3's scoped token](#t3s-scoped-token).
  The unit records the rig runtime version, so rerunning setup after
  `rig update` rewrites and restarts it.
- **T3** (decided 2026-12-19): pinned to the nightly
  `0.1.17-nightly.20261219.6451` (tag `v0.1.17-nightly.20261219.6451`):
  `curl -fsSL https://t3.codes/install.sh | sh` with that `T3CODE_VERSION`
  (`--set version=` overrides; `latest` drops the pin), then
  `t3 up --yes --no-connect --no-lan` when `t3 status --json` says no service is
  installed, or `t3 service restart` when an installed one has to read a
  changed `service.env`. `--no-connect` keeps the browser sign-in away;
  `--no-lan` because every route reaches T3 on loopback.
- **Routes.** The Caddy site proxies to the port in
  `<T3 home>/userdata/server-runtime.json` (default 3773).

## Add-ons

A box is a runtime that runs as a service. A program beside it is an add-on, and
the rest of the box does not know what it is (decided 2026-12-27, [session view
design](./2026-12-27-t3-session-view-design.md) section 7).

- An add-on belongs to a layer and lives in that layer's directory,
  `layers/<name>/box/`. It is compiled into `rig` through one line in
  `rig-cli/src/rigbox/addon.rs`. Its steps change the user's own machine outside
  any sandbox, so they never come from an image or a registry.
- It implements `AddOn`: its name, the keys `--set` takes, its steps, a status row
  per step, and whether this host has it already. Steps keep the box's shape:
  check, ask, apply.
- `--with <name>` adds it. A host that has it keeps it: a rerun of setup and
  `rig box status` include it without `--with`. For `t3-env` the sign is T3's
  `service.env` pointing at the box runtime.
- An unknown add-on or setting stops setup before anything changes (exit 2).
- On NixOS it is a module that extends `services.rig-box` and reads what it needs
  of the box from the internal option `services.rig-box.addOn`.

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

As implemented: `<stateDir>` is `${T3CODE_HOME:-~/.t3}/userdata`
(`apps/server/src/config.ts`). The field names above are T3's own
(`packages/provider-acp-registry/src/settings.ts`: `source`
`registry|local`, `commandPath`, `commandArgs`, plus `agentId`,
`authMethodId`, `distribution`, `customModels` that rig keeps). Tested range:
0.1.10 (the first release that keeps an ACP provider listed after custom models
are named) up to, not including, 0.2.0; a nightly or preview build
(`-nightly.<yyyymmdd>.<n>`, T3's `cliRelease.ts` format) counts as its
release line, so the pinned `0.1.17-nightly.20261219.6451` passes. Its
`acpRegistry` settings and `providerInstances` schema match 0.1.14's. A `rig` instance of another driver, a
config field of another type, or a file that is not a JSON object is left alone.
`displayName` is set only when missing, so a rename survives a rerun.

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

This extends the server the runtime already runs (opt-in `RIG_SSH_LISTEN`);
it adds no daemon, so the editor ACP proxy ADR's rule 6 (no `openssh` or
`dropbear`) stands. Implemented in M4c.

### Decisions

- **Username.** Resolved per channel, not at login, so a `rig-api`
  connection never creates anything: a session id, then a session name
  (an `unbound` session from an editor's agentless `session/new` has no root
  and is skipped), then an agent of the runner's ACP catalog (M1's list, what
  the model picker offers, by name or ref). An agent gets a session named
  after it with the agent's defaults (persistent workdir named after the
  session id), which is what `rig run <agent>` does remotely minus the
  project workdir; the next login finds that session. Two logins racing for
  one agent end in the same session. `rig` or an empty name addresses the
  runner and answers usage (exit 2), as before; an unknown name says so and
  exits 2.
- **Creating follows ACP `session/new` (M6).** `session:create` and `acp`
  on a token bound to no session (or the administrative token); the
  token's `agents` claim must admit the agent; the session gets the
  token's bag. An SSH key logs in with its JWT's grant but never its bag
  key (the key lives only in the JWT), so `TokenStore::creation_bag` gives
  the session the JWT's `jti` with an empty bag: the JWT owns it, and its
  values arrive when the JWT itself next reaches the session (a prompt, a
  `session/load`, any `/v1/sessions/{id}/…` request), which reseals it.
- **`rig-api` ignores the username.** `ssh -s host rig-api` sends the local
  account's name, and `ssh://me@box` runner URLs carry an arbitrary one.
- **exec** runs `$SHELL -c '<command>'` (`SHELL=/bin/bash`, or
  `RIG_ATTACH_SHELL`) through the same bwrap entry as `/exec/ws`: cleared
  env, the layout variables, `RIG_SESSION_ID`/`_NAME`/`_AGENT`, the client's
  `LANG`/`LC_*` (other `env` requests are refused), `TERM` with a PTY. Exit
  status is the command's (`128 + n` for a signal). stdin is written by its
  own task, so a command that floods stdout before reading stdin cannot
  deadlock; output still buffered when it exits is flushed until 250 ms of
  silence, so a background process that kept stdout does not hold the
  channel.
- **shell** with `pty-req` is `rig shell`'s bash (`--noprofile --norc -i`)
  at the requested size, resized on `window-change`; without a PTY it is
  `bash --noprofile --norc -s` reading stdin.
- **direct-tcpip** connects to `127.0.0.0/8`, `::1` (also IPv4-mapped) or
  `localhost` and nothing else; a refused or unreachable destination is a
  channel-open failure. It is the host's loopback until sessions get a
  network namespace.
- **Authority: one rule for exec, shell and forwards, on SSH and the
  WebSockets** (`ws::may_enter`). The administrative token, or a token
  with `acp` that admits the session; a JWT bound to no session reaches
  only the sessions it created, and another reads as unknown, as on the ACP
  transport. A shell used to take the administrative token on
  `/shell/ws`; the user chose the better UX, since `acp` already runs any
  command (`ssh -t s@runner bash`, `/exec/ws`). For `rig shell` and
  `rig shell .` to work with such a token, `GET /v1/sessions` lists the
  sessions it may enter and `GET /v1/sessions/{id}`, `/by-name/{name}`,
  `/{id}/shell` and `POST /{id}/resume` answer for those (another is a
  404). A forward takes the same rule because a command in the session
  reaches the same loopback; with `rig` only the administrative token
  forwards. The `rig-api` subsystem carries the key's whole grant
  (`TokenStore::mint_grant`: scopes, `agents`, the JWT's `jti`), so the API
  over SSH is no wider than the token's own bearer.
- **States**: `creating` is waited for (15 min); `recycled` starts over
  under its id (`renew_recycled`, as ACP `session/load` does since M3);
  `stopped`, `suspended` and `archived` are resumed (as `rig run` and
  `rig shell .`), each with a stderr line; `failed` is refused with exit 1.
  All refusals print `rig: …` on stderr.
- **Not done:** `sftp`/`scp`, the `+shell` suffix and attaching to the
  harness TTY on a plain login (the [run/export
  spec](./2026-11-29-run-export-overlays-design.md#transports) plan: a plain
  login is the shell here), `-R` (`tcpip-forward`), agent and X11
  forwarding, signals to the command.

### T3 desktop SSH launcher against this server

Checked against `t3code/packages/ssh/src` (`command.ts`, `tunnel.ts`) and in
`openssh_drives_the_t3_launcher_shape` with the system OpenSSH client.

Works:

- Target: a host alias with `Port <ssh port>` and `User <session or agent>`;
  `BatchMode=yes` public-key login with a key bound by `rig runner add`.
  `ssh -G` and `-O check` are client-side.
- Launch: `ssh host sh -c '<case "${SHELL##*/}" … exec "$SHELL" -l -c
  "exec sh -s -- <key>">'` with the script on stdin. `SHELL` is bash, so it
  takes the login-shell branch; stdin EOF, stdout's last line and the exit
  status come through. `RemoteCommand=none`, `RequestTTY=no` change nothing.
- Tunnel: `-n -N -L local:127.0.0.1:port` (direct-tcpip) with
  `ExitOnForwardFailure=yes`; through a ControlMaster, `-T -L …` beside a
  held `sh -c 'exec cat >/dev/null'` exec. `-O cancel -L` is the master's own
  business. `ServerAliveInterval` keepalives get a reply (russh answers
  unknown global requests with failure, which OpenSSH counts).
- The background `nohup … serve` the script starts outlives the exec channel
  (exec does not use `--die-with-parent` or a PID namespace) and listens on
  the host loopback, where the forward reaches it.

Does not work, or unverified:

- The script's tools must exist in the session root: `sh`, coreutils,
  `ps` (procps), `nohup`, `kill`, and `node` on PATH or archive mode. A
  minimal agent image lacks some; no real agent image was tried.
- Archive mode downloads T3's release build into `/home/agent/.t3`. It is
  linked for an FHS system and a session root has no `/lib64` loader, so it
  most likely does not start (the nix-ld question above, inside a session).
- The T3 server it starts is invisible to rig: stopping or recycling the
  session does not stop it, and its port is on the shared host loopback.
- A first login as an agent creates the session inside the launch; a pull
  or build longer than T3's launch timeout fails the launch (retrying finds
  the session).
- A connect-link token or a runner JWT (`acp`, `session:create`) can
  launch, forward and open a shell. A JWT reaches only sessions it created
  (over SSH, ACP or the API), and a session it creates over SSH gets its bag
  only once the JWT itself next reaches it.

## Tests

- NixOS VM test (`checks.x86_64-linux.rig-box`): the end-to-end check of the
  whole box, see "NixOS module as built (M4a)" below.
- Debian container smoke test of `rig box setup --yes`
  (`scripts/test-box-setup.sh`), run by hand: no CI job runs it (CI only
  checks the script's syntax, `rig-cli/tests/scripts_syntax.rs`).
- Manual: desktop SSH launcher, Caddy URL from `app.t3.codes`, mobile via
  Connect, a preview of a dev server started by an agent.

## To verify

Answered while implementing M4a (T3 Code 0.1.17, `packages/ssh/src/tunnel.ts`
and `apps/server/src/cli/browser.ts` in `t3code` at `dfc0f8eb06`).

- **SSH launcher and version matching.** The launcher's runner script uses the
  host's `t3` only when `t3 --version` equals the desktop's version; otherwise
  it downloads that version's archive into `~/.t3/runtime/versions/<v>`, which
  on NixOS starts through nix-ld (the module enables it). It runs that copy
  only for its helper commands. Before starting a server it reads
  `~/.t3/userdata/server-runtime.json`, and when the server named there is
  alive, owned by the same uid and answers, it **adopts** it as an external
  server, whatever its version (`adopt_default_server`). So a desktop of
  another version connects to the box's pinned server instead of starting a
  second one, as long as T3's base directory is the default `~/.t3`. Whether a
  desktop and a server of different versions talk without trouble is T3's
  compatibility promise, not checked here. Decision: the box keeps its pinned
  T3 and does not follow desktop versions; bumping the pin is a module change
  (`layers/t3-env/box/t3code.nix`, plus the seeding script's tested versions). Connect and
  the Caddy URL have no version coupling at all.
- **`t3 browser setup` on NixOS.** Nothing to set up as root: NixOS restricts
  no unprivileged user namespaces through AppArmor (the setup's main job), and
  there is no apt. The downloaded headless Chromium needs its libraries at the
  FHS loader path, so the module adds the setup's Debian library list (nss,
  glib, atk, at-spi, dbus, X11/xcb, xkbcommon, gbm, alsa, expat, plus cups,
  pango, cairo) to `programs.nix-ld.libraries` and installs a font. Not run in
  the VM test (the browser download needs network).
- **T3 Nix package.** nixpkgs ships `pkgs.t3code` with the `t3` command, but
  at 0.1.8 in the pinned nixpkgs (23bf3288), below the seeding guard's 0.1.10
  floor and far from the pinned nightly. Rig packages the upstream release
  archive instead (`layers/t3-env/box/t3code.nix`: `t3-<v>-linux-{x64,arm64}.tar.gz`, hashes
  from the release's `SHA256SUMS`, autoPatchelf, musl addons dropped, not
  stripped because the Node SEA blob lives in the executable). A box can still
  set `t3.package = pkgs.t3code` once nixpkgs catches up.
- ~~How `t3 up` runs without questions or a browser~~ Resolved:
  `t3 up --yes --no-connect --no-lan`. `--yes` alone turns T3 Connect on for a
  new machine, which signs in through a browser.
- ~~Where `sudo t3 browser setup` finds `t3` and the T3 home~~ Resolved: sudo's
  `PATH` usually lacks `~/.local/bin`, so the printed command uses the absolute
  path; under sudo T3 resolves the invoking user's `~/.t3` from `SUDO_USER`,
  and a moved home needs `--base-dir`, which setup adds when `T3CODE_HOME`
  is set.

## NixOS module as built (M4a)

`nixosModules.rig-box` in rig's flake (`nix/rig-box/module.nix`) and, with T3 Code,
`nixosModules.rig-box-t3-env` (`layers/t3-env/box/module.nix`), with
`packages.<linux>.{rig,rig-runtime,t3code}`. Decisions the sections above did
not settle:

- **System units running as the user**, not user units: `rig-box-runtime` and
  `rig-box-t3` start at boot without lingering and order against each other.
  The T3 unit `Requires` the runtime.
- **Runtime access, the same as `rig box setup`.** Plain HTTP on
  `127.0.0.1` on `runtime.port` (7443). The unit generates the administrative
  token once into `~/.config/rig/box-admin-token` (32 random bytes as 64 hex
  characters, no newline, mode 0600; until T3 got its own token this file was
  `box-runtime-token`), exports it as `RIG_RUNTIME_TOKEN` and runs
  `rig runtime start --foreground`, so `runtime.json` is written by the same
  code as on other Linux and `supervisor::background`'s plain-loopback
  fallback finds it. `RIG_RUNTIME_BIN` names the packaged runtime. T3's unit
  carries `RIG_RUNTIME_URL` and T3's scoped `RIG_RUNTIME_TOKEN`, minted by
  `rig-box-t3-token` ([T3's scoped token](#t3s-scoped-token)); the system also
  sets `RIG_RUNTIME_URL` for shells.
- **`runtime.ssh.listen`** (default off) sets `RIG_SSH_LISTEN` for the
  runtime's built-in SSH server. Not exercised by the VM test.
- **Provider command.** `commandPath` is `/run/current-system/sw/bin/rig`, so
  a rig upgrade changes neither T3's settings nor T3's unit.
- **Seeding** (`layers/t3-env/box/seed-t3.py`) runs as `ExecStartPre` of T3's unit,
  before T3 can write the file. A refused guard prints the wizard rows to the
  journal and T3 starts anyway. Its guard is that of `layers/t3-env/box/settings.rs`:
  0.1.10 ≤ version < 0.2.0, a `-(nightly|preview).<8 digits>.<n>` suffix
  counts as its release line, any other suffix is refused. `t3.package`
  defaults to the archive of `T3_PINNED_VERSION`, the nightly
  `0.1.17-nightly.20261219.6451`, whose settings schema has the acpRegistry
  fields (`source`, `commandPath`, `commandArgs`) the seed writes.
- **`[acp] agents`** (`nix/rig-box/acp-agents.py`, tomlkit) is upserted before
  the runtime starts; `agents = null` leaves the config alone.
- **`runtime.workspace`**: the runtime's working directory. A git checkout of
  an agent workspace there makes the runtime build named agents from it; the
  VM test uses this to run offline.
- **`t3.connectFor`** runs `t3 connect --for` once (stamp file in `~/.t3`).
  The command also tries to install T3's own background service; under a
  system unit there is no user bus, so that step reports itself unavailable.
- **VM test** (`checks.x86_64-linux.rig-box`, `nix/rig-box/test.nix`), the
  end-to-end check of the stack, offline: services up as the user, seeded
  provider next to a user's own instance, idempotent seeding, `[acp] agents`,
  the token files and `runtime.json` (T3's environment holds the JWT, never
  the administrative token; rerunning `rig-box-t3-token` keeps a valid
  token), `rig` in a shell with and without
  `RIG_RUNTIME_URL` (one runtime process), the `model` option of `rig acp`
  listing echo, claude-code and codex, a T3 thread turn (`t3 thread start …
  --provider rig --model echo --worktree main --wait`) with exactly one
  `echo` session whose host workdir is the thread's worktree at the same
  guest path and owned by T3's token, `rig shell .` in that worktree reaching
  that session with the owner's administrative token and with T3's token, a
  revoked T3 token re-minted by `rig-box-t3-token` (T3 restarts with the new
  one, the thread's next turn runs in the same session, which the new token
  owns, and `rig shell .` reaches it), and a JWT
  minted on the box (`acp`, `session:create`, `--agent echo`, a bag secret)
  used by a second `rig acp --runtime http://127.0.0.1:7443` client: codex is
  refused, echo binds, and during a held prompt the bag value is in the
  environment of that session's harness and of no process of the thread's
  session. A shell entry (`rig shell`) never carries the bag by design, so
  the test reads `/proc/<pid>/environ`. claude-code and codex are listed
  only: no credentials, no turn. Not covered: Caddy, Connect, the browser,
  the desktop SSH launcher, the SSH server.

## T3's scoped token

Decided 2026-12-19, both installers. The first version gave T3 the
runtime's administrative token; T3's server environment is inherited by
every thread terminal, preview browser and other provider T3 starts, so the
token that can stop any session, read every transcript and mint tokens sat
in all of them.

- **Two files.** `~/.config/rig/box-admin-token` holds the administrative
  token (64 hex, mode 0600). The runtime unit reads it, and
  `rig runtime start --foreground` writes it into `runtime.json`, so the box
  owner's `rig` (an SSH login, a shell on the box) stays administrator:
  `rig runtime`, `rig token`, `rig session` and `rig shell` on any session
  keep working. `~/.config/rig/box-runtime-token` (mode 0600) holds T3's JWT,
  and T3's environment carries only that. A box set up before the split kept
  the administrative token in `box-runtime-token`; both installers move it
  to `box-admin-token` unchanged (`runtime.json`, runner logins and sessions
  are unaffected) and then mint T3's token over it.
- **Scopes.** `acp` (the `/v1/acp` WebSocket: `session/new`, `session/load`,
  prompts, `_rig/agents`, `session/set_config_option`; and `rig shell`, which
  takes `acp` on the sessions the token reaches), `session:create` (the
  bind that creates the session), `upload` (an image attachment,
  `POST /v1/sessions/{id}/files`). Nothing else: `rig acp` calls no other
  route on a local runtime.
- **No `agents` claim.** The runner's `[acp] agents` catalog already decides
  what T3's picker offers; a copy in the token would need a re-mint and a T3
  restart whenever that list changes, for no gain on a one-user box. No
  expiry: the token is re-minted when it stops validating.
- **Label** `t3 on <hostname>`.
- **Idempotent check, one implementation.** `rig box token` (`rigbox::scoped_token`)
  waits for `/healthz`, presents T3's token to `GET /v1/tokens` and keeps it
  when the runtime answers with exactly these scopes and no agent list. A
  401 (revoked, expired, minted with another runner key, record wiped),
  other scopes, a missing file or the administrative token of the old layout
  mint a new one with the administrative token. Setup does this in the T3 step
  (asking first) and writes the new token into `service.env`, which restarts
  an installed T3 service; `rig box status` reports a token that needs
  minting. The NixOS module runs it as the oneshot `rig-box-t3-token`
  (`User=` the box user, `After=`/`Requires=` the runtime, `PartOf=` it so a
  runtime restart reruns the check), and `rig-box-t3` `Requires=` and orders
  after it: rerunning the oneshot (`systemctl restart rig-box-t3-token`)
  restarts T3, so a new token always reaches T3's environment.
- **Ownership survives a re-mint.** A JWT reaches only the sessions it
  created (`token_jti` on the session), so a fresh token would strand every
  T3 thread: `session/load` would answer "unknown session". The mint carries
  `replaces: <old token>` (administrator only): the runtime opens the old
  token (signature and record, ignoring expiry and revocation), copies its
  bag into the new one, revokes it, and moves every session whose
  `token_jti` is the old `jti` to the new one
  (`SessionRegistry::transfer_token_sessions`), so `Token::reaches_session`
  (the one ownership rule, which matches a JWT by `token_jti`) gives them to
  the new token on every surface. SSH keys bound to a live old token move to
  the new one, with its bag key sealed as a binding seals it. A replacement
  is not a revocation of the old token's work: its sessions are not retired
  (stopped and archived) as `DELETE /v1/tokens/{id}` retires them. Tokens the
  old one minted are revoked with it and their sessions retired. The answer
  reports `replaced: { id, sessions, retired }`.
- **Revoking T3's token by hand retires its threads, and re-minting gives
  them back.** `rig token revoke` on T3's token is a revocation: its sessions
  stop and are archived, with their files. The next `rig box token` (setup,
  or the oneshot) replaces the revoked token, the archived sessions move to
  the new one as they are, and each thread's next turn resumes its session
  through `session/load`, as for any archived session. Nothing is woken
  eagerly; a thread nobody opens stays archived and ages out as usual. Alternatives: a stable parent minting
  children does not help, because a JWT does not reach sessions its
  descendants or siblings created; matching ownership by `sub` would make
  every token with the same label share sessions. A token the runner cannot
  open (its key changed, which means its data directory was replaced)
  replaces nothing; its sessions, if any survived, stay reachable by the
  administrator only.
- **Shells.** The owner's shell uses the administrative token from
  `runtime.json` and reaches every session. A T3 thread terminal inherits
  T3's environment, so `rig` there uses T3's JWT: `rig shell .` reaches the
  thread's session (T3's token created it), administrative commands do not
  work there.
- **A JWT never starts a runtime.** When `RIG_RUNTIME_URL` names a runtime
  that does not answer, `supervisor::background` used to start one with
  `RIG_RUNTIME_TOKEN` as its administrative secret and rewrite `runtime.json`.
  It now refuses when that variable holds a JWT (`rigjwt1.…`), so a `rig acp`
  T3 starts while the runtime is down fails with a message instead of
  starting a runtime whose administrator is T3's token.
- **Trust boundary.** Unchanged: the box user can read both files. The split
  keeps the administrative token out of T3's process tree and environment,
  not away from code running as that user.
- **Not migrated.** Sessions T3 created with the administrative token before
  the split have no `token_jti`; T3's new token does not reach them, so those
  threads fail to load in T3. `rig shell` from the owner's shell still
  reaches them. The box shipped the same day, so no adoption path exists.
