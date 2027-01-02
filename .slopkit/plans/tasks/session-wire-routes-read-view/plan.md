---
title: Session routes answer the shared view, and the CLI reads it
status: "status::draft"
kind: task
parent: session-wire-schema
spec: janitor-session-wire-schema
source_mr_iid: 174
split_from_mr_iid: 174
mr_iid: 210
---
# Session routes answer the shared view, and the CLI reads it

**Outcome:** every handler that answers a session JSON serializes `SessionView`, byte-identical to today, with no secret key and all nine fs fields, and the CLI reads that same view everywhere: `RuntimeSession` with its unused `transfer` and the trimmed `SessionFs` are gone, and `_meta.rig` and `_rig/session_fs` still drive `rig acp` file sync.
**Spec:** [.slopkit/specs/janitor-session-wire-schema/SPEC.md](../../../specs/janitor-session-wire-schema/SPEC.md), Implementation decisions and user story 3.
**Epic:** [session-wire-schema plan](../../epics/session-wire-schema/plan.md), task 5.

## Problem and evidence

Task 4 creates `SessionView`, `SessionFsView` and the parity proof, but the routes still serialize `SessionRecord` and the CLI keeps its own mirror:

- `list_sessions`, `get_session`, `get_by_name`, `suspend_session`, `resume_session` and `stop_session` (`runtime-rs/crates/rig-runtime/src/sessions.rs`) answer `SessionRecord` through `view_for`, which applies `redacted_for_manager` for a token that only manages a session. `create_session` answers the record directly, and `import_session` (`runtime-rs/crates/rig-runtime/src/overlay.rs:181`) answers it directly on the administrative import route. A new record field lands on all eight answers at once.
- `rig-cli/src/runtime/session.rs:42` declares `RuntimeSession`, which carries `transfer` that no runtime response sends, and a `SessionFs` trimmed to four fields while the runtime serializes nine. The same trimmed `SessionFs` parses the ACP `_meta.rig` object and `_rig/session_fs` notification (`rig-cli/src/acp/relay.rs:590,595`).

## In scope

- Every handler that answers a session JSON serializes the shared `SessionView`: list, by id, by name, create, suspend, resume, stop and overlay import. The six routes that call `view_for` today keep its redaction for a managing token before the response leaves; create and overlay import convert the record with no added redaction, as today.
- No session response body carries `env`, `envSealed`, `bag`, `bagSealed`, `homeToken` or `homeTokenSealed`.
- Each of those route bodies stays byte-identical to today, including all nine fs fields, the flattened extras and the list's `include` filter.
- The CLI reads `SessionView` everywhere instead of `RuntimeSession`; `transfer` is gone and the trimmed CLI `SessionFs` is gone. The CLI's label helper keeps working and its lowercase status comparisons still compile.
- The ACP relay parses `_meta.rig` and `_rig/session_fs` as `SessionFsView`, keeps the absent-`guestWorkdir` path syncing as today, and still prints the not-syncing line when the guest path differs.
- No second session response type survives the merge.

## Out of scope

- Attach and shell info (`AttachInfo`, task 6).
- The create request type (task 3).
- Any change to a route path, scope, status code or response field.
- The TypeScript client's hand-written types.

## Risks and unknowns

**Manager redaction is a permission boundary.** `redacted_for_manager` clears `work`, `pending_turn`, `progress` and `extra` for a token that only manages a session. Converting to the view must happen after the redaction, or a managing token reads another session's conversation over `/v1/sessions`. Check: a route test with a managing token shows no `work`, `pendingTurn`, `progress` or unknown key in the body, and the existing `manager_view_tests` in `sessions.rs` still pass. Fallback: keep the decision on the record and convert afterwards.

**Create and import must not gain redaction.** `create_session` and `import_session` answer the record directly today. A non-administrative token carrying `session:create` can create a session and sees the full record, including `work` when the request carried one. Routing these answers through `view_for` would newly redact them and change bytes. Check: a `session:create` token creating with `work` gets the same 201 body as today. Fallback: convert these two answers without `view_for`.

**The absent `guestWorkdir` path is the older-runtime compatibility case.** The CLI's `guest_workdir` is `Option<String>` today; `start_sync_with` syncs when it is `None` or equals the client cwd, and prints the not-syncing line when it differs. The shared `SessionFsView` must also accept the sparse `_meta.rig` and `_rig/session_fs` objects, which carry only `homeDir`, `workdirHostPath` and sometimes `guestWorkdir`. If `guest_workdir` defaults to a string, or the view requires the response's other fields, `rig_fs_from` returns `None` and `rig acp` silently stops syncing. Check: the existing relay tests that parse `_meta.rig` with only `homeDir` and `workdirHostPath` still return `Some(fs)`; a frame without `guestWorkdir` still calls `session_started`; a frame naming another guest path does not sync and prints the not-syncing line. Fallback: keep `guest_workdir` an `Option` and default the other fields in the shared type.

