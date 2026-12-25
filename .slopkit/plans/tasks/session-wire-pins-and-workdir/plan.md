---
title: One shared WorkdirSpec and SessionWork, with today's session wire JSON pinned
status: "status::draft"
kind: task
parent: session-wire-schema
spec: janitor-session-wire-schema
source_mr_iid: 174
split_from_mr_iid: 174
mr_iid: 207
---
# Task: One shared WorkdirSpec and SessionWork, with today's session wire JSON pinned

**Outcome:** `rig_core::session_wire` owns `WorkdirSpec` and `SessionWork`, and both crates construct and parse them; each workdir kind keeps its strict parse; the CLI's duplicate enum is gone. In the same change, the exact JSON of today's session responses, create requests, workdir kinds, attach and shell bodies, and the 409 for a stopped session is pinned by tests that exist before the later tasks move the wire types.
**Spec:** `.slopkit/specs/janitor-session-wire-schema/SPEC.md`, Implementation decisions (`session_wire`, `WorkdirSpec`) and Testing decisions (characterization tests first).
**Epic:** `.slopkit/plans/epics/session-wire-schema/plan.md`, tasks 1 and 2.

## Problem and evidence

`WorkdirSpec` is declared twice and the copies already differ:

- `runtime-rs/crates/rig-runtime-core/src/schemas.rs:7` is tagged by `kind` in lowercase, sets `deny_unknown_fields`, and spells the Clone arm's ref field `git_ref` with `rename = "ref"`. `parse_workdir_spec` deserializes through it.
- `rig-cli/src/runtime/session.rs:8` has the same three arms, no `deny_unknown_fields`, and spells the field `r#ref`.

Only the runtime's copy is strict; the CLI's accepts a typo'd field. Both compile, so nothing notices when one gains an arm, renames a key or changes a default. The CLI builds one in `rig run` and `rig session create`; the runtime parses it in `create_session` (`runtime-rs/crates/rig-runtime/src/sessions.rs:121`) and holds it on `SessionRecord` and `SessionSpec`.

`SessionWork` exists only on the runtime side (`runtime-rs/crates/rig-runtime-core/src/session.rs:79`). The CLI builds `{ "prompt": … }` as an untyped `serde_json::json!` at `rig-cli/src/cli/commands/session.rs:254` and reads a session's `work` as `Option<serde_json::Value>` (`rig-cli/src/runtime/session.rs:56`), so a work object's keys have no declaration on the CLI side at all.

Nothing pins the wire bytes of any session shape today. The workdir tests in `schemas.rs` assert the three valid parses and two rejects, not the JSON they serialize to (`"ref"`, not `"git_ref"`; absent options omitted). Existing route and CLI tests assert selected fields, so a renamed key, a changed `skip_serializing_if` or a new `null` would still pass. Four more shapes move in the rest of this epic; without a pin that lands before them, a serde change is excused by a test edited in the same MR.

## In scope

- A `rig_core::session_wire` module in `rig-core` holding the shared `WorkdirSpec` and `SessionWork`. `WorkdirSpec` is the runtime's strict form: tagged by `kind`, lowercase, `deny_unknown_fields`, the Clone ref serialized as `ref`, `ref` and `depth` omitted when absent. `SessionWork` carries `prompt` and `context` with the same camelCase names and omissions.
- The runtime's two copies are deleted and the CLI's copy is deleted; both crates name the shared types. A re-export inside this MR is allowed; nothing of the old declarations survives the merge.
- The CLI constructs the shared `WorkdirSpec` where it sends one and the shared `SessionWork` where it builds or reads work, instead of an untyped `Value`.
- Characterization pins, written in this MR, that fail if any of today's session wire JSON changes:
  - a session response body as the runtime serializes it today: every field of a populated record, camelCase names, `skip_serializing_if` omissions, flattened extras, and all nine `fs` fields including the nix overlay paths and `materializePath`;
  - the create request as the CLI sends it and as the web form or trigger sends it (with `env`), each `WorkdirSpec` kind with each optional key omitted and present, and a body with an unknown workdir kind or an unknown field inside a kind;
  - the attach and shell bodies of a live session with a tty and absent `name` and `note`, of a live session with no tty, and the 409 body of a stopped session.
