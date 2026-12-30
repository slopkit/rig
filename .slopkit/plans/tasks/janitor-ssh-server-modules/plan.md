---
title: SSH server lives in modules by concern
status: "status::draft"
kind: task
spec: janitor-ssh-server-modules
mr_iid: 280
---
# SSH server lives in modules by concern

**Outcome:** a change to SSH login lifetime, session addressing and forwarding, or channel execution opens one module that owns that code and its tests, while every SSH client sees the same authentication, forward decision, command output and exit status as today.
**Spec:** [SPEC.md](../../specs/janitor-ssh-server-modules/SPEC.md).

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/ssh_server.rs` is 3,159 lines: 1,405 production lines and a 1,754-line test module with 28 tests from line 1,406. It changed 16 times between 2026-10-20 and 2026-12-27, 14 of those after 2026-11-20, including revocation and teardown, personal homes, per-session networks and loopback policy, the API bridge and hosted T3 sessions.

Three concerns share the file. Connection admission and login lifetime covers the host key, accept loop, public-key auth, periodic login recheck, the revocation task that ends channels and cuts the stream, the minted-token list and the `rig-api` HTTP bridge. Session addressing and forwarding covers username targeting, personal-home ownership, runner fallback and the loopback and served-port forward policy. Channel execution covers pending channels, PTY and locale negotiation, exec and shell jobs, pumps and output grace. The `Handler for Connection` block at line 439 calls into all three, and the single test module puts token revocation tests beside fake-session-root exec tests. A security fix to revocation opens the same file as PTY plumbing and forward policy.

## In scope

- The SSH server is split by concern under its existing module path: connection admission and login lifetime, session addressing and forwarding, and channel execution. The `Handler` implementation stays as the thin dispatch over those modules.
- `serve`, `advertised`, `recheck_logins`, `Options` and `API_SUBSYSTEM` stay reachable at the SSH server module path with their current visibility.
- One connection state remains the only owner of the channel map, minted-token list, ended watch and login guard. A running job receives the snapshot of that state it needs.
- Tests move beside the concern they exercise, keeping their names, fixtures and assertions. Fixtures used by more than one SSH concern live once in a crate-private test-support module behind `#[cfg(test)]`.

## Out of scope

- Any change to authentication, token recheck timing, revocation or cut behaviour, disconnect and leave timeouts, output grace, username resolution, home ownership, forward policy, loopback rules, PTY or locale handling, exec or shell output, exit status or `rig-api` responses.
- Any change outside the SSH server module, including the session registry, homes, token store, session network, cut-stream and WebSocket modules, or the CLI.
- A new crate, a file per `Handler` method, renaming tests or crate-visible items, or widening an item to `pub` to satisfy the split.
- Mixing a behaviour fix or cleanup into the move.

## Risks and unknowns

- **Revocation and teardown split into two paths.** The revocation task sends `ended`, clears channels, revokes minted tokens, disconnects the client, waits `LEAVE` and cuts the stream only through the connection's cutter. After a split, a job or forward holding its own `ended` receiver or a second revoke path could keep running, or the minted tokens could outlive the connection. The check is `revoking_a_token_ends_its_connections`, `a_client_that_does_not_leave_loses_its_connection`, `revoking_a_token_ends_what_its_connection_runs`, `a_full_channel_does_not_keep_a_revoked_connection` and `a_login_waits_for_a_home_that_changes_hands`, plus reading the diff for one `ended` sender, one minted-token owner and one cutter. Fallback: keep connection state, the login guard, the recheck and revocation task and `Drop` in the login module, and give channel execution only a subscription to `ended` and clones of the state it reads.
- **An access rule lands on both sides of the addressing split.** Which session or home a username names, `Token::reaches_session` ownership, and the forward policy that authorizes a `direct-tcpip` are one security boundary. Moving forward policy away from username resolution invites a second reach predicate or a forward that skips the served-port check. The check is `the_username_names_a_session_an_agent_or_the_runner`, `a_jwt_key_owns_what_it_starts_and_reaches_nothing_else`, `a_jwt_key_starts_only_the_agents_it_names`, `a_home_login_lands_in_a_home_per_token`, `a_home_login_is_refused_without_a_home_to_own`, `a_home_login_does_not_enter_another_session_of_that_name`, `an_unbound_session_is_not_an_address`, `scopes_decide_who_runs_what`, `only_loopback_addresses_are_forwarded`, `direct_tcpip_reaches_loopback_listeners_only`, `a_forward_takes_exec_authority_on_the_named_session`, `a_forward_reaches_only_the_ports_the_session_listens_on` and `a_home_forward_reaches_only_the_callers_home`, plus a diff check that reach still calls `Token::reaches_session` once. Fallback: keep username targeting, ownership and the forward decision in the addressing module, and import the decision from the handler.
- **Channel execution loses state or timing.** Pending channel negotiation, the settle wait for a creating session, stdin drain, PTY pumps, output grace and exit status ordering are timing-sensitive. A moved job that snapshots the wrong state or drops a channel from the pending map at the wrong moment changes output or hangs. The check is `exec_runs_in_the_session_with_stdin_and_its_exit_status`, `a_stopped_session_is_resumed_first`, `failed_sessions_are_refused_and_recycled_ones_start_over`, `a_pty_shell_is_interactive_and_follows_window_changes`, `a_shell_without_a_pty_reads_commands_from_stdin` and `openssh_drives_the_t3_launcher_shape`. The API handler is checked by `the_api_subsystem_ignores_the_username`, `a_jwt_key_brings_the_bag_into_what_it_starts`, `an_opaque_key_reaches_what_it_starts` and `a_home_entry_gets_the_home_token_and_the_artifacts`; each API channel must still mint its own grant token with a bearer and no cookie. Fallback: move job, writer and pump code as a unit without rewriting its ordering, and keep the per-channel mint next to the API response bridge in the login module.
- **Visibility widens to make the split compile.** Handler methods and moved tests reach private helpers. The check is the diff: no new `pub` item and nothing wider than `pub(super)` for moved internals, with the five existing `pub(crate)` items unchanged. Fallback: move a shared helper with the concern that needs it, or put it in the test-support module when only tests use it.
- **A test is dropped or renamed.** The pre-move and post-move test lists are the structural proof. The check is `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` compared by test function name, not by count; module paths may change. Fallback: keep the test body and name, changing only its module path and imports.
- **The host's bubblewrap is broken, so bwrap-backed SSH tests fail independently of the move.** The spec records four failing bubblewrap mount tests in `rig-runtime-core` and SSH bwrap failures or hangs with `bwrap: Can't bind mount /oldroot/etc/hosts` on this host, reproduced on clean `main`. The developer compares the same test selection on clean `main` and the branch; a test that passed before must pass after, and one that skips without a working bubblewrap keeps skipping. Where the host cannot run bwrap, the CI `test` job on a working runner is the behavior proof.

## Dependencies

None. The split stays inside `rig-runtime` and starts from this branch; the route and ACP splits it follows are merged.

## Approach

Split by the reason to change, not by line count or `Handler` method. Connection admission and login lifetime owns host-key and accept-loop setup, public-key auth, login records, the 30-second recheck, the revocation task and stream cut, the connection's minted-token list and the `rig-api` subsystem bridge. Session addressing and forwarding owns username and home targeting, runner fallback, reach and ownership checks, loopback parsing and the forward decision with its served-port rule. Channel execution owns pending channels, terminal and locale negotiation, exec and shell modes, job preparation, piped and PTY execution, pumps, output grace and exit reporting.

The root keeps one connection state and the `Handler` methods as thin dispatch: each handler reads or updates the state and calls the module that owns the decision. Channel jobs receive the snapshot of connection data they already carry today; they do not get a second copy of the channel map, minted-token list, ended watch or login guard. Items shared across modules are `pub(super)` under the SSH server module, and the five crate-visible items remain at the same path.

Tests move with the code they cover. Fixtures used by several concerns, including the store-path probe, host tools check, fake root, seeded session, in-process server builder, client helpers and home seeding, live once in a crate-private test-support module behind `#[cfg(test)]`; a fixture one concern uses stays in that concern's test module. Existing tests keep their names and assertions; only their module path and imports change.

