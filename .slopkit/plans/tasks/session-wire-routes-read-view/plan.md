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
# Task: Session routes answer the shared view, and the CLI reads it

**Outcome:** every handler that answers a session JSON serializes `SessionView` byte-identically to today with no secret key and all nine fs fields, and the CLI reads that same view everywhere: `RuntimeSession` with its unused `transfer` and the trimmed `SessionFs` are gone, and `_meta.rig` and `_rig/session_fs` still drive `rig acp` file sync.
**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md`, Implementation decisions (`SessionView` serves the CLI's runtime session) and user story 3 (every existing route stays byte-identical).
**Epic:** `.slopkit/plans/epics/session-wire-schema/plan.md`, task 5.

## Problem and evidence

The view and its parity proof exist after task 3, but the routes still serialize `SessionRecord` and the CLI still holds its own mirror:

- `list_sessions`, `get_session`, `get_by_name`, `create_session`, `suspend_session`, `resume_session`, `stop_session` (`runtime-rs/crates/rig-runtime/src/sessions.rs`) and `import_session` (`runtime-rs/crates/rig-runtime/src/overlay.rs:181`) answer `SessionRecord`, through `view_for` which applies `redacted_for_manager` for a token that only manages a session. A new record field lands on all of them at once, and none of them can stop serializing a secret by editing a shared type.
- `rig-cli/src/runtime/session.rs:39` declares `RuntimeSession`, which carries `transfer` that no runtime response has ever sent, and a `SessionFs` trimmed to four fields while the runtime serializes nine. The same trimmed `SessionFs` parses the ACP `_meta.rig` object and `_rig/session_fs` notification (`rig-cli/src/acp/relay.rs:590,595`).

## In scope

- Every handler that answers a session JSON serializes the shared `SessionView`: list, by id, by name, create, suspend, resume, stop and overlay import. `view_for`'s redaction for a managing token still applies before the response leaves.
- No session response body carries `env`, `envSealed`, `bag`, `bagSealed` or a home-token secret.
- Each of those route bodies stays byte-identical to today, including all nine fs fields and the flattened extras, and the existing task 1 pins and route tests prove it.
- The CLI reads `SessionView` everywhere instead of `RuntimeSession`; the `transfer` field is gone and the trimmed CLI `SessionFs` is gone. The CLI's label and status helpers keep working (status is still compared to lowercase strings in attach, run, overlay and session commands).
- The ACP relay parses `_meta.rig` and `_rig/session_fs` as `SessionFsView`, keeps the absent-`guestWorkdir` path syncing as it does today, and still prints the not-syncing line when the guest path differs.
- One change: no second type survives the merge.

## Out of scope

- Attach and shell info (`AttachInfo`, task 5).
- The create request type (task 2).
- Any change to a route path, scope, status code, or fields the CLI does not read.
- The TypeScript client's hand-written types.

## Risks and unknowns

**Manager redaction is a permission boundary.** `redacted_for_manager` clears `work`, `pending_turn`, `progress` and `extra` for a token that only manages a session. Converting to the view must happen after the redaction (or reproduce it), or a managing token reads another session's conversation over `/v1/sessions`. Check: a route test with a managing token shows no `work`, `pendingTurn`, `progress` or unknown key in the body. Fallback: keep the redaction on the record and convert afterwards.

**The absent `guestWorkdir` path is the older-runtime compatibility case.** Today `SessionFs.guest_workdir` is `Option<String>` and `start_sync_with` syncs when it is `None` or equals the client cwd, and prints the not-syncing line when it differs. If `SessionFsView` defaults the field to a string or fills it in on parse, `rig acp` stops syncing against an older runtime (or starts syncing into a session at another path). Check: a `_meta.rig` frame without `guestWorkdir` still reaches `session_started`, and a frame with another path still prints the not-syncing line.

**The secret assertion is a route test, not only a type test.** A view with no secret field is proven at the type; a handler that still serializes a record or wraps both would pass a type check. Check: a route test asserts no `env`, `envSealed`, `bag` or `bagSealed` key in a session response body for a record that carries secrets.

**`label()` lives on `RuntimeSession` today.** Callers in attach, run and session commands call it. Moving that helper with the type is the developer's choice; the CLI must still compile with no duplicate type.

## Dependencies

Blocked by task 3, which creates `SessionView` and `SessionFsView` and the parity proof. In merge order it follows task 2, because both edit the CLI's create path and `rig-cli/src/runtime/session.rs`.

## Approach

Convert at the boundary where the handler answers: `view_for` keeps deciding what a caller may see on the record, then one conversion produces the view the handler serializes, so redaction and shaping are separate steps with one call each. Apply the same conversion to the overlay import answer, which calls no `view_for` today because it is an administrative route.

On the CLI side replace the type in place rather than aliasing it: `SessionView` takes `RuntimeSession`'s place and `SessionFsView` takes the trimmed `SessionFs`'s place, so the CLI never carries both, the status comparisons keep compiling, and the ACP relay's `rig_fs_from` and `session_fs_update` parse the shared fs type directly. Keep the absent-`guestWorkdir` distinction in the shared fs type rather than compensating in the relay.

## Acceptance criteria

- Given any route that answers a session JSON (list, by id, by name, create, suspend, resume, stop, overlay import), when the epic's view is in use, then the body is byte-identical to today's, carries no `env`, `envSealed`, `bag` or `bagSealed` key, and its `fs` object carries every field the runtime emitted before.
- Given a token that only manages a session, when it lists or reads it, then `work`, `pendingTurn`, `progress` and any flattened extra are absent, as today.
- Given `rig session list`, `rig attach`, `rig run` and an overlay export, when the runtime answers, then the CLI reads the shared view and `transfer` is not a field anywhere.
- Given a `_meta.rig` object or `_rig/session_fs` frame without `guestWorkdir`, when `rig acp` handles it, then it starts file sync as today; given one naming another guest path, then it prints the not-syncing line and does not sync.
- Given a session response with all nine fs fields, when the CLI parses it into the shared fs type, then `guestWorkdir` and the nix overlay fields are present as the runtime sent them.
- Given either crate is searched for `RuntimeSession`, the trimmed `SessionFs`, or a second session response type, then only `rig_core::session_wire::SessionView` and `SessionFsView` remain.

## Proof

- `mbx test` for both manifests, clippy and fmt, as CI runs them.
- A route test output showing a session response body has none of the four secret keys, and a managing-token response without `work`, `pendingTurn`, `progress` or extras.
- The task 1 pins and the task 3 parity test passing, and the existing `rig-runtime/src/sessions.rs`, `rig-cli/tests/cli_session_create.rs` and ACP relay tests passing unchanged.
- `rg 'struct RuntimeSession|struct SessionFs' rig-cli runtime-rs` showing no mirror outside `rig_core::session_wire`.

## Open decisions

- Whether the CLI's `label()` helper moves onto `SessionView` or stays a CLI function is the developer's call; no behaviour changes either way.
