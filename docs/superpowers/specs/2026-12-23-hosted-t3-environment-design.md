# Design: the hosted runtime as a T3 Code environment

**Status:** Draft
**Date:** 2026-12-23
**Related:** [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md) (amended by this design), [rig box](./2026-12-19-rig-box-design.md), [agents as models](./2026-12-19-acp-agents-as-models-design.md), [editor ACP proxy](./2026-10-31-editor-acp-proxy-design.md)

**Amended 2026-12-27:** the T3-specific parts of the runtime (the reserved user, the token, the home mapping, the release cache in section 3) became [personal homes](../../adr/2026-12-27-personal-homes-adr.md), which the `t3-env` layer declares. Behaviour for a holder is the same.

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
holds a listening socket on that port. The runtime takes the `/proc/net/tcp{,6}`
LISTEN rows that accept the destination (bound to it or to its family's
wildcard; `::` counts for IPv4 too), finds the processes holding each socket
inode in `/proc/<pid>/fd`, and requires every such socket to have a holder in
the session (`rig-runtime/src/session_listeners.rs`). A process is in the
session when its `/home/agent` mount (`/proc/<pid>/mountinfo`) is the
session's home, `…/sessions/<id>/home`. The process tree would not do: the
launcher's `nohup … serve &` outlives its exec shell and is reparented away
from it. Anything else is refused and logged as "port <n> is not served by
this session"; the client sees russh's fixed "administratively prohibited",
because a declining handler cannot pick the reason. The administrative token
keeps today's rule.

As built, a forward as user `t3` composes with section 1: the server resolves
the caller's home (`ssh_server::target`, the same name exec and shell use)
and filters on that session, so holder 2 forwarding to holder 1's T3 port is
refused even though both servers share the loopback.

Since rig 0.5.41 a root runtime (the hosted pod) gives every session a
network namespace of its own and connects a forward inside it
(`session_net::connect`), so a session's loopback is its own and the forward
cannot reach another holder's server at all. The listener filter above now
applies only where sessions still share the runtime's network: a runtime that
is not root (`ssh_server::Forward::Session { served_only }`).

## 3. A persistent home

`t3-env` declares `lifecycle.persistentHome = true` (new agent option, read
with the other `lifecycle` keys):

- Recycle never removes the home of such a session; `renew_recycled` keeps it.
  The rest of recycle (processes, nix overlay) still runs.
- `t3-env` sets `idleTimeoutMs = 0` and `recycleAfterMs = 0` (0 = never):
  T3's server runs between logins, and a stop would kill it.
- `recover()` after a pod restart relaunches the session as usual; T3's server
  starts again at the next launch, which the launcher does on its own.

As built, `0` is skipped in the reaper's `due_actions`, and the Nix options
are `ints.unsigned` plus `lifecycle.persistentHome` (bool), carried into
`runtime.json`.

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

As built (`rig-runtime/src/t3_home.rs`, `TokenBags::mint_delegate`): the
token is kept sealed on the home's record (`homeTokenSealed`, `homeTokenJti`)
and re-minted when it stops validating (the old one is revoked); a JWT owner
is its parent, so revoking the owner revokes it, and an opaque owner is
checked at `validate`. `ws::may_enter` refuses it on its own home
(`t3::is_own_home_token`), and deleting the home revokes it. The
administrative owner lends its home token nothing of the runner: such a
token reaches and owns only the sessions it creates, under its own `jti`, so
they are never the operator's tenant.

Such a thread therefore has no model key unless the runner's
`RIG_AGENT_RUNTIME_SECRETS` names the home token: `jwt:<homeTokenJti>|<repo>=NAMES`
(its label holds spaces, so a `label:` key cannot). The hosted runtime grants
the administrator's home `DEEPSEEK_API_KEY` this way and nothing else. A home
owned by a JWT needs no line: its threads get that token's bag.

On a root runtime the home has a network of its own, and the pod's
`127.0.0.1:<runtime port>` is not reachable from it. There `RIG_RUNTIME_URL`
is a loopback port inside the home's network namespace that the runtime
listens on itself (`t3_home::session_url`, `session_net::listen_in`: a thread
enters the namespace, binds, and ends). It is the runtime's port number when
the home has not taken it, else any free one; the whole router serves it, so
every route still asks for a token. The listener goes once that namespace is
not the holder's any more, and the next entry makes one in the new one.