**The secret assertion is a route test, not only a type test.** A view with no secret field is proven at the type; a handler that still serializes a record would pass a type check. Check: a route test seeds a record carrying secrets and asserts none of `env`, `envSealed`, `bag`, `bagSealed`, `homeToken` or `homeTokenSealed` appears as a key in the session response body. Fallback: none; a leaking route blocks the merge.

**If `SessionView.status` is not a plain string.** The CLI compares `status` to lowercase string literals in attach, run, overlay and session commands, and its test fixtures build sessions with a string status. An enum in the shared view breaks those sites at compile time. Check: the CLI test build. Fallback: compare through the view's string form or adapt the four call sites, without adding a second type.

## Dependencies

Blocked by task 4 (!209), which creates `SessionView`, `SessionFsView` and the parity test. In merge order it follows task 3 (!208), because both edit `rig-cli/src/runtime/session.rs` and the CLI create path; the pin and workdir work (!207) is ahead of both.

## Approach

Convert at the boundary where the handler answers: `view_for` keeps deciding what a caller may see on the record, then one conversion produces the view the handler serializes, so redaction and shaping stay separate steps. The two answers that call no `view_for` today, create and overlay import, convert directly and keep their current redaction. The list's `include` filter compares `SessionStatus` on the record, so filtering stays on the record before conversion or on the same status the view carries.

On the CLI side replace the type in place rather than aliasing it: `SessionView` takes `RuntimeSession`'s place and `SessionFsView` takes the trimmed `SessionFs`'s place, so the CLI never carries both, the status comparisons keep compiling, and the ACP relay's `rig_fs_from` and `session_fs_update` parse the shared fs type directly. Keep the absent-`guestWorkdir` distinction in the shared fs type rather than compensating in the relay.

## Acceptance criteria

- Given any route that answers a session JSON (list, by id, by name, create, suspend, resume, stop, overlay import), when the shared view is in use, then the body is byte-identical to today's, carries no `env`, `envSealed`, `bag`, `bagSealed`, `homeToken` or `homeTokenSealed` key, and its `fs` object carries every field the runtime emitted before.
- Given the list route with `include` set to `all`, `archived`, `recycled` or the default, then it filters sessions as today.
- Given a token that only manages a session, when it lists or reads it, then `work`, `pendingTurn`, `progress` and any flattened extra are absent, as today.
- Given a non-administrative token carrying `session:create` that creates a session with `work`, then the 201 body carries the same fields as today, including `work`.
- Given `rig session list`, `rig attach`, `rig run` and an overlay export, when the runtime answers, then the CLI reads the shared view and `transfer` is not a field anywhere.
- Given a `_meta.rig` object or `_rig/session_fs` frame without `guestWorkdir`, when `rig acp` handles it, then it starts file sync as today; given one naming another guest path, then it prints the not-syncing line and does not sync.
- Given a session response with all nine fs fields, when the CLI parses it into the shared fs type, then `guestWorkdir` and the nix overlay fields are present as the runtime sent them.
- Given either crate is searched for `RuntimeSession`, the trimmed `SessionFs`, or a second session response type, then only `rig_core::session_wire::SessionView` and `SessionFsView` remain.

## Proof

- `mbx clippy --manifest-path <manifest> --all-targets -- -D warnings`, `cargo fmt --manifest-path <manifest> --all -- --check` and `mbx test --manifest-path <manifest>` for both `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, as `scripts/ci/rust-checks.sh` runs them.
- A route test output showing a session response body for a record carrying secrets has none of `env`, `envSealed`, `bag`, `bagSealed`, `homeToken` or `homeTokenSealed`, and a managing-token response has no `work`, `pendingTurn`, `progress` or extra keys.
- A create route test with a `session:create` token whose request carries `work`, showing the 201 body still carries `work`.
- The pin and workdir work (!207) and the task 4 parity test (!209) passing, and the existing `rig-runtime/src/sessions.rs`, `rig-cli/tests/cli_session_create.rs` and ACP relay tests passing unchanged.
- A relay test with a recording `SyncControl` showing a `_meta.rig` or `_rig/session_fs` frame without `guestWorkdir` reaches `session_started`, and one naming another guest path does not reach it and prints the not-syncing line.
- A CLI test parsing a nine-field session response into `SessionFsView`, showing `guestWorkdir` and the nix overlay fields as sent.
- `rg 'struct RuntimeSession|struct SessionFs' rig-cli runtime-rs` showing no mirror outside `rig_core::session_wire`.

## Open decisions

- Whether the CLI's `label()` helper moves onto `SessionView` or stays a CLI function is the developer's call; no behaviour changes either way.
