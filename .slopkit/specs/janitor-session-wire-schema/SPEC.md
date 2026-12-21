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
and `serde_json::json!` bodies. The mirrors have already drifted:

- `WorkdirSpec` is a literal copy in both crates (the CLI spells the field
  `r#ref`, the runtime `git_ref` with `rename = "ref"`), and only the runtime
  copy sets `deny_unknown_fields`.
- The CLI's `CreateSession` sends `image`, which the runtime's
  `CreateSessionBody` does not declare and silently ignores. The runtime accepts
  `env` (used by triggers, the web form and the npm client), which the CLI type
  has no field for.
- `RuntimeSession` declares an unused `transfer` field no runtime response
  carries, and `SessionFs` is the runtime's nine-field struct trimmed to the
  four fields the CLI reads.
- `AttachInfo` mirrors the keys built by `serde_json::json!` in
  `socket_info_with`, including the null-vs-absent behavior.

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
- Rationale: the DTO move is mechanical, but switching the runtime responses
  from `SessionRecord` to a shared view changes the serialization path and needs
  per-field parity tests; landing the pinning tests, the request DTO, the
  response DTO and `AttachInfo` as separate merge requests keeps each diff
  reviewable.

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

- Add one `rig_core::session_wire` module holding the shared session DTOs:
  `WorkdirSpec`, `SessionWork`, `SessionFsView`, `CreateSessionRequest`,
  `SessionView`, and `AttachInfo`.
- `SessionView` is the complete session response shape: every field
  `SessionRecord` currently serializes, the same camelCase names and
  `skip_serializing_if` omissions, and the flattened unknown-field map that
  round-trips through the store. The secret fields (`env`, `envSealed`, `bag`,
  `bagSealed`) are not in the view. `SessionFsView` carries all of the runtime's
  `SessionFs` fields, not only the four the CLI reads, because the runtime
  serializes all of them into today's responses.
- Converting `SessionRecord` to `SessionView` destructures the record without a
  rest pattern, so a new record field fails compilation until it is added to
  the view and its defaults are decided. `SessionRecord`, `SessionSpec`, and
  `SessionFs` stay the runtime's domain and persistence types.
- Before any handler switches, a parity test serializes a `SessionRecord` and
  its `SessionView` conversion to `serde_json::Value` and asserts equality for
  fixtures covering absent options, populated options, the nix overlay fields,
  flattened extras, and a record carrying secrets (which the view must omit).
- `SessionView` carries the CLI's tolerant `#[serde(default)]` on the fields it
  may omit; the same type serves the CLI's `RuntimeSession` (so the second
  trimmed struct is removed). The unused `transfer` field is deleted.
- `CreateSessionRequest` is the union of the two current create types: `name`,
  `agent`, `backend`, `work` (the shared `SessionWork` moved to `rig-core`),
  `workdir`, `guestWorkdir`, `env`, `workspace`, and `pull`. `image` is dropped
  from the CLI request; the runtime never read it, so the wire behavior does
  not change. Top-level unknown request fields stay ignored as today.
- `WorkdirSpec` is one shared enum with `deny_unknown_fields`, keeping the
  runtime's strict parse of each kind (and its rejection of unknown kind
  fields). The CLI only deserializes the runtime's own emitted shape.
- `AttachInfo` is built as a struct and serialized instead of
  `serde_json::json!`, so the key names are checked by the compiler against the
  CLI's deserializer. All nine keys stay present with the current null-vs-string
  values, and `mode` stays `"tty"` on both the attach and shell routes.
- No compatibility shims survive the work: an old type may be re-exported while
  a single merge request moves it, and is deleted before that request merges.

## Testing decisions

- Characterization tests first: for each DTO, assert the exact serialized JSON
  and the deserialize round-trip, including the shared `WorkdirSpec` shapes
  already covered in `schemas.rs` and the CLI tests.
- For each runtime handler switched to a DTO, pin the response JSON before and
  after; the existing route tests in `main.rs` and `rig-cli/tests/` are the
  contract check.
- Add one compile-time or unit check that the CLI's fixture JSON for
  `CreateSessionRequest` and `AttachInfo` deserializes with the shared types, so
  the two crates cannot drift on key names unnoticed.
- A fixture request carrying the fields the CLI sends, and one carrying the
  fields the runtime accepts from other callers, must both parse into the shared
  request DTO with the same resulting `SessionSpec` values.

## Out of scope

- Splitting the runtime routes out of `main.rs` (already planned in
  `janitor-runtime-route-modules`).
- Changing any route path, scope, status code, or response shape, including
  the session fields the CLI does not read.
- The TypeScript client's hand-written types in `client/src/index.ts`; only the
  Rust CLI and the runtime share definitions here.
- Sharing domain state types (`SessionRecord`, `SessionSpec`, `SessionFs`) across
  products; only the HTTP shapes move.
- Generated OpenAPI clients or a new schema dependency.
