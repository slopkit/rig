---
title: One session wire schema for the CLI and the runtime
status: "status::draft"
kind: epic
spec: janitor-session-wire-schema
source_mr_iid: 170
split_from_mr_iid: 170
mr_iid: 174
---
# One session wire schema for the CLI and the runtime

**Outcome:** Every session HTTP shape the CLI and the runtime exchange — the create request and its `WorkdirSpec`, the session response and its `SessionFs`, and the attach/shell info — is declared once in `rig_core::session_wire` and used by both crates. A field added, renamed, or defaulted on any of them is one edit, and the JSON each shape produces and accepts is pinned by a test, so a serde attribute change shows up in the diff. Every existing route path, scope, status code, and response byte stays as it is today.

**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md` (merged, spec MR !170).

**Delivery shape:** medium. Three tasks in one epic: the create request, the session response view, and the attach info. Each is independently reviewable and leaves main working, because each replaces one shape's mirror with the shared type in the same change.

## Problem and evidence

The CLI and the runtime each spell the session HTTP contract by hand. `rig-cli/src/runtime/session.rs` declares `WorkdirSpec`, `SessionFs`, `RuntimeSession`, `CreateSession` and `AttachInfo`; `rig-runtime-core/src/schemas.rs`, `session.rs`, `session_fs.rs` and `rig-runtime/src/main.rs` declare the same fields again as server types and `serde_json::json!` bodies. Nothing makes the two spellings agree, and they already do not:

- `WorkdirSpec` is a literal copy in both crates. The CLI spells the field `r#ref`, the runtime `git_ref` with `rename = "ref"`, and only the runtime copy sets `deny_unknown_fields`.
- The CLI's `CreateSession` sends `image`, which the runtime's `CreateSessionBody` never declares and silently drops. The runtime accepts `env`, which the CLI type has no field for.
- `RuntimeSession` declares a `transfer` field that no runtime response carries, and the CLI's `SessionFs` is the runtime's struct trimmed to four of its fields.
- `AttachInfo` mirrors the keys that `socket_info_with` builds with `serde_json::json!`, so a key rename there is a runtime 200 and a CLI deserialize failure.

## What the epic delivers

- One module, `rig_core::session_wire`, holds `WorkdirSpec`, `SessionWork`, `SessionFsView`, `CreateSessionRequest`, `SessionView` and `AttachInfo`. Both crates depend on `rig-core` already; no new crate or dependency is added.
- `POST /v1/sessions` takes `CreateSessionRequest`: the union of the two current create bodies (`name`, `agent`, `backend`, `work`, `workdir`, `guestWorkdir`, `env`, `workspace`, `pull`). The CLI builds that type and the runtime parses it, so the request the CLI sends and the request other callers send are one struct. `image` leaves the CLI request; the runtime never read it, so the wire behaviour and the resulting `SessionSpec` are unchanged. Unknown top-level fields are still ignored.
- `WorkdirSpec` is one strict enum: each kind rejects unknown fields, and the shared `SessionWork` lives in the module rather than in the runtime crate.
- `GET /v1/sessions`, `GET /v1/sessions/{id}` and `GET /v1/sessions/by-name/{name}` serialize a `SessionView` built from `SessionRecord`. The view carries every field the record serializes today with the same camelCase names and `skip_serializing_if` omissions, the flattened extras map, and all of the runtime's `SessionFs` fields (`SessionFsView`); the secret fields (`env`, `envSealed`, `bag`, `bagSealed`) are not in it. Converting a record destructures it without a rest pattern, so a new record field fails compilation until the view and its defaults are decided. The CLI reads the same `SessionView`, so the trimmed `RuntimeSession` and its unused `transfer` field are gone.
- A parity test serializes each `SessionRecord` fixture and its `SessionView` conversion to `serde_json::Value` and asserts equality: absent options, populated options, the nix overlay fields, flattened extras, and a record carrying secrets that the view omits.
- `attachInfo` and `shellInfo` (the attach and shell info routes) are serialized from the shared `AttachInfo` struct instead of a `json!` body. Every key the body carries today stays present with the same null-vs-value form, `mode` stays `"tty"` on both routes, and the CLI deserializes that struct on both.
- Each shape has a test that asserts its exact JSON and a round-trip, and a fixture written from what the CLI sends and one from what the runtime accepts from other callers both parse into `CreateSessionRequest` with the same `SessionSpec`.
- No compatibility shims survive: a mirror type may be re-exported inside the one task that moves it and is deleted in that task.

