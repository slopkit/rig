# Design: a T3 home shows its owner's rig sessions, and T3 leaves the core

**Status:** Agreed with the user on 2026-12-27. Built, with the daily check. Open: the proposal to T3 (Order, 8)
**Date:** 2026-12-27
**Related:** [hosted T3 environment](./2026-12-23-hosted-t3-environment-design.md), [ADR: personal homes](../../adr/2026-12-27-personal-homes-adr.md), [ADR: T3 Code box](../../adr/2026-12-19-t3-code-box-adr.md), [rig box](./2026-12-19-rig-box-design.md), [T3 session lifecycle](./2026-12-19-t3-session-lifecycle-design.md), [session isolation](../../architecture/session-isolation.md)

## Goal

The holder of a runner token connects the regular T3 Code desktop to the hosted
runtime over SSH and finds every rig session they own as a T3 thread, whoever
started it. Agency role sessions are the main case. The threads update live, take
messages, and show files, diffs and merge requests.

Two constraints:

- **Rig does not know T3.** T3 support is a layer on general extension points.
  A runner without the layer has no T3 behaviour, and Agency works the same with
  T3 absent or down.
- **T3 stays the official build**, on the desktop and on the runtime. The first
  plan changed the server in memory at start; the prototype showed that nothing
  in T3 has to change.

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
| `human::question` answered in T3 | Agency does not change. The holder also replies on the merge request, or removes the label |
| A T3 version breaks the view | The home runs it anyway and says the view is off; chats started in T3 keep working |
| T3 server | Always on; stops after 48 hours without a connected client |
| Rollout | Every home at once, after an independent security review and a two-tenant test. No separate user approval |
| `rig box setup` | Sets up the runtime only. `--with t3-env` runs the steps the layer ships |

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

T3's Stop button is `session/cancel`, which stops only what its own connection
asked for. Stopping a turn someone else started is a separate request,
`_rig/cancel_turn`.

**Archive means two things.** In rig, `archived` is a power state the reaper sets
on its own: an idle session's processes are parked after 15 minutes, a message
wakes it, and its files are recycled about 23 hours later. No command sets it. In
T3, archiving is the user putting a thread away: it takes no more messages. So
neither side sets the other:

- A session rig archives stays a normal, active thread that wakes on a message.
  The runtime's session list leaves archived and recycled sessions out unless asked
  (`include=all`), so the helper asks.
- Archiving a thread leaves the session alone, and later turns do not bring the
  thread back. T3 cancels a busy thread's work when it is archived
  (`Orchestrator.ts`), so for these threads that cancel must not reach the
  session, while the one from Stop must. The adapter (section 5) waits two seconds
  after a cancel and drops it when the thread turned out to be archived.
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

The core used to read T3's launch script to learn the version. That moved into the
session. The launcher asks a `t3` on `PATH` for its version before it looks for a
release, so the layer ships a `t3` that reads the wanted version from the script
calling it, asks the runtime for the artifact, links it where the launcher looks,
and fails. A login profile cannot do this: it runs before the script is read. The
runtime keeps its cache rules: sources from the image, checked hashes, no hard
links or set-id bits, and no session ever writes to the cache. A home sees the
whole directory of a source, so a version fetched later appears in processes that
already run.

**Updates.** A home used to keep the layers of the day it was created. A login now
starts it over in place on the agent's current image when nothing runs in it: files,
workdir, name and tokens stay. The boot-time start of a supervised service does the
same.

**Before any session exists.** No layer code runs without a session, so the core
has to know what to start. The runner's config maps a login name to an agent
(`RIG_HOME_LOGINS="t3=t3-env"`). The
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
session: `session/load` with `_meta.rig.resume: false` replays the transcript and
streams updates, and only a prompt resumes. Without it, showing every state would
start every stopped session.

### 4. Files of other sessions

The runtime mounts each reachable session's workdir at
`~/sessions/<session name>` in the home, with ownership translated so that the
home's user and the session's user each see their own uid. Agency does not change
and sessions keep separate users.

