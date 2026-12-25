---
title: One session response view, proven equal to the record
status: "status::draft"
kind: task
parent: session-wire-schema
spec: janitor-session-wire-schema
source_mr_iid: 174
split_from_mr_iid: 174
mr_iid: 209
---
# Task: One session response view, proven equal to the record

**Outcome:** `SessionView` and `SessionFsView` live in `rig_core::session_wire`; converting a `SessionRecord` to the view destructures the record with no rest pattern, the view names no runtime type, the secret fields are absent from it, and a parity test proves record and view serialize to equal JSON across absent options, populated options, nix overlay fs fields, flattened extras and a record carrying secrets. No route handler has switched yet.
**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md`, Implementation decisions (`SessionView`, `SessionFsView`, the destructured conversion) and Testing decisions (the parity test).
**Epic:** `.slopkit/plans/epics/session-wire-schema/plan.md`, task 4.

## Problem and evidence

Every route that answers a session serializes `SessionRecord` (`runtime-rs/crates/rig-runtime-core/src/session.rs:165`) directly: list, by-id and by-name in `sessions.rs:191,231,244`, create, suspend, resume and stop, and overlay import at `overlay.rs:181`. The CLI reads the response into its own `RuntimeSession` (`rig-cli/src/runtime/session.rs:39`), which declares a `transfer` field no response carries and a `SessionFs` trimmed from the runtime's nine fields (`runtime-rs/crates/rig-runtime-core/src/session_fs.rs:47`) to four. The same trimmed `SessionFs` also parses the ACP `_meta.rig` object and `_rig/session_fs` notification (`rig-cli/src/acp/relay.rs:590,595`), which carry only `homeDir`, `workdirHostPath` and `guestWorkdir`.

Switching the handlers from the record to a shared view is the change that can alter response bytes. It is only safe if the view is first proven to serialize identically to the record. This task creates that view and that proof; nothing switches here.

## In scope

- `SessionView` and `SessionFsView` in `rig_core::session_wire`.
- `SessionView` carries every field `SessionRecord` serializes today with the same camelCase names and the same `skip_serializing_if` omissions, the flattened extras map, and none of the secret fields (`env`, `envSealed`, `bag`, `bagSealed`, the home-token secret and its sealed form).
- `SessionFsView` carries all nine `SessionFs` fields with the same names and omissions; it parses a four-key `_meta.rig` object or `_rig/session_fs` frame, and an absent `guestWorkdir` stays distinguishable from a present one meaning "unknown".
- A conversion from `SessionRecord` to `SessionView` that destructures the record without a rest pattern, so a new record field fails compilation until the view and its default are decided.
- Shared shapes for the nested objects the view carries (`work`, `sandbox`, `lifecycle`, `acp`, `pendingTurn`) so the view names no type from `rig-runtime-core`; the parity fixtures populate each one.
- A parity test that serializes a `SessionRecord` and its `SessionView` conversion to `serde_json::Value` and asserts equality for fixtures with absent options, populated options, nix overlay fs fields, flattened extras, and a record carrying secrets.
- `SessionView` deserializes the JSON it serializes, with omissions tolerated on the fields the CLI may receive missing from an older runtime.
- The route handlers and the CLI unchanged.

## Out of scope

- Switching any handler or the CLI to the view (task 4).
- Changing what `SessionRecord` stores or persists; it stays the runtime's domain and persistence type, as do `SessionSpec`, `SessionFs` and `SessionStatus`.
- Any change to `SessionRecord`'s own secret serialization.

## Risks and unknowns

**Nested record fields carry `rig-runtime-core` types.** `work`, `sandbox` (`AppliedSandbox`), `lifecycle` (`SessionLifecycle`), `acp` (`AcpBinding`) and `pendingTurn` (`PendingTurn`) live in `rig-runtime-core`; the view cannot name them. Each needs a shared serialized shape or a projection into one. Check: a fixture with each of the five populated, serialized both ways and compared; an empty field in every other fixture would hide a mismatch.

**`status` and other enum fields.** `SessionStatus` serializes lowercase strings and the CLI compares `status` to lowercase literals in four commands (`attach.rs:206`, `run.rs:268,273,688`, `overlay.rs:280`, `session.rs:284`). Whatever the view carries must serialize and deserialize those same strings.

**`SessionFsView` serves two shapes.** A session response emits all nine fs fields (optional ones omitted when absent); `_meta.rig` and `_rig/session_fs` carry four. If `guestWorkdir` becomes required or loses its absent meaning, `rig acp` file sync breaks against older runtimes. Check: the four-key fixture parses, and the absent-`guestWorkdir` case is expressible for task 4 to keep the sync path.

**The secrets fixture.** The record skips serializing `env`, `envSealed`, `bag`, `bagSealed` and the home-token secrets; the secrets fixture proves the view does not add a field that copies one back, which would leak a session's credentials over HTTP.

**The flattened extras map and the destructure.** The extras map is a record field, so destructuring without a rest names it; the conversion must carry it into the view's map, and a fixture with an unknown key must round-trip.

## Dependencies

Blocked by task 1 (`rig_core::session_wire` with the shared `WorkdirSpec` and `SessionWork`). Task 2 is independent and can run in parallel. Task 4 (routes and CLI) is blocked by this task.

## Approach

Make the view the record's serialized present, field by field, mirroring the record's serde attributes, and let the conversion's destructure be the compile-time guard. Where the record skips a secret, the view has no field at all, so no attribute can later re-add it.

The nested objects get shared shapes carrying only what the record serializes. If a nested type's serialized shape is a plain camelCase struct or a lowercase enum, move that wire shape to `session_wire` and let `rig-runtime-core` use the shared one; where a nested type has runtime-only fields, the shared shape carries the serialized ones and the conversion projects. The parity test is the proof the switch is safe, so it compares the record and the view as `serde_json::Value` for the five fixture kinds.

## Acceptance criteria

- Given a `SessionRecord` fixture and its `SessionView` conversion, when both are serialized, then the JSON is equal for fixtures with absent options, populated options, nix overlay fs fields, flattened extras, and one carrying secrets (with the secret keys absent from both).
- Given a new field added to `SessionRecord`, when the crates build, then the conversion fails to compile until the view has a counterpart and its default.
- Given a `SessionView` is serialized, then none of `env`, `envSealed`, `bag` or `bagSealed` appears.
- Given a four-key `_meta.rig` object or `_rig/session_fs` frame, when it is parsed as `SessionFsView`, then it parses and an absent `guestWorkdir` is distinguishable from a present one.
- Given a session response JSON with all nine fs fields and a flattened extra, when it is serialized from the view and parsed back, then the value is equal.
- Given the route handlers and CLI commands, when this lands, then none changed and no response byte changed.

## Proof

- `mbx test` for both manifests, clippy and fmt, as CI runs them.
- Parity test output showing record and view equal as `serde_json::Value` for each fixture, and the secrets fixture with the secret keys absent.
- A note in the MR that flipping one `skip_serializing_if` or a camelCase name on the view fails the parity test (reverted before push).
- The existing route tests in `rig-runtime/src/sessions.rs` and the CLI tests passing unchanged.

## Open decisions

- How the nested record objects are represented in `session_wire` is the developer's call, provided the view names no runtime type and the parity fixtures pin each populated shape.
- Which `SessionView` and `SessionFsView` fields carry `#[serde(default)]` is the developer's call, provided the CLI's existing response and `_meta.rig` fixtures still deserialize and response bytes do not change.
