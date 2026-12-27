# Design: a T3 home shows its owner's rig sessions, and T3 leaves the core

**Status:** Draft, decisions agreed with the user on 2026-12-27; nothing is built
**Date:** 2026-12-27
**Related:** [hosted T3 environment](./2026-12-23-hosted-t3-environment-design.md), [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [rig box](./2026-12-19-rig-box-design.md), [T3 session lifecycle](./2026-12-19-t3-session-lifecycle-design.md), [session isolation](../../architecture/session-isolation.md)

## Goal

The holder of a runner token connects the regular T3 Code desktop to the hosted
runtime over SSH and finds every rig session they own as a T3 thread, whoever
started it. Agency role sessions are the main case. The threads update live, take
messages, and show files, diffs and merge requests.

Two constraints:

- **Rig does not know T3.** T3 support is a layer on general extension points.
  A runner without the layer has no T3 behaviour, and Agency works the same with
  T3 absent or down.
- **The desktop stays the official T3 build.** Only the server on the runtime
  differs, and it is the official release changed in memory at start.

## Decisions

| Topic | Decision |
|---|---|
| Sessions shown | Those of the home's owner, in every state. The administrator's home shows their own tenants only (below), never a hosted tenant's |
| Access | Automatic for every home, with a limited token. No switch and no approval |
| Grouping | One T3 project per repository. Sessions without one go to T3's built-in "No project" |
| Files | Editable, in the session's live workdir |
| A message during a turn | Queued. Stop cancels the running turn |
| Archive | Hides the T3 thread only. It is not rig's `archived` state (section 1) |
| Delete | Also deletes the rig session |
| Session recycled by rig | The thread is settled and keeps its history |
| Notifications | Every finished turn, T3's default |
| Merge requests | The holder's own GitLab or GitHub login, entered in the home |
| `human::question` answered in T3 | The role records the answer on the merge request and clears the label |
| Patch does not fit a T3 version | The last working version runs |
| T3 server | Always on; stops after 48 hours without a connected client |
| Rollout | Every home at once, after an independent security review and a two-tenant test. No separate user approval |
| `rig box setup` | Sets up the runtime only. `--with t3-env` runs the steps the layer ships |
| Live view proves infeasible | Stop and rethink. No source fork, no release without it |

## What happens today

From the code of rig 0.5.80 and T3 `main` on 2026-12-27.

1. **T3 stops sessions it lets go of.** T3 sends `session/close` whenever it
   releases a provider session: after an import has read the history, and after
   2 minutes idle (`DEFAULT_IDLE_TIMEOUT_MS` in `ProviderSessionManager.ts`).
   Rig answers with `registry.stop` (`acp_transport.rs`, `CloseSessionRequest`),
   which ends the processes even during someone else's turn. `rig acp --session`
   has the same problem.
2. **T3 does not show turns it did not start.** Rig relays them after
   `session/load` (`relay_session_updates`). T3's ACP adapter keeps updates that
   arrive outside a turn for a few agents only (`enablePostSettleContinuation`),
   and only once the thread has had a turn of its own.
3. **Import is manual and per folder.** T3 lists `session/list` in its provider
   settings, filtered by the project's folder. Agency sessions all work in
   `/home/agent/workdir`, so none match.
4. **The administrator's home reaches only sessions it created**
   (`Token::reaches_session`).
5. **T3 is in the core.** `rig-runtime-core/src/t3/`, `rig-runtime/src/t3_home.rs`,
   the reserved SSH user `t3`, `is_t3_env` checks in the SSH server, the
   WebSockets and the workdir authority, and T3 cache handling in GC. In the CLI:
   `rigbox/t3_settings.rs`, `rigbox/t3_token.rs` and `commands/rigbox.rs`.

## Design

### 1. Detach instead of stop

`session/close` stops a session only when it was created over ACP by the token
that closes it. For any other session it ends this connection's relay and
answers success. Creation over ACP is recorded on the session; a record without
the field counts as not created over ACP.

T3's Stop button is `session/cancel` and keeps working. `session/cancel` also
drops queued prompts, so an implementation must check whether it would drop
another client's, and drop only the caller's if so.

**Archive means two things.** In rig, `archived` is a power state the reaper sets
on its own: an idle session's processes are parked after 15 minutes, a message
wakes it, and its files are recycled about 23 hours later. No command sets it. In
T3, archiving is the user putting a thread away: it takes no more messages. So
neither side sets the other:

- A session rig archives stays a normal, active thread that wakes on a message.
- Archiving a thread leaves the session alone, and later turns do not bring the
  thread back. T3 cancels a busy thread's work when it is archived
  (`Orchestrator.ts`), so for these threads that cancel must not reach the
  session, while the one from Stop must. The prototype has to show how the two
  are told apart.
- Rig's `recycled` state is what settles the thread, because the files are gone.

### 2. Extension points

An agent or layer declares these in Nix and they reach `runtime.json`. Because
images are public, a declaration takes effect only for agents the runner's config
allows. The hosted runner allows `t3-env`.

| Point | Meaning | Replaces |
|---|---|---|
| Login name | An SSH user that opens this agent's home for the caller's token | The reserved `t3` user |
| Personal home | One persistent session per token owner | `home_name`, `home_owner`, `is_t3_env` |
| Runtime access | The session gets a runtime URL and a limited token | `t3_home::runtime_env` |
| Home workspace | Sessions of the same owner may work inside this home's tree | `is_home` checks in `workdir_authority.rs` |
| Session view | The owner's other sessions' workdirs appear in this home | New |
| Supervised service | A home service that restarts with the runtime and stops when unused | New |
| Artifact cache | The layer names download sources with checksums. A session asks for a version, the runtime fetches it once and binds it read-only | `t3/cache.rs` |

**No new kind of layer.** A separate "server extension" would be code that runs
as the runtime, outside the sandbox, for every tenant. Nothing here needs that.
Each point is a declaration the core carries out, as `triggerProvider` already is
for webhooks, and the layer's own code runs inside the home session. A new kind is
worth its own ADR once something must run code in the runtime.

Today the core reads T3's launch script to learn the version. That moves into the
session: the layer's login profile, which T3's launcher already runs through,
finds the version and asks for the artifact. The runtime keeps its cache rules:
allow-listed sources, checked hashes, no hard links or set-id bits, and no
session ever writes to the cache.

**Before any session exists.** No layer code runs without a session, so the core
has to know what to start. The runner's config maps a login name to an agent
(`t3` to `t3-env`; today `RIG_T3_AGENT` and constants in the core do this). The
runtime reads the agent's declarations from its image without starting it. Then:

1. A login with that name authenticates against the core's SSH server.
2. The core finds the caller's home, or creates it with that agent and the rules
   of any session create.
3. It runs the client's command inside the home. For T3 that is the launcher
   script, which starts the T3 server.

A supervised service starts without a login: at boot, the core resumes each home
used in the last 48 hours and starts its declared service. A holder who never
logged in has no home and no T3 server. Other sessions never depend on a home.

This step changes no behaviour. Home names (`t3-<hash>`), existing homes and the
SSH user `t3` keep working.

### 3. Who owns which session

The home token gains a reach by tenant, using the tenants rig already derives
(`session_origin::session_tenants`):

- A tenant token's home reaches that token's sessions, as today.
- The administrator's home reaches the tenants the runner config lists for it.
  On the hosted runner: `operator`, `label:agency`, and the triggers of the
  operator's own agents. Hosted tenants are not in the list and cannot be
  reached. No list means today's behaviour. The names live in the deployment's
  config, never in rig's code.

Within its reach the token may list, read, prompt, cancel, edit files and delete.
It cannot mint tokens, read stored secrets or publish. Two sessions are always
excluded: T3 homes, and the sessions T3 threads already run on.

`manages` tokens stay as they are: they never enter a session.

Listing gets an explicit "any folder" request. The default for `session/list`
with a `cwd` does not change. Listing and reading must not resume a stopped
session: a new read-only follow replays the transcript and streams updates, and
only a prompt resumes. Without it, showing every state would start every stopped
session.

### 4. Files of other sessions

The runtime mounts each reachable session's workdir at
`~/sessions/<session name>` in the home, with ownership translated so that the
home's user and the session's user each see their own uid. Agency does not change
and sessions keep separate users.

The home's processes have their mount namespace from the start, so a new session
must appear without restarting them. The intended mechanism is a runtime-owned
directory with mount propagation into the home, and idmapped mounts below it.
Both need proof on the hosted node's kernel and filesystem.

If it fails, the alternative is creating Agency sessions inside the home's
workdir. That shares one user between a role and the home and changes Agency, so
it goes back to the user first.

Mounts go away with the session. A path swapped for a link by either side must
not escape, as with the home mapping (`openat2`, `RESOLVE_BENEATH`).

### 5. The T3 layer

Everything below lives in `layers/t3-env`.

**Preload.** T3's release is a Node single executable that honours
`NODE_OPTIONS`. A preload script sees each embedded chunk through `node:sea`
before it runs and may replace its source. This was verified on 2026-12-27 with
`0.1.19-nightly.20261227.6872`: a preload changed the version `t3 --version`
prints, with the file on disk unchanged. The script removes itself from
`NODE_OPTIONS` so that no program T3 starts inherits it.

Patches anchor on text that survives minification (messages, property names,
kept function names), must match exactly once, and apply all or nothing.

**Live turns** are the one patch known to be needed. T3 must show a turn another
client started, on a thread that may never have had a turn of its own, and keep
following after its idle timeout.

**Helper.** A process in the home that follows the owner's sessions and drives
T3's own API:

- finds the repository from the session's git remote and creates its T3 project
- imports the session as a thread whose folder is its mount
- fills in turns missed while T3 was down, without duplicates
- settles the thread when the session is recycled
- deletes the rig session when the thread is deleted

T3's import call always binds a thread to the project folder. Setting the
session's folder needs a second call or a second patch; the prototype decides.

**Versions.** The launcher runs the version the desktop asks for. When the patch
does not fit it, the layer serves the last version that passed under the requested
one. An unpatched newer server must never open the home's database, or the older
one may refuse it. The home says which version runs and why.

**Logins.** The layer adds `glab` and `gh`. The holder signs in once per host.

### 6. Agency

One prompt addition: a role that receives a human's answer in its session, while
its merge request carries `human::question`, records the answer in a note, clears
the label and continues. Nothing else in Agency refers to T3 or to this feature.

### 7. Rig box

`rig box setup` and `services.rig-box` set up the runtime. An add-on ships its own
steps in the same shape: check, ask, apply. `--with t3-env` runs the T3 ones. These
run on the user's own machine as that user, never on a hosted runner.
Existing boxes keep working, and a rerun of setup on one keeps its T3.

## Order

1. **Detach fix** (section 1), released on its own.
2. **Throwaway prototype** of the live view on a local rig, not merged. It passes
   when, on at least three nightlies:
   - a turn started outside T3 appears while it runs, on a freshly imported thread
   - it still does after T3's idle timeout
   - turns missed during a T3 restart appear once, in order
   - a message from T3 during such a turn is queued and answered
   - Stop ends such a turn, and archiving the thread does not

   **If it fails, stop and return to the user.**
3. **Extension points** (section 2) and the box split (section 7), with no change
   in behaviour. An ADR records them and amends the T3 box ADR.
4. **Reach and session view** (sections 3 and 4), starting with the mount proof.
5. **Layer**: preload, helper, version fallback, logins; and the Agency prompt.
6. **Security review and two-tenant test**, then deploy for every home.
7. **Daily check** of the newest nightly in CI. A failure opens an issue that
   Agency picks up.
8. **Upstream**: once it runs well, draft the live-view change for the T3 project.
   The user approves the text before it is posted.

## Tests

- Close from a client that did not create the session leaves its turn running;
  close from the creator still stops it.
- A declaration from an agent the runner does not allow has no effect.
- Two tenants and the administrator: each home lists, reads, prompts, mounts and
  deletes its own sessions only. Checked over HTTP, WebSocket, ACP, SSH and the
  mounts.
- Listing and following a stopped session starts nothing.
- A session created and one deleted while the home runs appear in and leave
  `~/sessions` without a restart.
- Files written from either side have the right owner on the other.
- A patch that matches zero or two places leaves the last working version running.
- A runner without the layer has no `t3` login.

Mounts, users and network are tested on a review app on the hosted node: only a
real-root runtime shows those faults.

## Accepted risks

- **The home token is always there.** Anything running in a home can read, prompt,
  edit and delete all its owner's sessions.
- **Edits can collide.** The holder and a role write to the same files.
- **Upkeep follows T3.** T3 releases several nightlies a day, and the two adapter
  files behind the live view had 27 commits between 0.1.17 and 0.1.18.
- **Memory.** One T3 server measured about 560 MB on a workstation; the hosted
  node had about 15 GB free.

## Open questions

- Can the login profile learn the requested version before the launcher looks for
  it? If not, the core keeps a small generic way to pass it.
- Do T3's checkpoints write refs into a role's repository, and do they disturb
  Agency's git work? If so they are off for these threads.
- Does T3 let an idle, always-on server be told apart from a used one, for the
  48-hour rule?
- What does Agency do when a session it expects was deleted from T3?

## Out of scope

- Changes to the T3 desktop, web or mobile apps.
- Showing hosted tenants' sessions to the administrator.
- Previews inside the home.
