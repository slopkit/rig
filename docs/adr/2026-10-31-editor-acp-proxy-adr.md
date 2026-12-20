# ADR: Editors drive rig agents over ACP through a stdio proxy

**Status:** Accepted; alternative 5 superseded and rule 7 amended by [agents as ACP models](./2026-12-19-agents-as-acp-models-adr.md)
**Date:** 2026-10-31
**Deciders:** SlopKit maintainers
**Related:** [Editor ACP proxy design](../superpowers/specs/2026-10-31-editor-acp-proxy-design.md), [ACP WebSocket transport](../superpowers/specs/2026-10-02-acp-websocket-transport-design.md), [`AGENTS.md`](../../AGENTS.md)

## Context

The runtime serves ACP over a WebSocket at `/v1/acp`. Editors do not connect to
servers. Every ACP editor, including T3 Code and Zed, launches the agent as a child
process and speaks newline-delimited JSON-RPC over its stdio. T3 Code offers a
"Local ACP command" provider (executable plus literal arguments) and Zed takes an
`agent_servers` entry in `settings.json`.

So the runtime's ACP server has no client, and rig agents cannot be driven from an
editor. The browser session page is not a substitute: the editor holds the project,
the diffs, the terminals, and the user's attention.

Three constraints bound the answer:

- `rig` must not embed the runtime. The runtime owns sessions, and it is a separate
  process with its own lifecycle, version, and deployment.
- Composition stays in Nix. The editor must drive a real rig agent with its skills,
  layers, secrets, and sandbox, not a reimplementation.
- An agent's reported file paths must resolve in the editor's project, or every file
  link in every tool call is dead.

## Decision

`rig acp` is an ACP agent over stdio that relays JSON-RPC to a runtime `/v1/acp`
WebSocket. It ships in the existing portable `rig` binary, so an editor needs one
executable and one argument.

Supporting decisions:

1. **Relay, not translate.** Frames pass through unchanged, with request ids remapped
   per direction. Only `initialize` is answered locally. Methods the runtime does not
   implement fail at the runtime.
2. **The guest workdir is the client's `cwd`.** Path identity is a sandbox property
   (`bwrap`), not a proxy rewrite, and it applies to local runtimes too.
3. **The runtime creates sessions.** `session/new` gains `_meta.rig` for the agent,
   backend, and workdir, and `agent` becomes required. `session/load` resumes dead
   sessions, and `session/list` enumerates.
4. **One scoped token model.** One store, one validation path, scopes for the
   global bearer, session tokens, login tickets, and connect tickets.
5. **Remote files sync with Autobahn through `AUTOBAHN_SSH`**, which points at a
   `rig` shim over a new exec channel on the runtime. No SSH server is added to the
   pod or to the agent image.
6. **Uploads land in `$HOME/uploads/`**, never in the workdir.

## Normative rules

1. `rig acp` is the only editor transport. Do not add a second editor integration
   path per editor. Editor-specific code is limited to writing or printing that
   editor's configuration.
2. The proxy must not create, stop, or delete sessions on its own. It forwards ACP
   methods; the runtime decides.
3. A session's guest workdir comes from the client path when one is supplied, and is
   persisted with the session. `/home/agent/workdir` stays as a symlink to it so
   existing layers and `CI_PROJECT_DIR` keep working.
4. Every token is minted and validated by one component with named scopes. A URL may
   only ever carry a one-time ticket, and a ticket redeems into a scoped token, never
   the global bearer.
5. Remote file synchronization uses an external tool. Do not write a sync engine.
   Autobahn is the default; unison or rsync over the same exec channel is the
   fallback, and it is a configuration change, not a rewrite.
6. No SSH daemon is required to support remote sessions. Reaching for `openssh` or
   `dropbear` needs a new ADR.
7. `session/new` from an editor must not fall back to a default agent. A missing
   agent is an error that names the catalog.
8. Server-to-client permission prompts, when they become possible, are forwarded.
   Until then the proxy passes them through and the runtime's auto-answer stands.

## Alternatives considered

1. **Embed the runtime in `rig` and serve ACP in-process.** Removes the WebSocket hop
   and works offline. Rejected: it contradicts the project split, duplicates session
   lifecycle in the CLI, and makes every editor session a child of the CLI process.
2. **Translate ACP with the SDK on both ends.** Type-safe, and the SDK's `Proxy` role
   looks like the obvious tool. Rejected: `Proxy` connects to a `Conductor` and wraps
   messages in `SuccessorMessage` envelopes, and an editor is not a conductor. Hand
   written translation also has to be extended for every new method, while a raw relay
   inherits them.
3. **Put an SSH daemon in the runtime pod and mount or sync with any SSH tool.**
   Gives sshfs, mutagen, and rsync for free. Rejected as the default: it adds a
   shell, key management, and a listener to a privileged pod, and it is more
   machinery than the one tool needs.
4. **Use `dropbear` as an optional layer.** About 150 KB instead of openssh. Not
   needed once Autobahn's `AUTOBAHN_SSH` seam is used, and still an SSH daemon.
   Deferred; it needs a new ADR.
5. **Expose rig agents to editors as ACP models**, one provider instance listing the
   catalog in the model picker. Removes per-agent configuration and makes new agents
   appear automatically. Rejected: it overloads "model" with "agent" and misleads
   every user of the picker.
6. **Write the agents into each editor's settings** (`agent_servers` in Zed,
   `providerInstances` in T3). Adopted for Zed, rejected for T3: its provider
   instances live in server settings behind a secret store, so writing them is a
   version-coupled hack. T3 gets a snippet instead.
7. **Bind the host workdir over a mount** (sshfs, NFS, object storage). Rejected:
   the laptop is behind NAT, the pod has no sshd, `/dev/fuse` is not wired in, and a
   network filesystem costs a round trip per system call while the agent builds.

## Consequences

**Positive**

- Any ACP editor drives real rig agents with rig's composition, secrets, and
  sandbox, with one binary and one argument.
- Local and remote runtimes share the code path, so editor support does not fork by
  deployment.
- File links in tool calls resolve in the editor's project, on both backends.
- The exec channel is the same primitive a future sync fallback, or an SSH tool,
  needs.
- One token model removes parallel authorization paths that would otherwise multiply
  with every new scope.

**Negative**

- Guest path identity touches the sandbox and several consumers. It is split across
  two commits so it can be reviewed and reverted on its own.
- The proxy is a new process per editor connection, with its own failure modes
  (half-open WebSocket, editor killed mid-turn). Turn replay on the runtime is what
  keeps a dropped proxy from corrupting a session.
- Remote file synchronization depends on a young third-party tool, pinned, with a
  slower fallback.
- The exec channel grants shell authority inside a session to whoever holds that
  session's token.