- The pins live where the later tasks will run them, so a change to a shared type's serde attributes fails in the diff of the task that makes it.

## Out of scope

- Moving `CreateSession`, `SessionFs`, `RuntimeSession` or `AttachInfo`. Tasks 2 to 5.
- Changing what the runtime does with a workdir or a work object: same parse, same defaults, same refusal of a host workdir for a non-administrative caller.
- Making the CLI's create request carry `env` or drop `image` (task 2), or switching any route's response type (task 4).

## Risks and unknowns

**The pins are a guard only if they land first.** The epic put them in a step ahead of the first move. A tests-only MR is not an independently reviewable end-to-end change, so this split lands the pins in the MR that makes the first move. The pins for the create request, the session response and attach/shell still land before the tasks that move those shapes; only the workdir JSON is pinned in the same MR that moves it. Check: after this MR merges, changing a serde attribute on `WorkdirSpec` or on the create request or response pins fails a test the next task does not edit.

**Typing the CLI's `work` field could start refusing an older runtime's object.** The CLI parses `work` as `Value` today, so it has no opinion. Replacing it with the shared `SessionWork` must not error on a work object with an unknown key or an unusual `context`. Check: a fixture with an unknown key inside `work` still deserializes. Fallback: `SessionWork.context` stays `Option<Value>`.

**The CLI's Clone arm rename is the one wire-visible edit.** The merged type is the runtime's, so the CLI's builder renames its field to reach it. The serialized key must stay `ref`. Check: the workdir pin compares the CLI-built JSON byte for byte.

**Pinned values must be today's output, not hand-written JSON.** If a pin is copied instead of produced by the code it guards, it proves nothing. Check: the attach/shell and session-response pins serialize the production values or call the production handler; the create-request pin parses through the production parser.

## Dependencies

None. This is the first task and creates `rig_core::session_wire`, which tasks 2 to 5 use.

## Approach

Put the module in `rig-core` beside `session` and `registry`; both crates already depend on it and `rig-runtime-core` can name it without a new dependency. Keep the runtime's strict copy as the single declaration: it is the one whose parse behaviour `create_session` relies on. Delete the old declarations in the same MR rather than leaving a re-export behind it.

Write the pins as JSON assertions over values the production code builds or serializes: a `SessionRecord` through its existing serde impl, the create body through the runtime's parser, `socket_info_with`'s response, and the real session route where a route test already exists. Seal each pin as an exact `serde_json::json!` equality so any added or dropped key fails.

## Acceptance criteria

- Given a change to a `WorkdirSpec` arm or field in `rig_core::session_wire`, when both crates build, then both see the same declaration and no second copy exists in either crate.
- Given the JSON `{"kind":"host","path":"/x","extra":1}`, `{"kind":"nope"}`, or `{"kind":"clone","url":"u","ref":"main","depth":0}`, when the runtime parses it, then the first two are refused and the third is the clone kind with its ref and depth.
- Given a `WorkdirSpec::Clone` with a ref and no depth, when it is serialized, then the ref key is `ref` and `depth` is absent; with no ref and no depth both keys are absent.
- Given the CLI builds work from `--prompt` or reads a session's work, when it holds the shared `SessionWork`, then the JSON is `{"prompt": …}` as today and a work object with an unknown key still parses.
- Given today's session response body, create request, workdir kind JSON, attach body, shell body and stopped-session 409, when the pinned tests run, then each asserts the exact JSON, and changing a key name, an omission or a default on a pinned shape fails one of them.
- Given every existing route and CLI test, when this lands, then it passes unchanged.

## Proof

- `mbx test` for `runtime-rs/Cargo.toml` and `rig-cli/Cargo.toml`, plus `mbx clippy --all-targets -- -D warnings` and `cargo fmt --all -- --check`, as the CI `test` job runs them.
- The pin tests' output showing the four pinned JSON shapes.
- A note in the MR that flipping one serde attribute on `WorkdirSpec` fails the workdir pin (reverted before push).
- `rg 'enum WorkdirSpec|struct SessionWork' runtime-rs rig-cli` showing only the `rig_core::session_wire` declarations.

## Open decisions

- Whether the CLI reads `work` as the shared `SessionWork` everywhere or keeps an untyped fallback for an unusual `context` is the developer's call; the wire bytes stay as today.