## 5. Thread sessions work on the home's worktree

T3 puts worktrees under `$HOME/.t3/worktrees/…` (`DEFAULT_SERVER_HOME` is
hard-coded to `$HOME/.t3`), so a thread's ACP `cwd` is a path inside the home
session's `/home/agent`. `session/new` gains a **home mapping** before the
existing cwd checks:

- When the caller is a home token of session `H` (or `H`'s owner, where a
  home token delegating to that owner counts as the owner:
  `t3::owns_home(token, H)`, which compares `Token::owner_id()` with
  `t3::home_owner(H)`) and `cwd`
  lies inside `H`'s guest home (`/home/agent/<rel>`, `<rel>` not empty), the
  workdir becomes `Host { path: $RIG_DATA_DIR/sessions/<H>/home/<rel> }` and the
  guest workdir stays `cwd`.
- The path is canonicalized and must stay under `H`'s home (no symlink or `..`
  escape) and must exist.
- `guest_workdir_error` allows a guest path inside `/home/agent` for a mapped
  workdir only, and only when its first component under `/home/agent` is not
  an entry of the new session's materialized home (so `.config`, `.claude`, the
  harness's own files are never shadowed). `.t3` and any user directory pass.

As built (`rig-runtime/src/workdir_authority.rs`):

- The mapping applies when `session/new` carries no `_meta.rig.workdir` (an
  explicit workdir keeps its meaning) and the caller is a token bound to no
  session. `home_mapping(token, registry, cwd) -> Result<Option<MappedWorkdir>,
  String>` answers `Ok(None)` when no mapping applies (the usual cwd rules
  decide) and an error when one applies and the path is unusable. `H` is
  `home_of(token, registry)`: the one live `t3-env` session the token reaches
  (`Token::reaches_session`); none means no mapping, several are refused as
  ambiguous. A home token (`delegateOf` set) maps into its own home first
  (`t3::is_own_home_token`); any other token's candidates are the homes it
  owns (`t3::owns_home`), so a caller that merely reaches someone else's home
  gets no mapping.
- "Mapped" is not stored: a guest path inside `/home/agent` is legal exactly
  when the host workdir is the same `<rel>` inside another session's home
  under the same `sessions/` directory (`bwrap::home_workdir_error`). That
  check is lexical: `H`'s processes change its tree at will, so the runtime
  never resolves the path. `home_mapping` and every bwrap entry open it by
  descriptor beneath the sessions directory with no link followed
  (`beneath::Root::open_dir`), which is the existence and no-symlink check. The materialized-home
  check runs once, when the session's home is prepared.
- `~/workdir` in `H` is a mount of `H`'s persistent workdir, so
  `/home/agent/workdir/<rel>` maps to `$RIG_DATA_DIR/workdirs/<name>/<rel>`,
  opened the same way beneath `workdirs/`, and `/home/agent/workdir` itself to
  `workdirs/<name>` in the default layout. (Until 2026-12-25 both looked in the
  home on disk, where `workdir` is only the empty mount point.)
- bwrap binds the home, then a tmpfs on `/home/agent/<first>`, the remaining
  ancestors inside it, and the worktree on the guest path, so nothing but the
  tmpfs mount point lands in the thread session's home on disk.
- The bind is by descriptor, so `H` cannot swap a component of `<rel>` for a
  symlink between that check and the mount: at each entry the runtime opens
  `<rel>` beneath the sessions directory with `openat2(RESOLVE_BENEATH |
  RESOLVE_NO_SYMLINKS)` (or one `O_NOFOLLOW` component at a time without
  `openat2`; `bwrap::held_dirs::open_mapped`) and passes the result as
  `--bind-fd <n> <guest path>`. Every spawn site of a bwrap argv
  (`session_processes`, `session_services`, `harness_runner`, triggers,
  `ws::spawn_piped`) keeps that fd across exec (`held_dirs::inherit`) and
  closes it after the spawn (`held_dirs::release`); an fd no one spawned is
  closed after 300 s. A spawn that forgets `inherit` fails closed: bwrap cannot
  find `/proc/self/fd/<n>`.
