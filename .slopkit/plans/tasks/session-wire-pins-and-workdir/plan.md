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
# One shared WorkdirSpec and SessionWork, with today's session wire JSON pinned

**Outcome:** `WorkdirSpec` and `SessionWork` are declared once in `rig_core::session_wire`, and both the CLI and the runtime construct and parse those declarations; each workdir kind keeps today's strict parse and the CLI's duplicate enum is gone. The same MR pins today's session wire JSON — the session response body and list envelope, the create request, every workdir kind, the attach and shell bodies, and the plain-text 409 for a stopped session — before any later task moves those shapes.
**Spec:** [`.slopkit/specs/janitor-session-wire-schema/SPEC.md`](../../../specs/janitor-session-wire-schema/SPEC.md), Implementation decisions (`session_wire`, `WorkdirSpec`) and Testing decisions (characterization tests first).
**Epic:** [`.slopkit/plans/epics/session-wire-schema/plan.md`](../../epics/session-wire-schema/plan.md), tasks 1 and 2.

## Problem and evidence

`WorkdirSpec` is declared twice and the copies already differ:

- `runtime-rs/crates/rig-runtime-core/src/schemas.rs:7` is tagged by lowercase `kind`, sets `deny_unknown_fields`, and spells the Clone arm's ref field `git_ref` with `rename = "ref"`; `depth` and the ref omit when absent. `parse_workdir_spec` deserializes through it.
- `rig-cli/src/runtime/session.rs:8` has the same three arms, no `deny_unknown_fields`, and spells the field `r#ref`.

Only the runtime's copy is strict; the CLI's accepts a typo'd field. Both compile, so nothing notices when one gains an arm, renames a key or changes a default. The CLI builds one in `rig run` and `rig session create`; the runtime parses it in `create_session` (`runtime-rs/crates/rig-runtime/src/sessions.rs:121`) and holds it on `SessionRecord` and `SessionSpec`. The create route's `workdir` is a raw `Value` run through `parse_workdir_spec`, so an unknown kind or an unknown field inside a kind is silently dropped and the session gets the default persistent workdir with a 201.

`SessionWork` exists only on the runtime side (`runtime-rs/crates/rig-runtime-core/src/session.rs:79`), and it reaches the wire twice: as `SessionRecord.work` and nested inside `PendingTurn.work`. The CLI builds `{ "prompt": … }` as an untyped `serde_json::json!` at `rig-cli/src/cli/commands/session.rs:254` and reads a session's `work` as `Option<serde_json::Value>` (`rig-cli/src/runtime/session.rs:63`), so a work object's keys have no declaration on the CLI side at all.

Nothing pins the wire bytes of any session shape today. The workdir tests in `schemas.rs` assert the three valid parses and two rejects, not the JSON they serialize to (`"ref"`, not `"git_ref"`; absent options omitted). Existing route and CLI tests assert selected fields, so a renamed key, a changed `skip_serializing_if` or a new `null` would still pass. Four more shapes move in the rest of this epic; without a pin that lands before them, a serde change is excused by a test edited in the same MR.

## In scope

- A `rig_core::session_wire` module in `rig-core` holding the shared `WorkdirSpec` and `SessionWork`. `WorkdirSpec` is the runtime's strict form: tagged by `kind`, lowercase, `deny_unknown_fields`, the Clone ref serialized as `ref`, `ref` and `depth` omitted when absent. `SessionWork` carries `prompt` and `context` with the same camelCase names and omissions.
- The runtime's `WorkdirSpec` and `SessionWork` declarations and the CLI's copy are deleted; both crates name the shared types directly. A transient re-export inside this MR is allowed; no mirror or re-export survives the merge.
- The CLI constructs the shared `WorkdirSpec` where it sends one and the shared `SessionWork` where it builds or reads work, instead of an untyped `Value`. The CLI's create request keeps its `image` field and still sends no `env` in this MR; that union is task 3.
- Characterization pins, written in this MR, that fail if any of today's session wire JSON changes:
  - a session response body as the runtime serializes it today, single and in the list envelope: every field of a minimal and a fully populated record, camelCase names, `skip_serializing_if` omissions, flattened extras, a populated `pendingTurn` with its nested work, and all nine `fs` fields including the nix overlay paths, `guestWorkdir` and `materializePath`; a record carrying non-empty `env`, `envSealed`, `bag`, `bagSealed` and `homeTokenSealed` asserting those keys and values never appear; the manager-redacted shape if a route produces it;
  - the create request as the CLI serializes it today (with `image`, without `env`), and a runtime create body carrying `env`, `work` with a prompt and context, `guestWorkdir`, `workspace`, `pull` and each `WorkdirSpec` kind, pinned through the route or its parser into the same session fields; a body with an unknown workdir kind or an unknown field inside a kind still answers 201 and gets the default persistent workdir;
  - each `WorkdirSpec` kind serialized with its optional keys omitted and present, Clone with and without ref and depth, plus the rejection of an unknown kind and of an unknown field inside a kind;
  - `SessionWork` serialized with prompt and context present and absent, and parsed with an unknown key inside the object;
  - the attach and shell bodies of a live session with a tty, of a live session with no tty, of a suspended live session, and the shell body with its `null` tty and note; the 409 status and exact plain-text body of a stopped session on both routes.