## Out of scope

- Splitting the runtime routes out of `main.rs` (owned by the `janitor-runtime-route-modules` spec).
- Any change to a route path, scope, status code, or response shape, including session fields the CLI does not read.
- The TypeScript client's hand-written types in `client/src/index.ts`.
- Sharing domain or persistence types (`SessionRecord`, `SessionSpec`, `SessionFs`) across products; only the HTTP shapes move.
- Generated OpenAPI clients or a new schema dependency.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | One shared create-session request and `WorkdirSpec` | — | The CLI and the runtime compile against one `CreateSessionRequest` and one strict `WorkdirSpec`; a request the CLI sends and a request carrying `env` from a trigger or the web form parse to the same `SessionSpec`, and the CLI no longer sends `image` |
| 2 | Session responses serialize from one shared session view | 1 | `GET /v1/sessions`, by id and by name answer byte-identical JSON produced from `SessionView`, the CLI reads that same type with no `transfer` field and all `SessionFs` fields, and a parity test proves the record and the view serialize identically apart from the omitted secrets |
| 3 | Attach and shell info come from one shared struct | 1 | `attachInfo` and `shellInfo` are serialized from `AttachInfo` instead of a `json!` body with the same keys, nulls and `mode`, and the CLI deserializes that struct |

Task 1 lands the `session_wire` module and its `WorkdirSpec` and `SessionWork`, which tasks 2 and 3 embed, so they wait for it. Tasks 2 and 3 share nothing else and can land in either order.

## Risks that shape the split

- **Response bytes are the contract.** Task 2 changes the serialization path for three live routes. Its parity test and the existing route tests must pin the JSON before the handlers switch, and the record's secret fields must stay out of the view.
- **CLI callers of the old types.** `RuntimeSession`, `SessionFs` and `CreateSession` are used across `rig-cli` (attach, run, session, overlay, acp relay); task 2 replaces the type in place in one change so the CLI never carries both.
- **Strict `WorkdirSpec` on the CLI side.** Making the CLI's enum deny unknown fields only affects what the CLI parses from the runtime's own output, which task 2's response round-trip covers.

## Acceptance criteria

- Given a maintainer adds a field to a create request, when they edit `rig_core::session_wire`, then both the CLI and the runtime compile against it with no second declaration to find.
- Given a maintainer adds a field to `SessionRecord`, when they build the workspace, then the `SessionView` conversion fails to compile until the field and its serialization default are decided.
- Given any existing `POST /v1/sessions` caller, when the move has landed, then the route answers with the same status code and the session has the same fields, and the CLI's own `rig run` and `rig session create` requests still create the same session.
- Given `GET /v1/sessions`, by id, or by name, when the epic is done, then the response body is byte-identical to today's, carries no secret field, and its `fs` object still carries every field the runtime emitted before.
- Given the attach and shell info routes, when a session is live or not live, then the answered body has every key it has today with the same null-vs-value form and `mode` `"tty"`.
- Given a serde attribute on any shared DTO changes, when the tests run, then a JSON assertion fails in the diff.
- Given the epic is done, then no `WorkdirSpec`, `CreateSession`, `RuntimeSession` or `AttachInfo` mirror remains in either crate outside `rig_core::session_wire`.

## Proof

- `cargo test` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml` (through `mbx`) green, including the new parity and JSON pin tests and the existing route tests.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --all -- --check` for both manifests, as the CI `test` job runs them.
- The parity test output showing a record fixture and its view equal as `serde_json::Value`, and the secrets fixture equal without `env`, `envSealed`, `bag`, `bagSealed`.
- A search for the mirror type names showing only the `rig_core::session_wire` declarations remain.

## Open decisions

None blocking the split. Which `SessionView` fields carry `#[serde(default)]` is the developer's call, provided the CLI's existing response fixtures still deserialize.