- The PTY entry (`rig shell` with a terminal, `/shell/ws`) runs through
  portable-pty, which closes inherited descriptors, so it refuses an argv with
  `--bind-fd`: a mapped thread session has no interactive terminal. Exec
  without a PTY and the harness work as usual.
- On a root runtime the thread session runs as `H`'s session user:
  `session_ns::owner_key` keys a workdir inside `sessions/<H>/` by
  `sessions/<H>`, so the thread writes `H`'s files as their owner and
  `own_session_files` changes no owner in `H`'s tree.
- The runtime runs nothing on a mapped workdir by path
  (`SessionFs::is_home_mapped`). The file routes read it through
  `session_fs::held_workdir` (`/proc/self/fd/<n>` of a descriptor opened as
  above). Git (`/files` without `root`, `/git/status`, `/git/diff`, ACP's
  `_rig/git_status` and `_rig/file_diff`) runs in a sandbox that binds the
  workdir by path, so it answers 409 or is skipped there; so are the dev-env
  evaluation and overlay export. T3 shows the worktree's files and git state
  itself.

## 6. `host` workdirs need authority

Today any token with `session:create` may ask for `Host { path }` at any path,
which binds anything in the pod (the whole `/data`) into its session. From now
on a `Host` workdir is accepted only for the administrative token, or when it
comes from the home mapping (section 5). Everyone else gets "a host workdir
needs the administrative token; use persistent:NAME or clone:URL". `rig acp`
against a remote runtime already sends `persistent:t3-…`, and boxes use the
administrative token or a mapping, so no current client breaks.

As built, this is rig 0.5.41's rule (`session_ns::host_workdir_refusal`):
on a root runtime only the administrative caller may use a `host` workdir, on
`POST /v1/sessions` (403), ACP `session/new` and a trigger's `workdirHost`. A
runtime that is not root (a box, `rig runtime start`) has one owner who holds
every token and keeps allowing it. The home mapping is the one exception: the
runtime computes that workdir itself and never takes it from the client. The
branch's own `RIG_SHARED_RUNNER=1` switch was dropped when it was ported onto
0.5.41: the shared runner is the root pod, where the rule already holds.

## 7. One T3 server cache for the runner, pulled only when needed

The release archive unpacks to about 520 MB, and production storage is 20 GiB
and cannot grow, so the runner keeps one copy per T3 version:

- Cache: `$RIG_DATA_DIR/cache/t3/<version>/` holding the unpacked archive and
  `.install-complete` (the launcher's own marker). Only the runtime writes it,
  in its own directory, never on a session path. It unpacks as itself, so it
  takes only directories, regular files and symlinks (a hard link could name
  any file of the runtime's filesystem), masks set-id, sticky and group/other
  write bits, keeps no owner, and grants the session user search down to the
  entry (`session_ns::grant_search`): a session reads the cache through a
  read-only bind and cannot change it.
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

As built (`rig-runtime-core/src/t3/cache.rs`): the SSH server reads stdin
ahead only for an exec without a PTY (`peek_stdin`, at most 64 KiB, replayed
unchanged to the shell); the allow-list is `RIG_T3_RELEASE_BASES`
(comma-separated), default `https://github.com/pingdotgg/t3code/releases/download`;
"mapped" is read from `/proc/*/mountinfo`. Verified by hand against
`0.1.18-nightly.20261223.6656`: the first holder's launch downloaded and
unpacked once (517 MB) and took 12 s, the second holder's took 2.4 s with no
download, and `t3 serve` ran from the read-only bind.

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
  guard as `layers/t3-env/box/settings.rs`.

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

As deployed on 2026-12-25, the runtime is on port 2222 for now: Traefik's `ssh`
entry point listens on 2222, the host's sshd keeps 22, and
`RIG_SSH_PUBLIC=ssh.slopkit.dev:2222`. Moving to 22 is the switch above.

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

- Network namespaces per session: rig 0.5.41 added them (section 2).
- Previews: T3's headless Chromium inside `t3-env`.
- T3 Connect and the web or mobile clients for the hosted environment.