- Each pin lives where the later task that moves its shape runs it: the shared-type pins in `rig-core`, the record and route pins in the runtime crate, the CLI request and response-parse pins in `rig-cli`, so a serde edit fails in the diff of the task that makes it.
- The pins land as their own commit in this MR and pass against today's code; the commit that moves the declarations does not edit a pin assertion.

## Out of scope

- Moving `CreateSession`, `SessionFs`, `RuntimeSession` or `AttachInfo`. Tasks 3 to 6.
- Dropping `image` from the CLI's create request or adding `env` to it (task 3). The CLI's create body is pinned as today, with `image` present.
- Changing what the runtime does with a workdir or a work object: same parse, same defaults, same refusal of a host workdir for a non-administrative caller, and the same 201 with the default persistent workdir for a malformed workdir.
- Switching any handler to a response view (tasks 4 and 5) or building `AttachInfo` as a struct (task 6).
- The TypeScript client's hand-written types in `client/src/index.ts`. The web form and triggers build `SessionSpec` in-process rather than posting the HTTP create body, so they are not request-body pins.
- Any change to route paths, status codes or response shapes.

## Risks and unknowns

**A pin edited by the move excuses the change it should catch.** The pins are a guard only if they are green against today's code before the move and untouched by it. Check: the pins-only commit's test run, and a diff showing no assertion under a pin's test module changed in the move commit; flipping one serde attribute on `WorkdirSpec` or `SessionWork` fails its pin.

**An expected value copied from reading the code proves nothing.** The actual side of every pin must be a production serializer, parser or route response; the expected side must be the JSON observed from running that code before the move. Check: every pin calls production code, and the route pins drive the assembled router where a route exists rather than a hand-built response. Fallback: for a body builder such as `socket_info_with`, call it with production values and assert its JSON.

**Typing the CLI's `work` field could start refusing what it accepted.** The CLI accepts any JSON `work` today. With the shared `SessionWork`, serde ignores unknown keys inside the object and `context` stays `Value`. Check: a fixture work object with an unknown key still deserializes, and the runtime's own serialized work parses. Fallback: keep `context` typed as `Value`, never a map.

**Typing the runtime's create `workdir` early turns a 201 into a rejection.** `CreateSessionBody.workdir` is a raw `Value` today and `parse_workdir_spec` returns `None` on bad input. Swapping that field to the shared type now would make axum refuse the request. Check: the malformed-workdir pin still answers 201 with the default persistent workdir. This MR keeps the raw `Value` field; task 3 owns the typed request.

**The merged Clone field is the one wire-visible edit.** The merged type keeps the serialized key `ref`; the CLI's builder must reach it without changing the bytes. Check: the workdir pin compares the CLI-built JSON byte for byte and fails if the key becomes `git_ref` or `r#ref`.

**The 409 body is plain text, not JSON.** Both attach and shell answer `session <id> is stopped` as text. A pin that checks only the status misses a changed id or status word. Check: status `409` and the exact body text for each route.

**The attach and shell pins need state for `tty` and `note`.** The `tty` key comes from a seeded home `runtime.json`, the attach `note` is `"no agent process"` unless a process is registered, and the shell route always sends a null `tty` and a null `note`. Check: seed the home and status through the existing test support, and where process registration is not available, call the production body builder directly for that combination; the expected JSON still comes from running the current code. Fallback: pin the reachable route cases and the builder cases separately, matching the same keys and values.

