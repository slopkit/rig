# Design: the hosted runtime as a T3 Code environment

**Status:** Draft
**Date:** 2026-12-23
**Related:** [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md) (amended by this design), [rig box](./2026-12-19-rig-box-design.md), [agents as models](./2026-12-19-acp-agents-as-models-design.md), [editor ACP proxy](./2026-10-31-editor-acp-proxy-design.md)

## Goal

A token holder adds the hosted runtime (`rig-runtime.slopkit.dev`) to T3 Code
desktop as an SSH environment and works there as on a rig box: one T3
environment, a "Rig" provider whose models are the runner's agents, and every
thread its own rig session working on the thread's worktree. Many token holders
share one runner, so nobody reaches another holder's files, servers or
sessions, and a T3 terminal is never a shell in the privileged pod.

Decided with the user on 2026-12-23:

- T3 runs in the runtime pod, not on a separate host.
- Anyone holding a runner token with `session:create` and `acp` may open it.
- T3 desktop's SSH launcher is the route, on the regular SSH port 22.
- T3's server comes from the launcher's release-archive download, cached once
  per version for the whole runner and pulled only when a launch needs a
  version the cache lacks.

## Shape

```
T3 desktop ──ssh t3@ssh.slopkit.dev (port 22)──▶ Traefik TCP ──▶ pod :2222 rig SSH server
                                                                     │ user `t3` → caller's home session
                                                                     ▼
            home session `t3-<owner>` (agent `t3-env`, sandboxed, persistent home)
              t3 serve (release archive, from the shared cache, read-only)
              │  thread N: rig acp (home token) ──▶ runtime /v1/acp on pod loopback
              ▼
            agent session per thread (agent picked in T3's model picker)
              workdir = the thread's worktree, bound from the home session's host path
```

## 1. SSH login lands in the caller's home session

The username `t3` is reserved (next to `rig` and `""` in `RUNNER_USERS`). For a
key bound to token `T`:

- The home session's name is `t3-<owner>`, where `<owner>` is the first 12 hex
  characters of SHA-256 over `T`'s owner id: the JWT's `jti`, the opaque token's
  id, or `admin` for the administrative token. Session names stay unique
  runner-wide, so two holders never collide and neither can address the other's
  home by guessing: `Token::reaches_session` still decides.
- When it does not exist, the server creates it with agent `t3-env`, owned by
  `T` exactly as an agent login is today (`creation_bag`, `creator_token`), and
  needs the same grant (`session:create` + `acp`, or the administrative token).
  A token whose `agents` claim excludes `t3-env` is refused with a message
  naming the claim.
- exec, shell and `direct-tcpip` then address that session, so T3's launcher
  script, its `nohup … serve` and its `-L` tunnel all run there.
- A session-bound token cannot own a home (it cannot create sessions); its
  login as `t3` is refused.

## 2. `direct-tcpip` reaches only the addressed session's listeners

