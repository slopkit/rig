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

The CLI's `CreateSession` (`rig-cli/src/runtime/session.rs:82`) and the runtime's `CreateSessionBody` (`runtime-rs/crates/rig-runtime/src/sessions.rs:74`) declare the same request twice and already disagree:

- The CLI sets `image` in `rig run` (`rig-cli/src/cli/commands/run.rs:652`) and `rig session create` (`rig-cli/src/cli/commands/session.rs:249`). `CreateSessionBody` has no such field, so serde ignores it: the CLI sends a key the runtime never reads.
- The runtime accepts `env` on `POST /v1/sessions`, which the npm client sends (`client/src/index.ts`, `client/tests/client.test.ts`) and the create route tests use. The CLI's type has no field for it, so a CLI caller cannot send one. The web form and triggers construct `SessionSpec` directly and never go through this body.
- `work` is an untyped `serde_json::Value` on the CLI and the typed `SessionWork` on the runtime.
- `workdir` is a typed `WorkdirSpec` on the CLI and a raw `serde_json::Value` on the runtime, run through `parse_workdir_spec` at `sessions.rs:121`. That returns `None` for an unknown kind or an unknown field inside a kind, and `create_session` then creates the session with the default persistent workdir and answers 201.

A field added to one copy leaves the other stale and no build fails. Once !207 has moved `WorkdirSpec` and `SessionWork` into `rig_core::session_wire` and pinned today's create-request JSON, any drift between the two bodies fails a test.

## In scope

- `CreateSessionRequest` in `rig_core::session_wire`, the union of the two current bodies: `name`, `agent`, `backend`, `work` (the shared `SessionWork`), `workdir`, `guestWorkdir`, `env`, `workspace` and `pull`. CamelCase keys as today, absent options omitted on serialize, optionals still accepted absent or null on parse, `image` not a field.
- The CLI builds `CreateSessionRequest` for `rig run` and `rig session create` and sends no `image`.
- The runtime parses `CreateSessionRequest` in place of its own body and produces the same `SessionSpec` values as today, `env` included.
- Unknown top-level request fields stay ignored.
- A `workdir` whose kind or inner field is unknown still yields 201 and a session with the default persistent workdir; a missing `workdir` behaves as today.
- Every validation and status code in `create_session` stays as today: the host-workdir refusal for a non-administrative caller, the workspace refusal on a root runtime, the refused-env 400, the agent-scope 403 and the create 201 and 409 paths.

## Out of scope

- What `create_session` does after it has the spec: `SessionSpec`'s runtime-only fields (`home_seed`, `bag`, `creator_token`, `trigger_key`), the stored session and the response.
- The session response view and the CLI's read type (tasks 4 and 5, !209 and !210).
- `AttachInfo` (task 6).
- Switching the web form or trigger creation onto `CreateSessionRequest`; both build `SessionSpec` directly.
- Adding a CLI flag that sends `env`. The field is on the shared type so a caller that has one can send it.
- The TypeScript client's hand-written types.

## Risks and unknowns

**Typing `workdir` plainly turns a 201 into a 422.** Today a malformed workdir is mapped to `None` after deserialization; a request type whose `workdir` field deserializes straight into the strict `WorkdirSpec` makes serde reject the whole body. Check: a create request with `{"workdir":{"kind":"nope"}}` or `{"workdir":{"kind":"host","path":"/x","extra":1}}` answers 201 and the session has the default persistent workdir. Fallback: carry `workdir` in the request type as a JSON value and convert it through the one strict parser, mapping a failure to absent.

**`image` removal at the CLI call sites.** Only the two builders set `image`; the runtime never read it. Check: the !207 create-request pin for the CLI-shaped body has no `image` key after this and is otherwise byte-identical, and the `rig run` stub test (`rig-cli/tests/cli_run.rs`) still sees the same create body. Also check no reader of the field remains.

**`env` can carry credentials.** The npm client puts `KIT_TOKEN_OPERATOR` in `env`, and the runtime refuses a create request whose `env` names a runtime or provider secret with 400. Putting `env` on the shared type must keep that 400 and must not print env values: `CreateSession` derives `Debug` today and has no `env`, while a `Debug` derive on the shared type would print tokens in any log or panic. Check: a request whose `env` names a refused secret still answers 400, and formatting a request carrying `env` with `Debug` does not contain the value (or the type has no `Debug`). Secret values never reach logs.

