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

**Outcome:** Every session HTTP shape the CLI and the runtime exchange is declared once in `rig_core::session_wire` and used by both crates. That covers the create request and its `WorkdirSpec`, the session JSON every route answers and its `SessionFs`, and the attach and shell info. A field added, renamed or defaulted on any of them is one edit, and each shape's JSON is pinned by a test, so a serde attribute change fails the build. Every existing route path, scope, status code and response byte stays as it is today.

**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md` (merged, spec MR !170).

**Delivery shape:** medium · epic+tasks · the five steps approved on spec !170, in order: pin today's session JSON, move `WorkdirSpec` and `SessionWork`, add the create request DTO, add the response view and switch the handlers, add `AttachInfo`. The response-view step lands as two tasks, so the record/view parity test merges before any task switches a handler.

## Problem and evidence

The CLI and the runtime each spell the session HTTP contract by hand. `rig-cli/src/runtime/session.rs` declares `WorkdirSpec`, `SessionFs`, `RuntimeSession`, `CreateSession` and `AttachInfo`. `rig-runtime-core/src/schemas.rs`, `session.rs`, `session_fs.rs` and `rig-runtime/src/sessions.rs` declare the same fields again as server types and `serde_json::json!` bodies. Nothing makes the two spellings agree, and they already do not:

- `WorkdirSpec` is a literal copy. The CLI spells the field `r#ref`, the runtime spells it `git_ref` with `rename = "ref"`, and only the runtime copy sets `deny_unknown_fields`.
- The CLI's `CreateSession` sends `image` from `rig run` and `rig session create`, and the runtime's `CreateSessionBody` never declares or reads it. The runtime accepts `env`, which the CLI type has no field for.
- `RuntimeSession` declares a `transfer` field no runtime response carries. The CLI's `SessionFs` is the runtime's nine-field struct trimmed to four, while the CLI also parses that same type out of the ACP `_meta.rig` object and the `_rig/session_fs` notification, which carry only `homeDir`, `workdirHostPath` and `guestWorkdir`.
- `AttachInfo` mirrors the keys `socket_info_with` builds with `serde_json::json!`. Both the attach and shell info routes go through it, so a key rename there is a runtime 200 and a CLI deserialize failure.
- A session JSON is not one route. The list, by-id, by-name, create, suspend, resume, stop and overlay-import handlers all answer a `SessionRecord`. Switching only the read handlers would leave new record fields landing on the write routes and missing from the read ones.

## What the epic delivers

The session wire types live once in `rig_core::session_wire` and both crates use them. Before any type moves, today's JSON is pinned: the session response bodies, the create request, each `WorkdirSpec` kind, and the attach and shell info bodies, so a DTO move that changes a byte fails a test in the diff.

Then `WorkdirSpec` and `SessionWork` move to `rig_core::session_wire`, one strict per-kind workdir enum and one work object, with the CLI's `r#ref` copy deleted and the runtime's `SessionSpec` and record holding the shared types. `CreateSessionRequest` follows: the union of the CLI and runtime create bodies, with `name`, `agent`, `backend`, `work`, `workdir`, `guestWorkdir`, `env`, `workspace` and `pull`. The CLI builds that type and the runtime parses it into its `SessionSpec`, so a caller's request and the CLI's request are one struct. `image` leaves the CLI request. Unknown top-level request fields stay ignored. A `workdir` that fails the strict per-kind parse still leaves the session with the default persistent workdir and the same 201, as today, rather than turning into a 422.

Then `SessionView` and `SessionFsView` join the same module with a conversion from `SessionRecord` that destructures the record without a rest pattern, so a new record field fails compilation until the view and its default are decided. The view carries every field the record serializes today with the same camelCase names and the same `skip_serializing_if` omissions, the flattened extras map, and the shared `SessionFsView` with all nine fields. The nested objects the record serializes (`work`, `sandbox`, `lifecycle`, `acp`, `pendingTurn`) have shared shapes too, so the view in `rig-core` names no runtime type. The secret fields (`env`, `envSealed`, `bag`, `bagSealed`) are not in the view. `SessionFsView` still parses the four-key `_meta.rig` and `_rig/session_fs` objects the CLI reads, and an absent `guestWorkdir` keeps today's meaning. A parity test serializes a `SessionRecord` and its `SessionView` conversion to `serde_json::Value` and asserts equality for fixtures with absent options, populated options, nix overlay fs fields, flattened extras and a record carrying secrets. That test and the view merge before any handler changes. In the next task every handler that answers a session JSON switches to the view, and the CLI reads the same view everywhere, so `RuntimeSession` with its unused `transfer`, and the trimmed `SessionFs`, are gone.

