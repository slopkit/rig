---
mr_iid: 81
---
# Errors carry their kind, so nothing has to parse the message

## Problem

`RigError` is `{ message, hint }` (`rig-core/src/core/error.rs`). It has no kind, so
the three places that need one read the text:

| Site | Today |
|---|---|
| `rig-runtime/src/main.rs` `conflict_or_internal` | `err.message.contains("already exists")` → 409, else 500 |
| `rig-runtime/src/main.rs` `bad_request_or_not_found` | `err.message.contains("not found")` → 404, else 400 |
| `rig-core/src/session/agent.rs` | `Err(err) if err.message.contains("ambiguous")` → pass the error through |
| `rig-core/src/analytics/lifecycle.rs` `error_category_for` | a dozen `contains` tests to pick a telemetry category; its own doc says "Rust errors carry only a message, so classify by content" |

The strings being matched come from the registry and the image index:
`"session name '{name}' already exists"`, `"session '{id_or_name}' not found"` (three
sites), `"pulled agent not found: {ref}"`, `"pulled layer not found: {ref}"`,
`"ambiguous agent '{ref}': {tags}"`.

So rewording any of those messages changes an HTTP status code. Turning
`"session '{}' not found"` into `"no such session '{}'"` silently makes a route
answer 400 instead of 404; the tests would not catch it, because they assert on the
status the same string produced. The analytics category moves the same way, so
error telemetry changes shape for reasons nobody reviews.

## Target structure

`RigError` gains a kind, and the kind is the only thing callers classify on.

- `pub enum ErrorKind { NotFound, Conflict, Invalid, Unavailable, Other }` in
  `rig-core/src/core/error.rs`, with `Default` = `Other`. `Unavailable` exists for the
  registry/transport failures that today read as a 5xx or a network category.
- Constructors: `RigError::not_found(message)`, `::conflict(message)`,
  `::invalid(message)`, `::unavailable(message)`, and `::with_hint_kind(...)`.
  `RigError::new` and `RigError::with_hint` stay and default to `Other`, so the 484
  existing construction sites compile untouched and every error that sets no kind
  keeps today's behavior.
- `main.rs` maps kind → status: `NotFound` → 404, `Conflict` → 409, `Invalid` → 400,
  `Unavailable`/`Other` → the current fallback. The text predicates stay only as the
  `Other` branch until step 4 deletes them.
- `analytics::error_category_for` matches the kind first (`NotFound` → 404 bucket,
  `Conflict`/`Invalid` → input, `Unavailable` → network) and keeps the message
  heuristic for `Other`, where the error came from an HTTP client that only left a
  status number in the text.
- `session/agent.rs` matches `ErrorKind::Invalid` instead of the word "ambiguous".

## Why the current shape blocks change

Every new error message is a wire decision that nobody writing it knows they are
making. A contributor improving a message ("session 'x' not found" → "no session
'x'") changes a status code with no compiler help and no failing test. The same
ambiguity blocks adding a status: there is no place to say "this failure is a 409"
except to word the message the way the sniffer expects.

## Migration order

Each step compiles and ships on its own, and none changes the wire.

1. Add `ErrorKind`, the constructors, and the field to `RigError`. No call-site
   change. `Display`, `format()` and `hint` are untouched, so CLI output is
   byte-identical.
2. Set kinds where the messages are sniffed today, one module per commit:
   `rig-runtime-core/src/sessions.rs` (the name conflict and the three not-found
   results), then `rig-core/src/registry/local_images.rs` (not-found and ambiguous),
   then `rig-core/src/session/agent.rs`.
3. Switch `main.rs`'s three helpers to match the kind, keeping the text predicate as
   the `Other` branch, then delete that branch once no route reaches it.
4. Switch `error_category_for` to prefer the kind for errors that set one.
5. Delete the remaining `message.contains` classifications and assert in the merge
   request that each migrated site answers the same status it answered before.

## Risks

- A site whose message says "not found" but whose route answers 400 today must be
  classified by the answer it gives now, not by what the failure means. Every step-2
  commit therefore lists the status before and after.
- `RigError` fields are `pub` and one module reads `err.hint`; only `error.rs`
  constructs the struct, so adding a field is contained. Confirm with
  `grep -rn "RigError {"` before starting.
- Registry tests assert exact messages (`assert_eq!(err.message, "pulled agent not
  found: nope")`). The kind rides beside the message, so those stay green; a step that
  needs a message change is out of scope.
- Both the CLI and the runtime consume `RigError`; the constructors are additive, so
  neither has to move on the same commit as the other.

## Non-goals

- No message rewording, no new status codes, no change to which route answers 400 vs
  404 vs 409 for the same failure.
- No error-code taxonomy beyond what the two consumers classify on. `Other` remains
  the fallback, and a message heuristic may stay for transport errors.
- Not replacing `RigError` with `thiserror`/`anyhow`: the type is shared by a CLI and a
  server and already carries a `hint`, which neither crate models well.

## Acceptance criteria

- For the existing test corpus, every route answers the same status and body as
  before.
- No production code decides an HTTP status, a retry, or a telemetry category by
  reading `err.message`; `grep -rn "message.contains(" runtime-rs rig-cli --include=*.rs`
  matches only `#[cfg(test)]` assertions and the `Other` fallback for transport
  errors.
- `RigError::new` still produces `Other`, so an error nobody classified behaves as it
  does today.
- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --all -- --check` and
  `cargo test` pass for both manifests.

## Proof

- `cargo test` for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml` at every step.
- A table in the merge request naming, for each migrated site, the message it used to
  carry, the status the route answered, and the kind that now produces it.
- A test next to `error_category_for` asserting the kind path and the message
  fallback for one `Other` error.
- `grep` output for `message.contains(` in production code, before and after step 5.