**A secret could leak through the session response pin.** `env`, `envSealed`, `bag`, `bagSealed` and `homeTokenSealed` never serialize today, and the pin outlives this MR into the task that introduces `SessionView`. Check: the response pin uses a fixture with non-empty secret fields and asserts none of those keys and none of the fixture's secret values appear in the serialized body.

## Dependencies

None. This is the first task and creates `rig_core::session_wire`; tasks 3 to 6 depend on it, and their pins depend on these pins landing first.

## Approach

Put the module in `rig-core` beside `session` and `registry`; both crates already depend on `rig-core`, and `rig-runtime-core` can name it without a new dependency. Keep the runtime's strict `WorkdirSpec` as the single declaration: it is the one whose parse behaviour `create_session` relies on, and the CLI's looser copy has no behaviour worth keeping. `SessionWork` moves unchanged. Delete the old declarations in the same MR rather than leaving a re-export behind them.

Write the pins as exact `serde_json::json!` equalities over values the production code builds or serializes: record serialization for the response body and list envelope, the runtime's create route or parser for the request, the shared types' own serialization in `rig_core::session_wire`, the CLI's request type for the CLI body, and the attach and shell responses for their bodies and the 409. Seal each as an exact equality so any added, dropped or renamed key fails. Pin each shape beside the production code the later task will change.

Rejected: one shared crate holding every pin. Route pins need the runtime router and its test support, CLI pins need the CLI types, and each pin must fail in the diff of the task that edits its production side.

## Acceptance criteria

- Given a change to a `WorkdirSpec` arm or field in `rig_core::session_wire`, when both crates build, then both see the same declaration and no second copy exists in either crate.
- Given the JSON `{"kind":"host","path":"/x","extra":1}`, `{"kind":"nope"}`, or `{"kind":"clone","url":"u","ref":"main","depth":0}`, when the runtime parses it, then the first two are refused and the third is the clone kind with its ref and depth.
- Given a `WorkdirSpec::Clone` with a ref and no depth, when it is serialized, then the ref key is `ref` and `depth` is absent; with no ref and no depth both keys are absent; each other kind serializes with exactly its keys.
- Given the CLI builds work from `--prompt` or reads a session's work, when it holds the shared `SessionWork`, then the JSON is `{"prompt": …}` as today, and a work object with an unknown key still parses.
- Given today's session response body, both single and in the list envelope, when the pinned test runs, then the JSON is exact — camelCase keys, omitted options, flattened extras, all nine `fs` fields, nested `pendingTurn` work — and no secret key or value appears.
- Given today's create request as the CLI sends it, the serialized JSON is exact and still carries `image`; given an HTTP create body with `env`, work, each workdir kind, `guestWorkdir`, `workspace` and `pull`, the runtime produces the same session fields; given a body whose workdir has an unknown kind or field, the runtime still answers 201 with the default persistent workdir.
- Given an attach or shell call on a live session, the body is exact for a session with a tty, without a tty, suspended, and for the shell route; given a stopped session, both routes answer 409 with the exact text `session <id> is stopped`.
- Given every existing route and CLI test, when this lands, then it passes unchanged, and no pin assertion changed in the commit that moves the declarations.

## Proof

- `bash scripts/ci/rust-checks.sh` green, which runs `mbx clippy --all-targets -- -D warnings` and `cargo fmt --all -- --check` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, then `mbx test` for both manifests.
- The commit that adds only the pins passes on today's code; the move commit's diff touches no pin assertion.
- The pin tests' output showing the exact JSON for the response body, list envelope, each workdir kind, `SessionWork`, the CLI create body, the attach and shell bodies and the 409 text.
- A note in the MR that flipping one serde attribute on `WorkdirSpec` fails the workdir pin (reverted before push).
- `rg 'enum WorkdirSpec|struct SessionWork' runtime-rs rig-cli` shows only the `rig_core::session_wire` declarations.
- The secret fixture's serialized session body contains none of `env`, `envSealed`, `bag`, `bagSealed`, `homeTokenSealed` and none of the fixture's secret values.

## Open decisions

- Whether `Clone`'s Rust field is `git_ref` with `rename = "ref"` or `r#ref`, and where `parse_workdir_spec` lives, are the developer's call, provided the wire key stays `ref` and the pin proves it.
- Whether the attach and shell pins drive the assembled route or call the production body builder for some of the `tty`/`note` combinations is the developer's call, provided the expected JSON comes from running the current production code.
