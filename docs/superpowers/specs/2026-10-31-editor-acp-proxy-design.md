# Design: Editor ACP proxy for the rig runtime

**Status:** Accepted
**Date:** 2026-10-31
**Related:** [ACP WebSocket transport](./2026-10-02-acp-websocket-transport-design.md), [OpenCode ACP session service](./2026-09-13-opencode-acp-session-service-design.md), [Flue hooks and session tokens](./2026-10-08-flue-hooks-and-session-tokens-design.md), [ADR: editor ACP proxy](../../adr/2026-10-31-editor-acp-proxy-adr.md), runtime [`AGENTS.md`](../../../AGENTS.md)

## Problem

The runtime already speaks ACP over a WebSocket at `/v1/acp`
(`runtime-rs/crates/rig-runtime/src/acp_transport.rs`). It handles `initialize`,
`session/new`, `session/load` with transcript replay, `session/prompt` with live
`session/update` notifications, and `session/cancel`.

No editor can use it. Every ACP editor launches the agent as a child process and
talks newline-delimited JSON-RPC over its stdin and stdout. The runtime is a
server on a port, and `rig-cli` contains no ACP code at all.

So rig agents cannot be driven from T3 Code, Zed, or any other ACP client. The
session page and the transcript renderer give a browser view, but not an editor
thread with the project in front of it.

## Decision

Add `rig acp`, a subcommand of the existing portable `rig` binary. It is an ACP
agent over stdio that relays JSON-RPC frames to a runtime `/v1/acp` WebSocket.
Local and remote runtimes use the same code path and differ only in endpoint,
TLS trust, and token.

Six supporting decisions:

1. **Relay, do not translate.** Frames cross the proxy unchanged except for request
   id remapping. Only `initialize` is answered locally. Unknown and future ACP
   methods reach the runtime instead of failing in a translation layer.
2. **The agent's paths are the editor's paths.** A session's guest workdir becomes
   the client's absolute `cwd`, so a path the agent prints is a path the editor can
   open.
3. **The runtime owns sessions.** The proxy creates nothing. It forwards
   `session/new` and the runtime does the work.
4. **One token model.** Scopes on one token store, validated in one place, for the
   global bearer, session tokens, login tickets, and the new connect tickets.
5. **Remote files sync with Autobahn**, driven through a `rig` transport shim. No
   SSH server is added anywhere.
6. **The runtime hands work back.** A session page and an agent card render a
   connect button, a one-time ticket, a copyable command, and a `rig://` link.

## Architecture

```
editor  ──stdio ACP──►  rig acp  ──wss /v1/acp──►  runtime session  ──►  harness
                          │
                          └── autobahn (remote only) ⇄ session workdir
```

The editor spawns `rig acp` the way it spawns any other agent. One proxy process
serves every thread in that editor: each `session/new` becomes one runtime
session, and the returned id is the rig session id, which is what makes
`session/load` work when the editor reconnects.

## The proxy

`rig acp` lives in `rig-cli/src/acp/`. Flags: `--agent <name>` (optional since
[agents as ACP models](./2026-12-19-acp-agents-as-models-design.md)), `--runtime
<url|book-name>`, `--session <name>` (pinned mode), `--editor <zed|t3|none>`.

### Relay rules

Stdin and stdout carry JSON-RPC only. Diagnostics go to stderr. Three rules:

- **`initialize` is answered locally.** The proxy replies with protocol v1,
  `loadSession: true`, and `agentInfo` naming rig, the agent, and the version. It
  then opens the runtime WebSocket and performs its own `initialize` there, so the
  editor's capabilities never reach the runtime.
- **Request ids are remapped per direction.** Editor requests keep their ids toward
  the runtime. Runtime-originated requests (today none, tomorrow permission
  prompts) are allocated from a high range the editor never uses, and the response
  is mapped back. A response is routed by looking up the id in the table for that
  direction. Notifications pass through with no table.
- **Everything else is forwarded verbatim**, including methods the runtime does not
  implement. They fail at the runtime, which is the component that should fail
  them, and the error reaches the editor in its own words.

### Session creation

`session/new` carries `cwd` and `mcpServers` in ACP, and no field for the agent.
The proxy adds `_meta.rig = { agent, backend?, workdir? }` and forwards the request
with `cwd` intact. The runtime honors both:

