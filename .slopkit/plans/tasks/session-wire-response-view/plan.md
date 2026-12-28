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

Every route that answers a session serializes `SessionRecord` (`runtime-rs/crates/rig-runtime-core/src/session.rs:165`) directly: list, by-id and by-name in `sessions.rs:191,231,244`, create, suspend, resume and stop, and overlay import at `overlay.rs:181`. The CLI reads the response into its own `RuntimeSession` (`rig-cli/src/runtime/session.rs:42`), which declares a `transfer` field no response carries and a `SessionFs` trimmed from the runtime's nine fields (`runtime-rs/crates/rig-runtime-core/src/session_fs.rs:45`) to four. The same trimmed `SessionFs` also parses the ACP `_meta.rig` object and `_rig/session_fs` notification (`rig-cli/src/acp/relay.rs:590,595`); the runtime builds `_meta.rig` with three keys (`homeDir`, `workdirHostPath`, `guestWorkdir`, `runtime-rs/crates/rig-runtime/src/acp_transport.rs:437`) and `_rig/session_fs` adds a `sessionId` to those (`acp_transport.rs:1397`).

Switching the handlers from the record to a shared view is the change that can alter response bytes. It is only safe if the view is first proven to serialize identically to the record. This task creates that view and that proof; nothing switches here.

The record's serde behaviour is not uniform, so the view has to copy more than the field names:

- `status` serializes lowercase names; the CLI compares it to string literals (`attach.rs:206,258,266`, `run.rs:688,698`, `overlay.rs:280`, `session.rs:284,302`) and types it as a plain `String`, so a status it does not know still parses.
- Omission differs per field. `handed_to` skips when empty; `AcpBinding.inner_model` and `guest_workdir`, `PendingTurn.receipt` and `cursor`, and `SessionFs`'s five optional paths skip when `None`; `PendingTurn.started` and `SessionLifecycle.persistent_home` skip when false. `AppliedSandbox.policy_path` has no skip and serializes `null`; `SessionLifecycle.keep_paths` always serializes, even `[]`.
- The six skipped secret fields are `env`, `envSealed`, `bag`, `bagSealed`, `homeToken` and `homeTokenSealed`. `tokenJti`, `creatorToken`, `handedTo`, `triggerKey` and `homeTokenJti` are not secrets and do serialize.

## In scope

- `SessionView` and `SessionFsView` in `rig_core::session_wire`, on top of the `WorkdirSpec` and `SessionWork` !207 puts there; `SessionRecord.work` and `.workdir` are already the shared types.
- `SessionView` carries every field `SessionRecord` serializes today with the same camelCase names and the same `skip_serializing_if` omissions, the flattened extras map, and none of the six secret fields. Its `status` field accepts any string and serializes the lowercase names the runtime writes.
- `SessionFsView` carries all nine `SessionFs` fields with the same names and omissions. It parses a three-key `_meta.rig` object and a `_rig/session_fs` frame carrying the extra `sessionId`, tolerating unknown keys, and an absent `guestWorkdir` stays distinguishable from a present one. A record's `SessionFs` has a non-optional `guest_workdir: String` (read through `bwrap::GUEST_WORKDIR` when empty) and emits all nine fields in a response, so the conversion always sets it.
- A conversion from `SessionRecord` to `SessionView` that destructures the record without a rest pattern, so a new record field fails compilation until the view and its default are decided. It lives in `rig-runtime-core`, since `rig-core` cannot name `SessionRecord`.
- Shared shapes in `session_wire` for the nested record objects the view carries (`sandbox` `AppliedSandbox`, `lifecycle` `SessionLifecycle`, `acp` `AcpBinding`, `pendingTurn` `PendingTurn`) so the view names no type from `rig-runtime-core`. `PendingTurn.work` is already the shared `SessionWork`.
- A parity test in `rig-runtime-core` that serializes a `SessionRecord` and its `SessionView` conversion to `serde_json::Value` and asserts equality for fixtures with absent options, populated options, nix overlay fs fields, flattened extras, and a record carrying secrets.
- `SessionView` deserializes the JSON it serializes, with omissions tolerated on the fields the CLI may receive missing from an older runtime.
- The route handlers and the CLI unchanged.

## Out of scope

- Switching any handler or the CLI to the view (task 5, !210).
- Changing what `SessionRecord` stores or persists; it stays the runtime's domain and persistence type, as do `SessionSpec`, `SessionFs` and `SessionStatus`.
- Moving `SessionStatus` into `session_wire` or changing any route path, status code or response byte.
- Any change to `SessionRecord`'s own secret serialization.

## Risks and unknowns

**Nested record fields carry `rig-runtime-core` types.** `sandbox` (`AppliedSandbox`), `lifecycle` (`SessionLifecycle`), `acp` (`AcpBinding`) and `pendingTurn` (`PendingTurn`) live in `rig-runtime-core`; the view cannot name them. Each needs a shared serialized shape or a projection into one. Check: a fixture with each of the four populated, serialized both ways and compared; an empty field in every other fixture would hide a mismatch.

**`status` has to stay open-ended.** The CLI accepts any version's status string today. A view whose `status` is a closed enum fails the whole session deserialize when a newer runtime adds a status. Check: a `SessionView` parses `{"status":"some-future-status"}` and serializes `"running"`; the parity fixture pins each current status name.