Last, the attach and shell info routes serialize the shared `AttachInfo` struct instead of a `json!` body. Every key the body carries today stays present, including `null` for an absent `name`, `note` or `tty`, `mode` stays `"tty"` on both routes, and a not-live session still answers 409. The CLI deserializes that same struct on both routes.

No compatibility shims survive: a mirror type may be re-exported inside the one task that moves it, and is deleted in that task.

## Out of scope

- Moving or reorganizing the runtime route modules; the session handlers already live in `rig-runtime/src/sessions.rs`.
- Any change to a route path, scope, status code or response shape, including session fields the CLI does not read.
- The TypeScript client's hand-written types in `client/src/index.ts`.
- Sharing domain or persistence types (`SessionRecord`, `SessionSpec`, `SessionFs`, `SessionStatus`) across products; only the HTTP shapes move.
- Generated OpenAPI clients or a new schema dependency.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | Pin today's session wire JSON | — | Characterization tests pin the exact JSON of today's session responses, create requests, `WorkdirSpec` kinds and attach/shell bodies, and the 409 for a stopped session, so a byte changed by a later task fails in the diff |
| 2 | One shared `WorkdirSpec` and `SessionWork` | 1 | both crates construct and parse the shared types in `rig_core::session_wire`; each workdir kind keeps its strict parse; the CLI's `r#ref` copy is gone; every pin from task 1 still passes |
| 3 | One shared create-session request | 2 | the CLI builds `CreateSessionRequest` and stops sending `image`; the runtime parses it into the same `SessionSpec` as today; `env` is on the shared type; a malformed `workdir` still yields 201 with the default persistent workdir |
| 4 | One shared session response view, with the parity test | 2 | `SessionView` and `SessionFsView` live in `rig_core::session_wire`; the `SessionRecord` conversion destructures without a rest pattern; the parity test proves record and view serialize equally apart from the omitted secrets; no handler has switched yet |
| 5 | Session routes answer the shared view, and the CLI reads it | 4 | list, by id, by name, create, suspend, resume, stop and overlay import serialize `SessionView` byte-identically with no secret key and all nine fs fields; the CLI reads that same view, has no `transfer` field, and still syncs from `_meta.rig` and `_rig/session_fs` |
| 6 | Attach and shell info come from one shared struct | 2 | `attachInfo` and `shellInfo` serialize `AttachInfo` with the same keys, `null`s and `mode`, and the CLI deserializes it; a stopped session still answers 409 |

The rows are in the approved order. Tasks 3, 4 and 6 all use the `session_wire` module task 2 creates, so their hard blockers are 2 and 4. The sequence still fixes the merge order: the JSON pins land first, the request DTO before the response view, the view and its parity test before any handler switches, and `AttachInfo` last. Task 4 adds the view and the parity proof without touching a handler; task 5 is the only task that moves the session response paths, and it switches every one of them with the CLI in the same change.

## Risks that shape the split

- **Nothing moves before the pins.** Task 1 is the guard for every later task. A serde attribute, field name or null-vs-absent change in tasks 2 to 6 has to fail a test that already exists, not a test written alongside the change it would excuse.
- **Response bytes are the contract, and there are more routes than the GETs.** The parity test lands in task 4, before any handler changes. Task 5 then switches every session-answering handler, and the pin tests and existing route tests must stay green. The secret fields must stay out of the view, and a route test must assert that no session response body carries `env`, `envSealed`, `bag` or `bagSealed`, because a view that accidentally copies one of them leaks a session's credentials over HTTP.
- **Invalid `workdir` on create is accepted today.** `CreateSessionBody.workdir` is a raw `Value` and `parse_workdir_spec` returns `None` on an unknown kind or an unknown field inside a kind, so the runtime answers 201 and gives the session the default persistent workdir. Typing the request field plainly would turn that into a 422. Task 3 owns keeping today's answer while still giving each valid kind one strict parse.
- **`SessionFsView` serves two shapes.** A session response always emits all nine fs fields, including nix overlay paths and `materializePath`. The ACP `_meta.rig` object and `_rig/session_fs` notification carry the four fields only, and older runtimes omit `guestWorkdir`, which today means "unknown, keep syncing". The view and its parity test land in task 4; task 5 switches the CLI's response and `_meta.rig` parsing to it and must default the omitted fields and keep the absent-`guestWorkdir` path behaving as it does, or `rig acp` file sync breaks against older runtimes.
- **The view cannot name runtime types.** `SessionRecord` serializes `work`, `sandbox`, `lifecycle`, `acp` and `pendingTurn`, which live in `rig-runtime-core`. Task 4 has to give the view shared counterparts for the ones it carries, and the parity fixtures must populate each so a shape mismatch fails the test.
- **CLI callers of the old types.** `RuntimeSession`, `SessionFs` and `CreateSession` are used across `rig-cli` (attach, run, session, overlay, acp relay), and the CLI compares `status` to lowercase string literals in four commands. Task 5 replaces the type in place in one change, so the CLI never carries both and the status comparisons keep working.
- **`AttachInfo` key presence.** `json!` emits `null` for an absent `name`, `note` or `tty`. A struct that skips serializing `None` drops keys the CLI tolerates but other callers may read as present. Task 6's JSON pin covers a live session with a tty and missing name or note, and one with a tty absent.