- `cwd` becomes the session's guest workdir and, on a local runtime, the host bind
  source.
- When the runtime is on another machine it cannot see the editor's paths at all,
  so the proxy adds `_meta.rig.workdir = { kind: "persistent", name: "t3-<project>-<hash>" }`
  unless the editor or `--workdir-*` chose one. The name is one safe path segment,
  stable for the same editor project (so reopening it reuses the synced files) and
  unique per absolute path.
- `_meta.rig.agent` is required. The current `deepwriter` fallback
  (`acp_transport.rs:341-343`) is removed, and a missing agent returns an error
  listing the catalog. *Superseded by [agents as ACP models](./2026-12-19-acp-agents-as-models-design.md):
  without an agent, `session/new` creates an unbound session whose `model`
  option offers the runner's agents; the first prompt still needs one.*
- `_meta.rig.backend` defaults to the runtime's configured default backend.

`session/new` answers as soon as the `creating` record exists, so an image pull or
build never blocks a thread start. The first prompt waits for the create to settle
(the failure reaches the editor there), and the paths arrive afterwards as an
`_rig/session_fs` notification carrying `{ sessionId, homeDir, workdirHostPath,
guestWorkdir }`. `session/load` answers carry the same paths in
`_meta.rig` because its session already exists. Either way a client knows where the
runtime put the files without reading the session over HTTP — which a token scoped to
one session cannot do.

The agent advertises `session/close`; closing stops the session's processes and
leaves it loadable, which is what an editor calls when its thread goes away.
`session/cancel` cancels the running turn and every prompt still queued behind it,
so a prompt admitted before the cancel does not run afterwards.

