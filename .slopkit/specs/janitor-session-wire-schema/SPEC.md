---
mr_iid: 170
---
# One session wire schema for the CLI and the runtime

## Problem statement

The CLI and the runtime each define the session HTTP contract by hand.
`rig-cli/src/runtime/session.rs` declares `WorkdirSpec`, `SessionFs`,
`RuntimeSession`, `CreateSession`, and `AttachInfo` as the client's view;
`rig-runtime-core/src/schemas.rs`, `session.rs`, `session_fs.rs`, and
`rig-runtime/src/main.rs` declare the same fields again as the server's types
and `serde_json::json!` bodies. `WorkdirSpec` was a literal copy in both
crates, `SessionFs` is the runtime's struct trimmed to a subset, and `AttachInfo`
mirrors the keys built in `socket_info_with`.

A field rename, a new request option, or a changed default is an edit in two
crates with nothing checking that the two spellings agree: the CLI compiles and
the runtime compiles, and the mismatch appears only in a running call or a
failed deserialize. Generated clients are not an option: `rig` does not embed
the runtime and the two products ship separately against one shared release
version. Both crates already depend on `rig-core`, which is where the image ref,
address, card, and workdir grammars live.

## Solution

The session wire shapes live once in `rig-core` as serde DTOs. The CLI
deserializes and sends them; the runtime parses requests into them and serializes
responses from them, converting to and from its own `SessionRecord` and
`SessionSpec`. A field added, renamed, or defaulted is one edit, and one
round-trip test pins each shape's JSON on both sides. Behavior, route paths,
status codes, and response bytes stay as they are.

## Delivery shape

- Size: medium
- Shape: epic+tasks
- Rationale: moving the DTOs is mechanical, but making the runtime serialize
  its session responses from the shared type instead of `SessionRecord` changes
  the serialization path and needs per-field parity tests. Separate merge
  requests keep the move reviewable.

## User stories

1. As a maintainer adding a session request field or renaming a response field,
   I want the CLI and runtime to read one definition, so a drift cannot compile
   on both sides and fail at runtime.
2. As a reviewer of a wire change, I want a test that asserts the exact JSON on
   both the request and response sides, so a serde attribute change shows up in
   the diff as a test change.
3. As an operator or editor client, I want every existing path, status code,
   and response body to stay byte-identical, so the move is invisible.

## Implementation decisions

- Add a `rig_core::wire` (or `rig_core::session_wire`) module holding the shared
  session DTOs: `WorkdirSpec` (already duplicated identically today),
  `SessionFsView` (the four fields the CLI consumes but with the runtime's
  field names and defaults), `CreateSessionRequest`, `SessionView`, and
  `AttachInfo`. Names are chosen once; the old paths re-export where practical
  during the move and are removed afterwards, with no compatibility shims.
- The runtime keeps `SessionRecord`, `SessionSpec`, and `SessionFs` as its
  domain types. Conversion functions build the view DTOs and parse the request
  DTOs; `SessionRecord`'s internal fields (`env`, sealed bags, creator tokens)
  never enter the view.
- `CreateSessionBody` in `main.rs` and `CreateSession` in the CLI are replaced by
  the one request DTO, including `pull` and `workspace`. `workdir` stays parsed
  strictly (`deny_unknown_fields`) through one helper, so the runtime keeps
  rejecting unknown fields.
- `AttachInfo` is built as a struct and serialized, not `serde_json::json!`, so
  the key names are checked by the compiler against the CLI's deserializer.
- JSON serialization for existing responses must stay byte-identical: field
  names, camelCase, `skip_serializing_if` omissions, and null-vs-absent behavior
  are pinned by tests before a handler is switched to the DTO.
- `RuntimeSession`'s tolerant `#[serde(default)]` boundary stays: a CLI that
  talks to a slightly older runtime still deserializes.

## Testing decisions

- Characterization tests first: for each DTO, assert the serialized JSON and
  the deserialize round-trip, including the shared `WorkdirSpec` shapes already
  covered in `schemas.rs` and the CLI tests.
- For each runtime handler switched to a DTO, pin the response JSON before and
  after; the existing route tests in `main.rs` and `rig-cli/tests/` are the
  contract check.
- Add one compile-time or unit check that the CLI's fixture JSON for
  `CreateSession` and `AttachInfo` deserializes with the shared types, so the
  two crates cannot drift on key names unnoticed.

## Out of scope

- Splitting the runtime routes out of `main.rs` (already planned in
  `janitor-runtime-route-modules`).
- Changing any route path, scope, status code, or response shape.
- Sharing domain state types (`SessionRecord`, `SessionSpec`, `SessionFs`) across
  products; only the HTTP shapes move.
- Generated OpenAPI clients or a new schema dependency.