The home's processes have their mount namespace from the start, so a new session
must appear without restarting them. The runtime owns a shared directory that
propagates into the home, with one idmapped mount per session below it
([session isolation](../../architecture/session-isolation.md)). The VM check `homes`
covers it on ext4.

Mounts go away with the session. A path swapped for a link by either side must
not escape, as with the home mapping (`openat2`, `RESOLVE_BENEATH`).

### 5. The T3 layer

Everything below lives in `layers/t3-env`.

**Live turns.** For an agent that speaks ACP v1, as `rig acp` does, T3 shows only
turns that T3 itself started, so the layer lets T3 start them. (T3 opens a turn by
itself for an ACP v2 agent, but only after it sent one in the same process, so an
imported thread would still not follow its session.) Two processes do that:

- The **helper** follows the owner's sessions (`_rig/follow_turns`) and drives T3's
  own WebSocket API. When a turn starts that T3 did not ask for, it sends that
  turn's prompt to the thread as a message, queued after whatever runs there.
- The **adapter** is the command T3 runs as its "Rig" provider, around `rig acp`.
  When the prompt it gets is one the helper announced, it does not send it to the
  session. It replays what that turn produced so far, streams the rest, and answers
  when the turn ends (`_rig/turn`).

The external prompt therefore shows as a user message, and the turn has everything
a T3 turn has: a running state, Stop, a checkpoint, a notification.

The prototype ran this against unchanged T3 servers with a scripted agent and
passed every criterion under Order. What it settled:

- **Which turns are new.** The adapter names its own turns (`_meta.rig.turnId`) and
  both processes record every turn T3 has shown. The helper compares a session's
  transcript with that record, so a turn missed while T3 was down is sent later,
  once and in order.
- **A message during such a turn.** Whether T3 queues or steers, the adapter lets
  the running turn go on, and rig runs the message after it.
- **A T3 restart** makes T3 send "Continue where you left off". When the turn it cut
  is one the session kept running, the adapter reattaches to it after the updates T3
  already has. The helper waits for that before it sends anything.
- **The idle timeout** no longer matters. T3 releases the session, and the next
  announced message opens it again.
- **The session's folder** is set by a second call after the import
  (`thread.metadata.update` with `worktreePath`).

What building it added:

- **Settings stay the session's.** T3 would switch an imported session to its own
  default model. The adapter tells T3 of no settings for such a session and refuses
  changes; the helper sets the agent's name as the thread's label.
- **T3's MCP server is left out.** T3 sends its own tools with a token on load; the
  session could not start them and the token is not for it.
- **So are T3's instructions.** T3 wraps the first prompt of a thread, and later ones
  when something changed, in a text about its own tools. The adapter passes on what
  the holder typed. Plan mode is nothing but a part of that text, so that part goes
  along, and so does the one that ends it.
- **Deleting a project is not deleting sessions.** T3 removes a project's threads one
  by one. The helper deletes a session only when its project is still there and
  nothing went from it for 30 seconds. In every doubt (a removal reported twice, the
  connection gone, an unknown project) the session stays and is hidden from T3. A thread
  that went while the helper was not running deletes nothing. T3 before 0.1.19 does
  not tell a deleted thread from an archived one, so there the session stays too.
- **Projects** are clones in `~/projects/<host>/<path>`. A remote is text the session
  wrote: only a checked host and path are taken from it. Without access to the
  repository the folder is an empty repository with that remote.

The helper also:

- finds the repository from the session's git remote and creates its T3 project
- imports the session as a thread (`server.importAcpRegistrySession`)
- settles the thread when the session is recycled
- deletes the rig session when the thread is deleted

**Versions.** The launcher runs the version the desktop asks for, unchanged. The
API calls and the one T3 text the adapter knows ("Continue where you left off") may
change between nightlies. When a call the view needs is refused, the helper stops,
says so in the home, and leaves T3 working as it does today. The daily check runs
`layers/t3-env/e2e/view.mjs`, which grew from the prototype's suite, against the newest
nightly.

