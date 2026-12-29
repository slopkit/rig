---
mr_iid: 280
---
# SSH server lives in modules by concern

## Problem Statement

The runtime's built-in SSH server is one module,
[`ssh_server.rs`](../../../runtime-rs/crates/rig-runtime/src/ssh_server.rs),
at 3,159 lines: 1,405 production lines and 1,754 lines holding 28 tests. It
changed 16 times between 2026-10-20 and 2026-12-27, and 14 of those commits
landed after 2026-11-20. The recent changes cover personal homes, login
revocation and connection teardown, per-session networks and loopback policy,
the `rig-api` subsystem bridge, and hosted T3 sessions.

One file holds three unrelated reasons to change:

- Connection admission and login lifetime. The host key and accept loop,
  public-key authentication, the periodic token recheck, the revocation task
  that ends channels and cuts the stream, the per-connection minted-token list,
  and the `rig-api` HTTP-over-SSH bridge.
- Session addressing and forwarding. Which session or personal home a username
  names, ownership and reach checks, runner-user fallback, the loopback and
  served-port rules for `direct-tcpip`, and the policy that decides whether a
  forward is allowed.
- Channel execution. Pending channel state, PTY and locale negotiation,
  `exec` and `shell` jobs, the piped and PTY pumps, output grace, and exit
  status reporting.

A security review of login revocation opens the same file as PTY execution and
forward policy. A test for token revocation sits beside tests that build a fake
session root and drive `exec` over a real SSH connection. A change to one
concern is reviewed and compiled beside the other two, and the 28 tests have
no local boundary to show which behavior they hold.

The route split
([`janitor-runtime-route-modules`](../janitor-runtime-route-modules/SPEC.md))
and the ACP transport split
([`janitor-acp-transport-modules`](../janitor-acp-transport-modules/SPEC.md))
left the SSH server as the largest remaining route-adjacent module with no
internal boundary.

## Solution

The SSH server is organized by concern under its existing module path:
server entry and login lifetime, session addressing and forwarding, and channel
execution. A maintainer changing revocation or login checks opens one module.
A maintainer changing home addressing or forward policy opens one module that
holds the policy and its tests. A maintainer changing PTY or pipe behavior
opens the execution module with the channel jobs. The module's crate-visible
surface, every SSH authentication and forwarding rule, every command outcome,
and every test name stay as they are.

## Delivery shape

- Size: tiny
- Shape: single-task
- Rationale: one mechanical split of one module with no behavior change, one
  crate and one reviewable diff; an epic would have exactly one task.

## User Stories

1. As a maintainer changing token revocation, login rechecks, or the `rig-api`
   bridge, I want those rules in one module, so the change and its tests do not
   sit beside PTY plumbing and forward policy.
2. As a maintainer changing session addressing or personal-home targeting, I
   want username resolution, ownership checks and forward policy together, so
   I can verify one access rule in one place.
3. As a maintainer changing `exec` or `shell`, I want the channel jobs, PTY
   wiring, pumps and output grace in one module, so channel behavior is
   reviewable without reading authentication or network policy.
4. As an SSH client or operator, I want authentication, usernames and homes,
   forwards, exec and shell output, exit codes, disconnect timing and the
   `rig-api` subsystem to behave as they do today, so the split changes nothing
   I depend on.

## Implementation Decisions

- Split inside `rig-runtime` into peer modules under the existing SSH server
  module path: connection admission and login lifetime (server loop, login
  record, recheck and revocation, API bridge), session addressing and
  forwarding (username target, ownership and reach checks, forward policy and
  `direct-tcpip`), and channel execution (pending channels, terminal and env
  requests, exec and shell jobs, pipes and PTY pumps). The `russh::server::Handler`
  implementation stays a thin dispatch over those modules. The crate root keeps
  the crate-visible surface (`serve`, `advertised`, `recheck_logins`, `Options`,
  `API_SUBSYSTEM`) at the same module path.
- One connection state remains the only owner of the channel map, minted-token
  list, ended watch and login guard. A job receives a snapshot of the state it
  runs with. The split does not create a second revocation list, a second
  login check, or a second connection teardown path.
- Visibility is widened only to `pub(super)` where a sibling module or the
  shared test module needs it. No item becomes `pub` to satisfy the split.
- Tests move beside the concern they exercise, with their names, fixtures and
  assertions unchanged. Fixtures shared across SSH concerns (the store-path
  probe, fake session root, in-process runner, seeded session and exec helper)
  live once in a crate-private test-support module, following the pattern the
  ACP transport split used.
- Migration order: first move channel execution and its tests; then move
  session addressing, forwarding and their tests; then move login lifetime,
  revocation and the API bridge; the `Handler` dispatch and server entry stay
  in the module root. Each stage keeps the full SSH test set green before the
  next one. No behavior change is mixed into a move.
- Risks to hold constant: the connect stream cutter and the revocation task
  must stay one path, the disconnect and leave timeouts and output grace must
  not change, the per-connection minted tokens must still revoke on drop, the
  API subsystem must still mint a grant token per channel, and every test name
  must survive the move. A pure move diff is the check: moved lines change no
  logic and the test list before and after matches.

## Testing Decisions

- SSH behavior is observed at the same seam it is observed at today: the
  built-in SSH server driven by the in-process client and connection harness,
  with real sessions seeded on disk where the test needs them. No new harness,
  port, or network dependency is introduced.
- Each concern keeps its tests: login and revocation tests stay with login
  lifetime, forward and addressing tests with addressing and forwarding, and
  PTY, shell, exec and API-subsystem tests with channel execution. Tests that
  depend on a working bubblewrap host keep their existing skip behavior.
- The proof of the split is structural as well as behavioral: the same 28 test
  names run before and after, and the production code is moved rather than
  rewritten.

## Out of Scope

- Any change to authentication, scopes, username resolution, personal homes,
  forward policy, loopback rules, `exec` or `shell` behavior, PTY handling,
  output ordering, disconnect or revocation timing, or `rig-api` responses.
- New SSH features, subsystems, usernames, or configuration keys.
- Changing the `russh` dependency, the runner identity or the host-key format.
- Moving code to another crate, or changing any module outside the SSH server.
- Splitting one file per `Handler` method, or renaming tests, handlers or
  crate-visible items.
- The session registry, homes, token store and session network modules beyond
  the calls the SSH server already makes.

## Further Notes

- Evidence: `wc -l` reports 3,159 lines; the test module starts at line 1,406,
  holding 28 test attributes. `git log --oneline --since=2026-10-20 --
  runtime-rs/crates/rig-runtime/src/ssh_server.rs` lists 16 commits, and the
  14 after 2026-11-20 include `97eb0b76` (revoked connections and replaced
  tokens), `f229a9d6` (homes and login shutdown), `f4014762` (personal homes),
  `9ecf6f52` (root pod sessions) and `32bb359a` (unprivileged processes in one
  PID namespace).
- Rejected: a new crate. The server has one consumer in the same binary, no
  separate dependency set and no separate release cadence; a module boundary is
  cheaper.
- Rejected: moving home addressing into the homes module now. The username,
  runner-user and token-ownership rules are SSH admission policy and several
  callers in `homes` do not need them; moving them would change a public
  boundary before a second consumer exists.
- Survey baseline: on this host, the four bubblewrap mount tests in
  `rig-runtime-core` fail and the bwrap-backed SSH tests fail or hang with
  `bwrap: Can't bind mount /oldroot/etc/hosts`. The same failures reproduce on
  clean `main` before any change.