Move in three stages, keeping the full SSH test set at its baseline after each: channel execution first, then addressing and forwarding, then login lifetime, revocation and the API bridge, with dispatch and server entry staying in the root. Rejected: one file per `Handler` method, which separates a decision from its state and forces wider visibility; a new crate, which buys nothing for one binary; leaving tests in the root module, which forces `pub(crate)` on moved internals.

## Acceptance criteria

- Given a maintainer changing token revocation, login recheck or the `rig-api` bridge, the change touches the connection admission and login module and its tests, with no PTY, pump or forward policy code.
- Given a maintainer changing username targeting, home ownership or forward policy, the change touches the session addressing and forwarding module and its tests.
- Given a maintainer changing `exec`, `shell`, PTY handling or output timing, the change touches the channel execution module and its tests.
- Given an SSH client authenticating with a key, a revoked, replaced or expired token ends its connections and running channels with the same disconnect and cut timing, and a revoked connection's minted API tokens stop working.
- Given an SSH client naming a session, an agent, the runner or a personal home, addressing, ownership refusal, runner fallback and forward reach behave as before; a non-loopback address, a port not served by the session, and a cross-home forward are refused as before.
- Given an `exec` or `shell` request, stdin, PTY and window changes, shell without a PTY, session resume, refusal of a failed session, output ordering, output grace and exit status match the pre-move tests.
- Given a `rig-api` subsystem request, the username is ignored, the channel presents a minted grant bearer without cookies, and responses match the pre-move tests.
- Given the crate, `serve`, `advertised`, `recheck_logins`, `Options` and `API_SUBSYSTEM` remain at the SSH server module path, no item gained visibility wider than the split needs, and no file outside the SSH server module changed.
- Given the test suite, all 28 pre-move test names still exist and run from the concern they cover with unchanged assertions.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime -- --list` before and after lists the same 28 SSH test function names; module paths may differ, so compare names. Save both lists with the MR.
- `cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime ssh_server` on a working runner passes, or matches the clean-`main` baseline where this host's bubblewrap fails; record which tests were skipped or failed on clean `main` for the same command.
- The CI `test` job is green, including clippy with `-D warnings` and `cargo fmt --check`, so no visibility widening or unused import is waived.
- The risk tests listed above drive the assembled server through the in-process client: revocation and teardown, addressing and forward refusal, exec/shell/PTY and API subsystem.
- A diff-wide check shows one connection state owner, one revocation path and one minted-token revoke path, no new `pub`, nothing wider than `pub(super)` inside the module, and no change outside the SSH server module.
- The three concern modules and their test modules contain the behaviors named in scope; the root holds only server entry, connection state and `Handler` dispatch.

## Open decisions

None. The spec settled the three-way grouping, the single connection state, the visibility rule and unchanged SSH behavior.