**Logins.** The layer adds `glab` and `gh`. The holder signs in once per host.

**Other sessions' repositories are hostile.** A repository names programs that git
runs (hooks, `core.fsmonitor`, filters, `diff.external`), and in the home its files
look like the holder's. So:

- `git` in `~/sessions` runs in a sandbox of its own: that session's folder, the store
  and the `/tmp` folders T3 names, with no network, home or token. `push`, `fetch`,
  `pull`, `clone` and `ls-remote` are refused; the session does those.
- `glab` and `gh` run in an empty stand-in repository with the checked branch and
  remotes, because glab reads a config file inside `.git` that says where a login is
  sent.

**The server between logins.** After a restart of the runtime the helper starts T3's
last server again from the launcher's records, under the launcher's lock.

### 6. Agency

Nothing in Agency changes, and nothing in it refers to T3. An answer to a
`human::question` given in the session does not reach the merge request: the holder
replies there too, or removes the label. A tool that lets the role record the answer
was built and rejected (slopkit/agency!416), because only its instructions would keep
a role from recording an answer nobody gave and so opening its own merge.

### 7. Rig box

`rig box setup` and `services.rig-box` set up the runtime. An add-on ships its own
steps in the same shape: check, ask, apply. `--with t3-env` runs the T3 ones. These
run on the user's own machine as that user, never on a hosted runner. They live in
the layer's directory and are compiled into `rig`: code from an image never runs
outside a sandbox ([add-ons](./2026-12-19-rig-box-design.md#add-ons)).
Existing boxes keep working, and a rerun of setup on one keeps its T3.

## Order

1. **Detach fix** (section 1), released on its own.
2. **Throwaway prototype** of the live view on a local rig, not merged. It passed
   on 0.1.18-nightly.20261223.6656, 0.1.19-nightly.20261227.6859 and
   0.1.19-nightly.20261227.6872:
   - a turn started outside T3 appears while it runs, on a freshly imported thread
   - it still does after T3's idle timeout
   - turns missed during a T3 restart appear once, in order
   - a message from T3 during such a turn is queued and answered
   - Stop ends such a turn, and archiving the thread does not
3. **Extension points** (section 2) and the box split (section 7), with no change
   in behaviour. An ADR records them and amends the T3 box ADR.
4. **Reach and session view** (sections 3 and 4), starting with the mount proof.
5. **Layer**: adapter, helper, logins.
6. **Security review and two-tenant test**, then deploy for every home.
7. **Daily check** of the newest nightly in CI. A failure opens an issue, and a task
   merge request for it, because Agency starts on merge requests and not on issues.
8. **Upstream**: once it runs well, draft a proposal for the T3 project: show turns
   another client started, and let a client name a message's sender. The user
   approves the text before it is posted.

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
- A T3 server that refuses a call the helper needs still runs chats started in T3.
- A runner without the layer has no `t3` login.

Mounts, users and network are tested on a review app on the hosted node: only a
real-root runtime shows those faults.

## Accepted risks

- **The home token is always there.** Anything running in a home can read, prompt,
  edit and delete all its owner's sessions.
- **Edits can collide.** The holder and a role write to the same files.
- **Upkeep follows T3.** T3 releases several nightlies a day, and its WebSocket API
  is not a stable one.
- **A foreign prompt looks like the holder's.** T3 has no way for a client to send a
  message in someone else's name.
- **Memory.** One T3 server measured about 560 MB on a workstation; the hosted
  node had about 15 GB free.

- **T3's checkpoints write to a role's repository.** Refs below `refs/t3/` and their
  objects. A role pushes branches by name, so they stay local.

## Answered while building

- An idle server is told from a used one by its SSH connections: the desktop keeps
  one open while it is connected.
- A role's session deleted from T3 is gone for Agency as well. The next event on its
  merge request creates a new one, which starts without the old conversation.

## Out of scope

- Changes to the T3 desktop, web or mobile apps.
- Showing hosted tenants' sessions to the administrator.
- Previews inside the home.
