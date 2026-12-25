---
title: Attach and shell info come from one shared AttachInfo
status: "status::draft"
kind: task
parent: session-wire-schema
spec: janitor-session-wire-schema
source_mr_iid: 174
split_from_mr_iid: 174
mr_iid: 211
---
# Task: Attach and shell info come from one shared AttachInfo

**Outcome:** the attach and shell info routes serialize a shared `AttachInfo` struct instead of a `json!` body, every key they carry today stays present with the same null-versus-value form and `mode` `"tty"`, a stopped session still answers 409, and the CLI deserializes that same struct on both routes.
**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md`, Implementation decisions (`AttachInfo` built as a struct) and Testing decisions (the key names checked by the compiler against the CLI's deserializer).
**Epic:** `.slopkit/plans/epics/session-wire-schema/plan.md`, task 6.

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/sessions.rs:338` builds the attach and shell answer with `serde_json::json!`: keys `mode` (`"tty"`), `status`, `sessionId`, `name`, `websocketPath`, `live`, `note` and `tty`. It returns 409 with `session <id> is <status>` when the session is not live (`sessions.rs:344`). Both `attach_info` (`sessions.rs:364`) and `shell_info` (`sessions.rs:384`) go through it.

The CLI mirrors those keys in `AttachInfo` (`rig-cli/src/runtime/session.rs:108`) and deserializes it on both routes (`rig-cli/src/runtime/client.rs:812,821`). Nothing checks the two spellings: a key renamed in the `json!` is a runtime 200 and a CLI deserialize failure. The `json!` macro emits `null` for an absent `name`, `note` or `tty`; a struct that skips serializing `None` would drop keys the CLI tolerates but other callers may read as present.

## In scope

- `AttachInfo` in `rig_core::session_wire` as the one declaration of the attach and shell info body, with the CLI's mirror deleted and the CLI deserializing the shared type on both routes.
- Both `attach_info` and `shell_info` build and serialize that struct instead of a `json!` value.
- Every key present as today, including `null` for an absent `name`, `note` or `tty`, `live` computed as today, `websocketPath` as today, and `mode` `"tty"` on both routes.
- A session that is not live still answers 409 with the same body text as today.

## Out of scope

- Any change to websocket paths, tty detection (`read_tty`), the `no agent process` note logic, or bearer auth.
- Anything in the session response view or the create request.
- The TypeScript client's hand-written types.

## Risks and unknowns

**`skip_serializing_if` would drop keys.** The current `json!` emits all eight keys with `null` where a value is absent. A struct deriving serde with `skip_serializing_if = "Option::is_none"` on `name`, `note` or `tty` drops them. Check: the task 1 pin for a live session with an absent name and note, and for one with no tty, shows every key present and `null`. Fallback: none needed; the pin is the contract.

**Deserialization tolerance on the CLI side.** The CLI's fields carry `#[serde(default)]` today so a missing key does not fail the parse. The shared struct should keep that tolerance for fields a future or older runtime omits. Check: a body without `note` or `tty` still parses for the CLI.

**`mode` is a string, not an enum.** Callers compare it to `"tty"` (the CLI's `surface_for`). Keeping it a string with the same value on both routes avoids changing any comparison; a shared enum is the developer's call only if the serialized bytes stay `"tty"`.

## Dependencies

Blocked by task 1, which creates `rig_core::session_wire`. Independent of tasks 2 to 4; in merge order it lands last in the epic.

## Approach

Model the fields `socket_info_with` emits today as one struct in `rig_core::session_wire` with the same camelCase names and the same `Option` fields serialized as `null`, and construct it in `socket_info_with` before the 409 branch. Serialize it with `Json(info)` so the compiler checks the names against the CLI's deserializer.

## Acceptance criteria

- Given a live session with a tty and absent name and note, when attach info or shell info answers, then the body carries `mode`, `status`, `sessionId`, `name`, `websocketPath`, `live`, `note` and `tty`, with `name` and `note` as `null`, `mode` as `"tty"`, and the tty path as today.
- Given a live session with no tty, then `tty` is present and `null`; given a live session with a note, then `note` carries it.
- Given a session that is not live, when either route is called, then it answers 409 with the same body text as today.
- Given the CLI reads attach info or shell info, then it parses the shared struct from either route.
- Given either crate is searched for `AttachInfo`, then only the `rig_core::session_wire` declaration remains.
- Given the task 1 pins for attach, shell and the 409, then they pass unchanged.

## Proof

- `mbx test` for both manifests, clippy and fmt, as CI runs them.
- The pinned JSON output for a live session with a tty and absent name/note, one with no tty, and the 409 of a stopped session.
- `rg 'struct AttachInfo' runtime-rs rig-cli` showing only the shared declaration.

## Open decisions

None.
