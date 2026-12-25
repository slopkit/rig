---
title: One create-session request type for the CLI and the runtime
status: "status::draft"
kind: task
parent: session-wire-schema
spec: janitor-session-wire-schema
source_mr_iid: 174
split_from_mr_iid: 174
mr_iid: 208
---
# Task: One create-session request type for the CLI and the runtime

**Outcome:** `rig_core::session_wire::CreateSessionRequest` is the one declaration of `POST /v1/sessions`; the CLI builds it and sends no `image`, the runtime parses it into the same `SessionSpec` as today, `env` is on the shared type, and a malformed `workdir` still answers 201 with the default persistent workdir.
**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md`, Implementation decisions (`CreateSessionRequest`) and Testing decisions (a CLI-shaped and a runtime-shaped request parse to equal specs).
**Epic:** `.slopkit/plans/epics/session-wire-schema/plan.md`, task 3.

## Problem and evidence

The CLI's `CreateSession` (`rig-cli/src/runtime/session.rs:70`) and the runtime's `CreateSessionBody` (`runtime-rs/crates/rig-runtime/src/sessions.rs:74`) declare the same request twice and already disagree:

- The CLI sets `image` in `rig run` and `rig session create` (`rig-cli/src/cli/commands/session.rs:251`); `CreateSessionBody` has no such field, so serde ignores it. The CLI sends a field the runtime never reads.
- The runtime accepts `env` (`CreateSessionBody.env`, used by triggers, the web form and the npm client); the CLI's type has no field for it, so a CLI caller cannot send one.
- `work` is an untyped `serde_json::Value` on the CLI and the typed `SessionWork` on the runtime.
- `workdir` is a typed `WorkdirSpec` on the CLI and a raw `serde_json::Value` on the runtime, run through `parse_workdir_spec` at `sessions.rs:121`. That returns `None` for an unknown kind or an unknown field inside a kind, and `create_session` then creates the session with the default persistent workdir and answers 201.

A field added to one copy leaves the other stale and no build fails. The pins from task 1 already fix today's create-request bytes, so any drift here shows as a failing pin.

## In scope

- `CreateSessionRequest` in `rig_core::session_wire`: the union of the two current bodies with fields `name`, `agent`, `backend`, `work` (the shared `SessionWork`), `workdir`, `guestWorkdir`, `env`, `workspace`, `pull`. CamelCase keys as today, absent options omitted as today, `image` not a field.
- The CLI builds that type for `rig run` and `rig session create` and sends no `image`.
- The runtime's `CreateSessionBody` is replaced by the shared type and produces the same `SessionSpec` values as today, including `env` from a web form or trigger body.
- Unknown top-level request fields stay ignored.
- A `workdir` whose kind or inner field is unknown still yields a session with the default persistent workdir and the same 201; a missing `workdir` behaves as today.
- The host-workdir refusal for a non-administrative caller and every other validation and status code in `create_session` stay as they are.

## Out of scope

- What `create_session` does after it has the spec, including the session it stores and answers.
- The session response type and the CLI's read type (tasks 3 and 4).
- `AttachInfo` (task 5).
- Adding a CLI flag that sends `env`. The field is on the shared type so a caller that has one can send it.
- The TypeScript client's hand-written types.

## Risks and unknowns

**Typing `workdir` plainly turns a 201 into a 422.** Today a malformed workdir is mapped to `None` after deserialization; a request type whose `workdir` field deserializes straight into `WorkdirSpec` makes serde reject the body. Check: a request with `{"workdir":{"kind":"nope"}}` answers 201 and the session has the default persistent workdir. Fallback: carry `workdir` in the request type as a value that the strict per-kind parser converts, mapping a failure to absent.

**`image` removal at the CLI call sites.** Confirm the two builders and any test that constructs the type; the runtime never read the field, so no runtime behaviour moves. Check: the task 1 create-request pin for the CLI-shaped body has no `image` key after this, and the body is otherwise identical.

**`SessionSpec` carries fields no request names.** `home_seed`, `bag`, `creator_token` and `trigger_key` are filled by `create_session` from the caller and the request path, not from the body. The shared request must not grow them, and the mapping to `SessionSpec` must keep filling them as today. Check: an existing create route test for a JWT caller's bag or a trigger key still passes.

## Dependencies

Blocked by task 1, which creates `rig_core::session_wire` and the shared `WorkdirSpec` and `SessionWork`. Task 3 is independent and may run in parallel. In merge order this lands before task 4, because both change the CLI's create path in `rig-cli/src/runtime/session.rs` and the create commands.

## Approach

One shared request type, deserialized by the runtime and serialized by the CLI, carrying the union of today's fields and nothing runtime-only. Map it to `SessionSpec` in one place beside `create_session`'s existing parsing so each request field has one destination.

Keep the tolerant workdir by having the request carry `workdir` as a JSON value and convert it through the one strict `WorkdirSpec` parser, as the runtime does today. Rejected: a custom serde deserializer that turns a bad `workdir` into `None` inside the request type, which mixes a parse failure with an absent field and hides which one happened.

## Acceptance criteria

- Given `rig run` or `rig session create`, when the request lands, then the session has the same name, agent, backend, work, workdir, guest workdir, workspace and pull as today, and the request carries no `image` key.
- Given a CLI-shaped create request and a web-form-shaped request carrying `env`, when each is parsed into a `SessionSpec`, then the fields they share are equal and the env reaches the session.
- Given a create request whose `workdir` has an unknown kind or an unknown field inside a kind, when the runtime handles it, then it answers 201 and the session has the default persistent workdir.
- Given a create request with an unknown top-level key, when the runtime handles it, then the key is ignored and the session is created as today.
- Given either crate is searched for its own create-body declaration, then only `rig_core::session_wire::CreateSessionRequest` remains.
- Given the pins from task 1, when this lands, then the create-request pin asserts the same bytes apart from the removed `image` key on the CLI request.

## Proof

- `mbx test` for both manifests, clippy and fmt, as CI runs them.
- Test output showing a CLI-shaped and a web-form-shaped request parse to equal `SessionSpec` fields, and a malformed-workdir request answering 201 with the default persistent workdir.
- The task 1 create-request, workdir and response pins passing.
- `rg 'struct CreateSession' runtime-rs rig-cli` showing only the shared type.

## Open decisions

None.