**`SessionSpec` carries fields no request names.** `home_seed`, `bag`, `creator_token` and `trigger_key` are filled by `create_session` from the caller and the request path, not from the body. The shared request must not grow them, and the mapping must keep filling them as today. Check: the existing create route test for a JWT caller's bag (`a_jwt_token_carries_its_bag_into_the_sessions_it_creates`) still passes.

**A stricter shared type would refuse today's callers.** The current body ignores unknown top-level keys, accepts absent optionals and accepts explicit `null` for them. Check: a create request with an unknown top-level key still answers 201, and a fixture carrying the exact JSON the npm client test posts (`client/tests/client.test.ts`) still parses. Fallback: keep `deny_unknown_fields` off the request and keep the omission rule on every optional field.

## Dependencies

Blocked by !207 (epic tasks 1 and 2): it creates `rig_core::session_wire` with the shared `WorkdirSpec` and `SessionWork` and pins today's create-request JSON. This task can run in parallel with !209 (task 4, the response view), which touches neither the create request nor the CLI. It must merge before !210 (task 5, session routes and CLI read view), because both edit `rig-cli/src/runtime/session.rs` and the CLI create path.

## Approach

One shared `CreateSessionRequest` in `rig_core::session_wire`, deserialized by the runtime and serialized by the CLI, carrying the union of today's fields and nothing runtime-only. Map it to `SessionSpec` in one place beside `create_session`'s existing parsing so each request field has one destination, and keep the request validations (agent scope, refused env, host workdir, workspace) before the mapping as they are.

Keep the tolerant workdir by having the request carry `workdir` as a JSON value and convert it through the one strict `WorkdirSpec` parser, as the runtime does today. Rejected: a custom serde deserializer that turns a bad `workdir` into `None` inside the request type, which mixes a parse failure with an absent field and hides which one happened.

Delete both old declarations in this MR and let the CLI's client call take the shared type; no compatibility shim survives.

## Acceptance criteria

- Given `rig run` or `rig session create` creates a session, when the request lands, then the session has the same name, agent, backend, work, workdir, guest workdir, workspace and pull as today, and the serialized request carries no `image` key.
- Given a CLI-shaped create request and a JSON create request carrying `env` (the npm client's shape), when the runtime handles each, then the fields they share reach the session equal to today and the `env` reaches the session.
- Given a create request with `workdir` absent, or with a workdir whose kind or inner field is unknown, when the runtime handles it, then it answers 201 and the session has the default persistent workdir.
- Given a create request with an unknown top-level key, when the runtime handles it, then the key is ignored and the session is created as today.
- Given a create request whose `env` names a runtime or provider secret, when the runtime handles it, then it answers 400 with the refusal and creates no session.
- Given a non-administrative caller sends a host workdir, or a workspace on a root runtime, when the runtime handles it, then it still answers 403 as today.
- Given either crate is searched for a create-body declaration, then only `rig_core::session_wire::CreateSessionRequest` remains.
- Given the !207 pins, when this lands, then the create-request pin asserts the same bytes apart from the removed `image` key on the CLI request.

## Proof

- CI's `test` job commands pass for both manifests: `mbx test --manifest-path rig-cli/Cargo.toml`, `mbx test --manifest-path runtime-rs/Cargo.toml`, `mbx clippy --manifest-path <manifest> --all-targets -- -D warnings` and `cargo fmt --manifest-path <manifest> --all -- --check`.
- Test output showing a CLI-shaped and an npm-client-shaped request parse to equal `SessionSpec` fields with the env present, a malformed workdir answering 201 with the default persistent workdir, an unknown top-level key ignored, and a refused env key answering 400.
- The !207 create-request, workdir and response pins passing, with the CLI create-request pin showing the removed `image` key and nothing else changed.
- The existing create route tests in `runtime-rs/crates/rig-runtime/src/sessions.rs` passing, including the JWT bag test and the agent-scope refusal.
- `rg 'struct CreateSession' runtime-rs rig-cli` showing only `CreateSessionRequest` in `rig_core::session_wire`.
- Formatting a request carrying `env` with `Debug`, if the type derives `Debug`, does not print the value.

## Open decisions

None.