## Acceptance criteria

- Given a maintainer adds a field to a create request or a session response, when they edit `rig_core::session_wire` and build both manifests, then both crates compile against it with no second declaration to find.
- Given the CLI runs `rig run` or `rig session create`, when the request lands, then the session has the same name, agent, backend, work, workdir, guest workdir, workspace and pull as today, and a request carrying `env` from the web form or a trigger still gives the session that env.
- Given a create request whose `workdir` has an unknown kind or an unknown field, when the runtime handles it, then it still answers 201 and the session gets the default persistent workdir.
- Given a `SessionRecord` fixture and its `SessionView` conversion, when both are serialized, then the JSON is equal apart from the omitted `env`, `envSealed`, `bag` and `bagSealed`.
- Given any route that answers a session JSON (list, by id, by name, create, suspend, resume, stop, overlay import), when the epic is done, then the body is byte-identical to today's, carries no `env`, `envSealed`, `bag` or `bagSealed` key, and its `fs` object carries every field the runtime emitted before.
- Given a CLI command that reads a session (`rig session list`, `rig attach`, `rig run`, and `rig acp` file sync from `_meta.rig` or `_rig/session_fs`), when the runtime answers, then the CLI reads the shared view, `transfer` is not a field, and an older runtime's omitted `guestWorkdir` takes the same sync path it takes today.
- Given the attach or shell info route, when the session is live with or without a tty, then the body carries every key it carries today with the same `null`-vs-value form and `mode` `"tty"`; when the session is not live, then it still answers 409.
- Given a serde attribute on any shared DTO changes, when the tests run, then a JSON assertion fails in the diff.
- Given the epic is done, then no `WorkdirSpec`, `CreateSession`, `RuntimeSession`, `AttachInfo` or CLI `SessionFs` mirror remains in either crate outside `rig_core::session_wire`.

## Proof

- `mbx test` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml` green, including the characterization pins, the parity test and the existing route tests in `rig-runtime/src/sessions.rs`, `rig-cli/tests/cli_session_create.rs` and the ACP relay tests.
- `mbx clippy --all-targets -- -D warnings` and `cargo fmt --all -- --check` for both manifests, as the CI `test` job runs them.
- Commit history showing the pins merged before the first DTO move, and the parity test merged before the first handler switch.
- Parity test output showing a record fixture and its view equal as `serde_json::Value` across absent options, populated options, nix overlay fs fields and flattened extras, and a secrets fixture equal with `env`, `envSealed`, `bag` and `bagSealed` absent.
- A route test output showing a session response body has no `env`, `envSealed`, `bag` or `bagSealed` key, and the list, by-id, by-name, create, suspend, resume, stop and overlay-import bodies unchanged.
- Request fixture output: a CLI-shaped request and a web-form-shaped request with `env` parse to equal `SessionSpec` values, and a request with an unknown workdir kind answers 201 with the default persistent workdir.
- Attach and shell JSON pin output for live and stopped sessions, showing all keys present with their `null`s and `mode` `"tty"`.
- A search for the mirror type names showing only the `rig_core::session_wire` declarations remain.

## Open decisions

None blocking the split. Which `SessionView` and `SessionFsView` fields carry `#[serde(default)]` is the developer's call, provided the CLI's existing response and `_meta.rig` fixtures still deserialize and response bytes do not change. How task 4 represents the nested record objects in `session_wire` is also the developer's call, provided the view names no runtime type and the parity fixtures pin each populated shape.
