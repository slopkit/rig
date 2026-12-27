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

`runtime-rs/crates/rig-runtime/src/sessions.rs:338` builds the attach and shell answer with `serde_json::json!`: the eight keys `mode` (`"tty"`), `status`, `sessionId`, `name`, `websocketPath`, `live`, `note` and `tty`. When the session is not live it answers 409 with the plain-text body `session <id> is <status>` (`sessions.rs:344`). Both `attach_info` (`sessions.rs:364`) and `shell_info` (`sessions.rs:384`) go through it.

The CLI mirrors those keys in `AttachInfo` (`rig-cli/src/runtime/session.rs:108`) and deserializes it on both routes (`rig-cli/src/runtime/client.rs:812,821`). Nothing checks the two spellings: a key renamed in the `json!` is a runtime 200 and a CLI deserialize failure. The `json!` macro emits `null` for an absent `name`, `note` or `tty`; a struct that skips serializing `None` would drop keys that parsers other than the CLI may read as present.

The CLI reads five of the fields to decide what to connect to: `tty` and `note` pick the surface (`rig-cli/src/cli/commands/attach.rs:287`), `websocket_path`, `live` and `status` drive the connection and the non-live refusal (`rig-cli/src/runtime/attach.rs:240,263`, `rig-cli/src/cli/commands/run.rs:794`). A dropped or renamed key breaks those paths at runtime, not at compile time.

## In scope

- `AttachInfo` in `rig_core::session_wire` as the one declaration of the attach and shell info body, with the CLI's mirror deleted and the CLI deserializing the shared type on both routes.
- Both `attach_info` and `shell_info` build and serialize that struct instead of a `json!` value.
- All eight keys present as today, including `null` for an absent `name`, `note` or `tty`, `live` computed as today, `websocketPath` as today, and `mode` `"tty"` on both routes.
- A session that is not live still answers 409 with the same plain-text body as today.
- The CLI keeps its tolerance for a body that omits a key: absent fields take the same defaults as today so an older runtime's body still parses.

## Out of scope

- Any change to websocket paths, tty detection (`read_tty`), the `no agent process` note logic, or bearer auth.
- Anything in the session response view or the create request.
- The TypeScript client's hand-written types.

## Risks and unknowns

**`skip_serializing_if` would drop keys.** The current `json!` emits all eight keys with `null` where a value is absent. A struct deriving serde with `skip_serializing_if = "Option::is_none"` on `name`, `note` or `tty` drops them. Check: the characterization pin from the preceding MR for a live session with an absent name and note, and for one with no tty, shows every key present and `null`. Fallback: none needed; the pin is the contract.

**Deserialization tolerance on the CLI side.** The CLI's fields carry `#[serde(default)]` today so a missing key does not fail the parse. The shared struct has to keep that tolerance, because `AttachInfo` is both serialized by the runtime and deserialized by the CLI. Check: a body without `note` or `tty` still parses for the CLI. Fallback: none; the defaults match today's mirror.

**The 409 is a plain body, not JSON.** Building the DTO unconditionally or routing the conflict through `Json` would change the status body or its content type. Check: the characterization pin and the existing route tests for a stopped session assert 409 and the exact text body. Fallback: keep the early return before the DTO is built, as today.

**Spec counts nine keys; the code and CLI carry eight.** The eight keys in `socket_info_with` and the CLI mirror are the contract; the pin is the authority. Check: the attach and shell pin asserts exactly these eight keys.

**`mode` is a string, not an enum.** Callers compare it to `"tty"`. Keeping it a string with the same value on both routes avoids changing any comparison; a shared enum is the developer's call only if the serialized bytes stay `"tty"`.

**The CLI builds `AttachInfo` itself.** `rig-cli/src/cli/commands/attach.rs` constructs it with struct-update syntax and `PartialEq` in tests, and `AttachTarget::Terminal` holds it. The shared type has to stay constructible from the CLI and comparable in those tests, so the deletion does not need a local wrapper. Check: the CLI's attach tests compile and pass against the shared type.

## Dependencies

Blocked by !207, which pins today's session wire JSON (including the attach and shell bodies and the 409) and creates `rig_core::session_wire` with the shared `WorkdirSpec` and `SessionWork`. Independent of the create-request and response-view tasks; in merge order it lands last in the epic.

## Approach

Move the attach and shell body to one struct in `rig_core::session_wire` with the same camelCase names, the same `Option` fields serialized as `null`, and the CLI's default-on-absent deserialization. Build it in `socket_info_with` after the not-live check, so the 409 keeps its exact text body, and answer `Json(info)` so the serialized keys come from the struct both crates share. The CLI drops its mirror and imports the shared type on both routes and in its attach consumers.

Rejected: keeping the CLI mirror and comparing JSON in a test only. The compiler cannot check two declarations, and the mirror is what the spec removes.

## Acceptance criteria

- Given a live session with a tty and absent name and note, when attach info or shell info answers, then the body carries `mode`, `status`, `sessionId`, `name`, `websocketPath`, `live`, `note` and `tty`, with `name` and `note` as `null`, `mode` as `"tty"`, `live` true for a running or idle session, and `websocketPath` as today.
- Given a live session with no tty, then `tty` is present and `null`; given a live session with a note, then `note` carries it on attach info.
- Given a session that is not live, when either route is called, then it answers 409 with the same plain-text body as today.
- Given the CLI reads attach info or shell info, then it parses the shared struct from either route and picks the same attach target (`tty` to terminal, a `note` to transcript, otherwise process) and the same non-live refusal as today.
- Given a body that omits `name`, `note` or `tty`, when the CLI parses it, then it parses with today's defaults.
- Given either crate is searched for `AttachInfo`, then only the `rig_core::session_wire` declaration remains.
- Given the characterization pins for attach, shell and the 409 from the preceding MR, then they pass unchanged.

## Proof

- `mbx test` for both manifests, clippy and fmt, as CI runs them.
- The characterization pins for attach, shell and the 409 passing unchanged after the switch.
- A serialized body for a live session with a tty and absent name/note, for one with no tty, and the 409 of a stopped session, showing all eight keys present with their `null`s and `mode` `"tty"`.
- `rg 'struct AttachInfo' runtime-rs rig-cli` showing only the shared declaration.

## Open decisions

None.