**Omission only shows at a field's default value.** A missing or extra `skip_serializing_if` on `handed_to`, `started`, `persistent_home` or any optional field is invisible in a fixture that sets the field. The absent-options fixture sets every option to `None`, every vector empty and both bools false, and the populated fixture sets each one, so either a missing or an over-applied attribute fails one of the two. Check: flipping one skip fails the parity test; `AppliedSandbox.policy_path: None` serializes `policyPath: null` and `keep_paths: []` serializes `keepPaths: []` in both fixtures' forms.

**`SessionFsView` serves two shapes, and one carries an extra key.** A session response emits all nine fs fields. `_meta.rig` has three (`homeDir`, `workdirHostPath`, `guestWorkdir`) with no `rootStorePath`, and `_rig/session_fs` adds `sessionId`. A view with `deny_unknown_fields` or a required `root_store_path` breaks the ACP frame, and a `guestWorkdir` that loses its absent form makes `rig acp` file sync compare `""` against the client cwd and stop syncing against older runtimes (`rig-cli/src/acp/relay.rs:612`). Check: the three-key object parses, the `_rig/session_fs` frame with `sessionId` parses, and the absent-`guest_workdir` value is expressible for task 5 to keep the sync path.

**The secrets fixture.** The record skips serializing the six secret fields; the secrets fixture proves the view does not add a field that copies one back, which would leak a session's credentials over HTTP. Check: all six are non-empty in the fixture and absent, keys and values, from the serialized view.

**The flattened extras map and the destructure.** The extras map is a record field, so destructuring without a rest names it; the conversion must carry it into the view's map, and a fixture with an unknown key must round-trip.

## Dependencies

Blocked by !207 (tasks 1 and 2): it creates `rig_core::session_wire` with `WorkdirSpec` and `SessionWork`, moves `SessionRecord.work` and `.workdir` onto them, and lands the session response JSON pins this task must keep green. Task 3 (!208) is independent and can run in parallel. Task 5 (!210, routes and CLI) is blocked by this task and names `SessionView` and `SessionFsView` as this task defines them.

## Approach

Make the view the record's serialized present, field by field, mirroring the record's serde attributes, and let the conversion's destructure be the compile-time guard. Where the record skips a secret, the view has no field at all, so no attribute can later re-add it.

The nested objects get shared shapes carrying only what the record serializes. Where a nested type's serialized shape is a plain camelCase struct or lowercase enum, move that wire shape to `session_wire` and let `rig-runtime-core` use the shared one; where a nested type has runtime-only fields, the shared shape carries the serialized ones and the conversion projects. The parity test is the proof the switch is safe, so it compares the record and the view as `serde_json::Value` for the five fixture kinds, with the absent-options and populated-options fixtures between them setting every optional field to both its default and a non-default value.

## Acceptance criteria

- Given a `SessionRecord` fixture and its `SessionView` conversion, when both are serialized, then the JSON is equal for fixtures with absent options, populated options, nix overlay fs fields, flattened extras, and one carrying secrets.
- Given the absent-options and populated-options fixtures, when a `skip_serializing_if` or a camelCase key is added, dropped or moved on the view, then the parity test fails; `AppliedSandbox.policyPath` is `null` when absent and `SessionLifecycle.keepPaths` is `[]` when empty, in both.
- Given a new field added to `SessionRecord`, when the crates build, then the conversion fails to compile until the view has a counterpart and its default.
- Given a secrets fixture with all six secret fields non-empty, when the `SessionView` is serialized, then none of `env`, `envSealed`, `bag`, `bagSealed`, `homeToken` or `homeTokenSealed`, nor any of the fixture's secret values, appears.
- Given a session JSON whose `status` is a string the build does not name, when it is parsed as `SessionView`, then it parses and keeps the string; a record status serializes to its lowercase name.
- Given a three-key `_meta.rig` object and a `_rig/session_fs` frame carrying `sessionId`, when parsed as `SessionFsView`, then both parse, unknown keys are tolerated, and an absent `guestWorkdir` is distinguishable from a present one.
- Given a session response JSON with all nine fs fields and a flattened extra, when it is serialized from the view and parsed back, then the value is equal.
- Given the route handlers and CLI commands, when this lands, then none changed and no response byte changed; the !207 pins and the existing route and CLI tests pass unchanged.
- Given the crates' dependency graph, when `rig-core` is built, then it has no dependency on `rig-runtime-core`; the conversion and parity test live in `rig-runtime-core`.

## Proof

- `bash scripts/ci/rust-checks.sh` green for both manifests (clippy `--all-targets -- -D warnings`, `cargo fmt --all -- --check`, and tests), as the CI `test` job runs it.
- Parity test output showing record and view equal as `serde_json::Value` for each fixture, with the nix-overlay fixture carrying all nine fs fields on both sides.
- A note in the MR that flipping one `skip_serializing_if` and renaming one camelCase key on the view each fail the parity test, and that a temporary field added to `SessionRecord` breaks the conversion's build (all reverted before push).
- `cargo tree -p rig-core` showing no `rig-runtime-core` dependency; `rg 'SessionView|SessionFsView' runtime-rs/crates/rig-core/src` showing the declarations name no `rig_runtime_core` type.
- The !207 pins, the route tests in `rig-runtime/src/sessions.rs` and the CLI tests passing unchanged.

## Open decisions

- How the nested record objects are represented in `session_wire` — moved there as the shared shape or projected by the conversion — is the developer's call, provided the view names no runtime type and the parity fixtures pin each populated shape.
- Which `SessionView` fields carry `#[serde(default)]`, and whether `SessionFsView.guest_workdir` is `Option<String>` with or without a serializing skip, is the developer's call, provided the CLI's existing response and `_meta.rig` fixtures still deserialize, the absent value stays distinguishable, and a converted record emits all nine fs fields.