`mcpServers` is ignored with one stderr line. rig's MCP declarations do not reach a
harness today (`session_processes.rs:105-107` spawns each server with null stdio and
no module reads `mcp.json`), so forwarding editor servers would create processes
nothing talks to. The gap is recorded in [Not in scope](#not-in-scope).

### Session listing, loading, pinning

- **`session/load`** resumes a session that is `stopped`, `failed`, or `archived`,
  then replays its transcript. Only `recycled` returns an error. Without this an
  editor restart leaves dead threads.
- **`session/list`** answers from the registry, filtered by agent and workdir, so an
  editor can enumerate what it did not create. Zed's thread import and any sidebar
  use it.
- **`--session <name>`** pins the proxy to one existing session. `session/new`
  resolves the name (or id) against the runtime and answers with the session's own
  id without creating anything, then the stored transcript streams as
  `session/update` notifications. A name the runtime does not have fails
  `session/new` with that name in the error, because answering with an id no prompt
  can reach only hides the problem until the first turn. The runtime resolves a
  name wherever ACP takes a session id (`session/load`, `session/prompt`,
  `session/cancel`), so a token scoped to one session — which cannot read sessions
  over HTTP — still drives its session by name. This is the only path that lets the
  runtime hand a session back to an editor, because neither T3 nor Zed accepts a
  link that opens a
  thread by session id today.

### Prompt content

`PromptRequest` content blocks map as follows. The current `prompt_text`
(`acp_transport.rs:438-449`) concatenates `text` only.

| Block | Handling |
|---|---|
| `text` | Appended as today |
| `resource_link` | Appended as its absolute path, so the agent reads the file itself |
| `image` | Uploaded to `$HOME/uploads/images/<uuid>.<ext>` and appended as that path |
| anything else | Dropped, with one stderr line |

### Exit behavior

When the editor kills the proxy, stdin closes. The proxy stops its Autobahn group
and leaves the runtime session alive and idle, so the next `session/load` resumes
the same work. Sessions end through the normal stop, suspend, and GC paths.

## Runtime contract changes

### Guest workdir is the client path

The guest workdir is the constant `/home/agent/workdir` (`bwrap.rs:15`). An agent
running in a session reports paths the editor cannot map to its project, on a
local runtime as much as a remote one.

The session's guest workdir becomes the client's absolute `cwd`:

- `SessionFs` and `meta.json` gain the guest path. `SessionSpec` and the create
  request carry it.
- `bwrap_enter_args` binds the host workdir at that path, creates ancestor
  directories above the read-only root, and passes `--chdir` to it.
- `/home/agent/workdir` becomes a symlink to the guest path, so
  `CI_PROJECT_DIR` (`backends/nix.rs:186`), the worktrunk layer, and the flue layer
  keep working unchanged. The runtime writes that link itself, into the session
  home, and replaces the default layout's empty `workdir/` with it. bwrap cannot
  create it: `/home/agent` is a writable bind of the home, so a link bwrap writes
  there persists, and the next spawn fails with `destination exists and is not a
  symlink`. Without the host-side link, every editor session fails at the `flue`
  service start.
- The `./x` rewrite (`bwrap.rs:230-234`) stays `$HOME` relative. Service
  commands such as `./harness/opencode/acp.sh` resolve against the agent home,
  not the workdir, and changing that would break every stacked layer.
- The shell PTY (`ws.rs:23,258`), the files virtual root
  (`session_files.rs:33-34,50`), and the ACP service `cwd` (`acp_work.rs:312`)
  follow the session value.

Sessions created without a client path keep `/home/agent/workdir`, so triggers and
web-created sessions are unaffected.

### File uploads

There is no write endpoint today, and axum's default body limit is 2 MiB.

`POST /v1/sessions/{id}/files?path=…` accepts a raw body and writes it under
`$HOME/uploads/`. Uploads stay out of the workdir, so an editor attachment never
becomes part of a commit and never appears in `git status`. The path filters,
sensitive-name list, and symlink checks are shared with the read path
(`session_files.rs`). The body limit rises to a configured maximum. The `upload`
scope authorizes it.

The runtime's chat composer is the `@slopkit/chat` element, which lives in its own
package, so its attachment control is a change there. The endpoint is the same
one it will call.

### Exec channel

`GET /v1/sessions/{id}/exec/ws` spawns a command inside the session root with plain
pipes, no PTY, streams stdin, forwards stdout and stderr, and returns the exit code.
It reuses `ws.rs::shell_ws` minus `portable-pty`, and carries the same authorization
as the shell channel.

This exists for one reason: Autobahn needs to run commands on the far side and has
no transport other than `ssh`. See [Remote](#remote).

### One token model

Tokens today are three unrelated code paths: a global bearer compared as a string
(`authorized`), scoped session tokens in `SessionTokenStore` with the `acp`,
`context`, and `git` scopes, and one-time login tickets.

They become one token kind with scopes, minted and validated in one place, with one
middleware. Scopes: `acp`, `context`, `git`, `session:create`, `upload`. The global
bearer stays as the unscoped administrative token.

## Remote

### Connecting

`rig acp --runtime <url|book-name>` resolves the endpoint exactly as every other
`rig` command does, through `RUNTIME_URL`, the runtime book, and the connect file
(`rig-cli/src/runtime/endpoint.rs`). TLS trust follows the same rules: local
endpoints use the development certificate, remote endpoints use the system roots
unless `RIG_RUNTIME_INSECURE_TLS` says otherwise.

The runtime WebSocket accepts the global bearer as today. The proxy prefers a
scoped token where it has one, so a long-lived editor process does not hold
administrative authority.

### Handing a session back

Two pages in the runtime web UI carry a "Connect an editor" block: the session page
and the agent card at `GET /agents/<name>`. Both mint the ticket when the button is
pressed, not when the page renders, so no credential lands in a cached response,
and both show the `rig://acp?…` link; the session page also shows the pinned
`rig acp --runtime … --agent … --session <name>` command. The card page lists what
the agent declares (image, tag, description, secret names, pulled or not), which is
the information someone needs before connecting to it.

The agent card reads the same data the start form does, so a catalog-only agent
gets a page too. The session page's "Attach a file" control uploads through the
same endpoint and copies the guest path; a paperclip inside the chat composer would
have to live in the `@slopkit/chat` element, which is a different repository.

`rig acp --link 'rig://acp?runtime=…&agent=…&ticket=…'` redeems the ticket, writes
the runtime into the book with the scoped token, and configures the editor: Zed's
`agent_servers` entry is written (a settings file that is not strict JSON, which
Zed allows with comments, is refused rather than rewritten), and T3 gets the
wizard values printed (its provider instances live behind a secret store, so
editing them is not safe). Linux registration is `assets/rig-connect.desktop`; the
Home Manager module that installs it is in the nix-configs repo.

The link keeps the session id in its payload so that `zed://agent/thread/<id>`
(discussion zed-industries/zed#66184) or `t3code://threads/<env>/<thread>` (issue
pingdotgg/t3code#4996) becomes a one-line change once either ships. Neither is
available today.

Tickets redeem into a **scoped** token with `session:create`, `acp`, `context`,
`git`, and `upload`. The global bearer never travels in a URL.

### Files on a remote runtime

No mount is possible. The pod has no sshd, the laptop sits behind NAT, and
`/dev/fuse` is not wired into the deployment. So the files are synchronized.

**Autobahn** does the sync. It is the only tool whose measurements hold up on trees
with a large `.git` and a `node_modules`: 14 to 30 ms p50 propagation on a Chromium
checkout, about 0.1% of a core idle, and memory that does not scale with the tree.
The alternatives are slow (unison, 2 to 5 s per change), unmaintained (mutagen, no
release since February 2025), heavy (syncthing, ten minutes for a 94k-file tree over
localhost), or equally young (synx).

Autobahn reaches a peer with `ssh`. It has no pluggable transport, and it blocks
`ProxyCommand` on purpose. It does have `AUTOBAHN_SSH`, an override for the ssh
binary, described in its source as a customization hook in the spirit of Mutagen's
`MUTAGEN_SSH_PATH`.

That is the seam. It invokes `ssh -T -o … -- <host> <command>` and speaks its
protocol over the child's stdio. Everything it runs remotely is a POSIX shell
command: a platform probe that ends in `exec` of the agent binary, and one
`mkdir/cat/chmod/mv` install with the binary on stdin. It never uses `scp`, `sftp`,
port forwarding, or an interactive session.

So `rig acp` writes a per-session shim (`rig acp-rsh`), points `AUTOBAHN_SSH` at it,
and the shim forwards the trailing command to the exec channel. Nothing listens for
SSH. No key material is added. The authority is the session's own, behind the same
token as the ACP connection.

The relay starts the sync from the paths the runtime reports, because only the
runtime knows where it put the files. `session/load` answers carry them in
`_meta.rig`, and a `session/new` answer carries none — the create it started runs
after the answer — so a new session's paths arrive as the `_rig/session_fs`
notification that follows. A pinned session resolves its name over HTTP when the
token allows a read, and that record already carries the filesystem. A
session-scoped token — the one an `rig acp --link` run holds — cannot read, so its
paths come from the replay answer instead: the sync never has to depend on that
read. A pinned session syncs only when its `guestWorkdir` is the editor's own
`cwd`; a session whose files live somewhere else is reported and left alone. A
missing `autobahn` binary is reported and the session carries on: file sync is an
improvement, not a precondition.

The session root needs `sh` and coreutils for that install script. Both are already
in the devenv root. `gzip` is optional: its absence makes autobahn resend the agent
uncompressed.

Autobahn gets one group named `rig-<session>` in the user's own
`~/.autobahn/config.toml`, removed on exit. It shows up in `autobahn status`, and a
group left behind names its own session.

The runtime side of the sync target stays at `$RIG_DATA_DIR/sessions/<id>/workdir`
(the existing `WorkdirSpec` host resolution). Path identity comes from the guest
bind, not from the host layout, so the client path never has to exist on the
runtime host.

## Client auth: one WebSocket opener, token in a header

`rig acp` opens `/v1/acp` through the same WebSocket opener as attach, shell, and
exec (`connect_ws_path` in `rig-cli/src/runtime/attach.rs`), which sends
`Authorization: Bearer <token>` on every upgrade.

The admin token is header-only. `acp_auth` reads it through `authorized_admin`, so
it lands in `websocket_error` unless the upgrade carries the header or the
`rig-runtime-token` cookie. Its query fallback (`?access_token=` / `?token=`) is
session-token only. `ws_scope` maps that on `/v1/acp`, and `ws_authorized` validates
it only for attach, shell, logs, and exec. So an admin token in the query string of
a `/v1/acp` upgrade gets 401. That is what `rig acp` did against a real runtime, and
a stub that ignored auth hid it. The relay test's stub now asserts the `Bearer`
header, so a query-only client fails the test.

`authenticated_ws_url` still appends the query token. Attach, shell, and exec
depend on it: their handlers accept `?access_token=` with the admin token.

### A 401 names the endpoint and the token length

A bare `websocket error: HTTP error: 401 Unauthorized` cannot separate three
causes: no token, a token this runtime rejects, and an older build that sent the
token only in the query string. `connect_error_message` takes the
`RuntimeEndpoint` and, when the failure text says `401` or `unauthorized`, appends
the endpoint base URL, the token length in characters, and where the token came
from — `RIG_RUNTIME_URL` when that variable set the endpoint, otherwise the saved
runtime. The token value never appears. The hint names the header requirement and
the minimum build (`0.4.171`), and points at `rig version`. A TLS failure keeps
its own `RIG_RUNTIME_INSECURE_TLS` message and every other failure stays
unadorned.

## Not in scope

- **Editor MCP servers.** Forwarding them requires making rig's own MCP reach a
  harness first. That is a separate task, and `session/new` says so on stderr.
- **Editor permission prompts.** The runtime auto-answers
  `session/request_permission` for its ACP services
  (`acp_work::select_permission_option`). Forwarding them to the editor is tracked
  as a follow-up; the proxy passes the traffic through if the runtime ever sends it.
- **ACP v2.** T3 Code prefers the v2 preview and negotiates v1. The proxy advertises
  v1 from one constant.
- **AG-UI.** Unchanged from the roadmap.
- **A terminal ACP client.** The `rig://` link opens `rig shell`, not a TUI.

## Contract and versioning

This changes the runtime HTTP and ACP contract: `session/new` honors `cwd` and
`_meta.rig`, `session/load` resumes, `session/list` exists, and the new files and
exec endpoints appear. `VERSION` moves with the first merge, through the normal
set-version job.

## Risks

1. **Guest path identity is the widest change.** Around ten call sites plus layer
   assumptions, including trigger sessions. The `/home/agent/workdir` symlink keeps
   layers working, and the commits are split so the sandbox change can be reverted
   without the files routes.
2. **Autobahn is a solo-maintainer prerelease under AGPL-or-paid.** It is an
   external binary that `rig` invokes, not a vendored dependency. The fallback is
   unison or rsync over the same exec channel, which costs seconds per change
   instead of milliseconds. The version is pinned, and a test asserts the argv shape
   the shim parses, so an upstream change fails loudly.
3. **The exec channel is shell authority inside the session.** It is the same
   authority the harness already has, and it is behind the session token, but it is
   a new endpoint that can run commands.

## Tests

- **Token model.** Scope matrix unit tests, plus the existing bearer, session token,
  and login ticket tests unchanged.
- **Guest path.** `bwrap_enter_args` argv tests for a client path with missing
  ancestors and for the default path, plus an end-to-end assertion that a session
  created with `cwd` reports that path inside the sandbox, that the symlink resolves,
  and that the files routes list and preview through it.
- **Exec channel.** `uname -m` returns the root's platform, a 5 MiB blob streams
  through `cat >` intact, and a non-zero command returns its exit code.
- **ACP contract.** `session/new` with `_meta.rig` and `cwd`, a missing agent's
  error, `session/load` resuming a stopped session, `session/list` filtering, and
  `session/update` streaming order.
- **Proxy.** A scripted ACP client over stdio driving `rig acp` against a real local
  runtime with a fake argv agent: `initialize`, `session/new`, `session/prompt` with
  streamed updates, `session/cancel`, `session/load` replay, pinned mode, id
  remapping under concurrent requests, and a prompt carrying text, a resource link,
  and an image.
- **Uploads.** Round trip, binary safety, size limit, traversal and sensitive-name
  rejection, and the chat composer attaching a file.
- **Sync shim.** The shim's argv parsing and stdio contract, and a real sync against
  the e2e runtime when the autobahn binary is available.
- **401 message.** `a_401_names_the_endpoint_and_the_token_length` asserts the base
  URL, the character count, the `rig version` pointer, and that the token value is
  absent. The certificate and connection-refused tests assert they stay unchanged.

## Open gaps

- Editor permission prompts (above).
- rig MCP consumption, which forwarding depends on.
- Editor deeplinks that open a thread by session id, in either editor.
- A macOS URL handler for `rig://`. Linux gets a `.desktop` entry and a Home
  Manager module first.