Sessions share the pod network namespace, so every holder's T3 server listens
on the same loopback. A forward today reaches any loopback port. From now on,
for a token that is not administrative, a forward to `127.0.0.1:<port>` (or
`::1`, `localhost`) is accepted only when a process of the addressed session
holds a listening socket on that port: the runtime reads the session's PIDs
(its process tree under the session's bwrap) and matches their socket inodes
against `/proc/net/tcp{,6}` LISTEN rows. Anything else is refused with
"port <n> is not served by this session". The administrative token keeps
today's rule.

## 3. A persistent home

`t3-env` declares `lifecycle.persistentHome = true` (new agent option, read
with the other `lifecycle` keys):

- Recycle never removes the home of such a session; `renew_recycled` keeps it.
  The rest of recycle (processes, nix overlay) still runs.
- `t3-env` sets `idleTimeoutMs = 0` and `recycleAfterMs = 0` (0 = never):
  T3's server runs between logins, and a stop would kill it.
- `recover()` after a pod restart relaunches the session as usual; T3's server
  starts again at the next launch, which the launcher does on its own.

## 4. The home session's runtime credential

`rig acp`, which T3 starts per thread inside the home session, needs to call the
runtime as the home's owner. At every exec and shell into a `t3-env` session the
runtime injects:

- `RIG_RUNTIME_URL=http://127.0.0.1:<runtime port>`
- `RIG_RUNTIME_TOKEN=<home token>`

The home token is minted once per home session and stored on its record:
a JWT that **delegates** to the owner (`delegateOf: <owner id>`), scopes
`acp`, `session:create`, `upload`, the owner's `agents` claim, no expiry, and
it reaches what the owner reaches. Revoking the owner revokes it; deleting the
home revokes it. It never reaches the home session itself through `rig shell`
or exec (no `rig` login loop from inside), and it cannot mint tokens. The
owner's bag is not copied into it: sessions it creates get the owner's bag the
way an owner-created session does (`creation_bag` resolves through
`delegateOf`).

## 5. Thread sessions work on the home's worktree

T3 puts worktrees under `$HOME/.t3/worktrees/…` (`DEFAULT_SERVER_HOME` is
hard-coded to `$HOME/.t3`), so a thread's ACP `cwd` is a path inside the home
session's `/home/agent`. `session/new` gains a **home mapping** before the
existing cwd checks:

- When the caller is a home token of session `H` (or `H`'s owner) and `cwd`
  lies inside `H`'s guest home (`/home/agent/<rel>`, `<rel>` not empty), the
  workdir becomes `Host { path: $RIG_DATA_DIR/sessions/<H>/home/<rel> }` and the
  guest workdir stays `cwd`.
- The path is canonicalized and must stay under `H`'s home (no symlink or `..`
  escape) and must exist.
- `guest_workdir_error` allows a guest path inside `/home/agent` for a mapped
  workdir only, and only when its first component under `/home/agent` is not
  an entry of the new session's materialized home (so `.config`, `.claude`, the
  harness's own files are never shadowed). `.t3` and any user directory pass.

## 6. `host` workdirs need authority

Today any token with `session:create` may ask for `Host { path }` at any path,
which binds anything in the pod (the whole `/data`) into its session. From now
on a `Host` workdir is accepted only for the administrative token, or when it
comes from the home mapping (section 5). Everyone else gets "a host workdir
needs the administrative token; use persistent:NAME or clone:URL". `rig acp`
against a remote runtime already sends `persistent:t3-…`, and boxes use the
administrative token or a mapping, so no current client breaks.

## 7. One T3 server cache for the runner, pulled only when needed

The release archive unpacks to about 520 MB, and production storage is 20 GiB
and cannot grow, so the runner keeps one copy per T3 version:

- Cache: `$RIG_DATA_DIR/cache/t3/<version>/` holding the unpacked archive and
  `.install-complete` (the launcher's own marker). Only the runtime writes it.
- Fill: when an exec channel into a `t3-env` session receives the launcher's
  runner script on stdin, the server reads its `T3_ARCHIVE_VERSION=…` line
  (first 64 KiB, the launcher's own placeholder format). For a version the
  cache lacks, the runtime downloads `SHA256SUMS` and
  `t3-<version>-<platform>.tar.gz` from the release base URL the script names
  (`T3_RELEASE_BASE_URL`, GitHub releases by default, allow-listed), checks the
  archive's hash, unpacks it, writes `.install-complete`, and renames it into
  place, holding the channel meanwhile (the launcher allows 900 s for archive
  launches). One fill per version runs at a time; others wait for it.
- Use: each bwrap entry of a `t3-env` session read-only binds every complete
  cache entry at `/home/agent/.t3/runtime/versions/<version>`. The launcher's
  `t3_runtime_ready` sees the binary and the marker and skips its download.
- Fallback: a script without a recognizable version, a failed fill or a base
  URL off the allow-list leaves the launcher to download into the session's own
  home as it does elsewhere; the session still works, it only costs that
  holder the space.
- GC: a cache version that no running `t3-env` process maps and that is older
  than the newest two is removed by the GC pass.

## 8. The `t3-env` agent

`agents/t3-env` (published like every agent) composes `base`, `shell`,
`unix-tools`, `git`, plus:

- `procps` (the launcher's `ps`), `coreutils` (`sha256sum`, `nohup`),
- `rig` from this flake (T3's provider command),
- an FHS loader: `/lib64/ld-linux-x86-64.so.2` (`/lib/ld-linux-aarch64.so.1`
  on arm64) is nix-ld, with `NIX_LD` and `NIX_LD_LIBRARY_PATH` covering what
  the archive's `t3` needs (`libstdc++`, `libgcc_s`, `libatomic`, glibc).
  `modules/agent/session-root.nix` links `/lib64` when a package provides it.
- `lifecycle` as in section 3, and T3's provider seeded into
  `~/.t3/userdata/settings.json` on first start (`providerInstances.rig`:
  `commandPath` = the layer's `rig`, `commandArgs = ["acp"]`), with the same
  guard as `rigbox::t3_settings`.

The hosted runner's catalog (`[acp] agents` in `RIG_USER_CONFIG`) lists the
agents T3's model picker offers and leaves `t3-env` out; the SSH login resolves
`t3-env` by name, not through the picker.

## 9. Reaching port 22

Agentix has one IPv4 address and its own sshd on port 22; SSH has no SNI, so
both cannot share it. The host's sshd moves to port 2200 (nix-configs:
`services.openssh.ports`, firewall, `deploy/hosts.nix`, the discworld SSH
config), and port 22 goes to the runtime:

- The pod runs the SSH server with `RIG_SSH_LISTEN=0.0.0.0:2222` and
  `RIG_SSH_PUBLIC=ssh.slopkit.dev:22`, so `/.well-known/rig` advertises it and
  `rig runner add` binds the holder's key.
- A ClusterIP Service selects the runtime pod's port 2222. k3s Traefik gets an
  `ssh` entrypoint on `:22` and an `IngressRouteTCP` (`HostSNI(*)`) to that
  Service, both in nix-configs' agentix kubenix (Push routes HTTP only).
- DNS: `ssh.slopkit.dev` A/AAAA to agentix, not proxied by Cloudflare.

The switch keeps both sshd ports open until a login on 2200 is verified, then
frees 22.

## Holder setup

```
rig runner add slopkit https://rig-runtime.slopkit.dev   # binds ~/.ssh/id_ed25519.pub to the token
```

```
# ~/.ssh/config
Host slopkit-t3
  HostName ssh.slopkit.dev
  User t3
```

T3 desktop → Add environment → SSH → `slopkit-t3`.

## Tests

- Unit: home-session naming and creation per token; a second token gets its own
  home; `t3` refused for a session-bound token and outside the `agents` claim.
- Unit: forward refused to a loopback port another session listens on, allowed
  to one the addressed session listens on.
- Unit: home mapping (inside, escape by `..` and symlink, harness entry
  shadowing, non-owner token), `Host` workdir refused without authority.
- Unit: launcher-script version parsing against the script T3 0.1.18 sends;
  cache fill with a stub release server (hash mismatch refused, concurrent fill
  waits).
- VM (`checks.x86_64-linux.rig-box` style): OpenSSH client drives the launcher
  shape as user `t3` against two tokens, asserts separate homes, a T3 server
  from the cache, a thread session whose workdir is the home's worktree.

## Out of scope

- Network namespaces per session (forward filtering is the stopgap).
- Previews: T3's headless Chromium inside `t3-env`.
- T3 Connect and the web or mobile clients for the hosted environment.
