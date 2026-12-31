---
mr_iid: 347
---
# One admission step for every way a session is created

## Problem Statement

A running runtime can create a session five ways:

| Surface | What creates the session today |
|---|---|
| `POST /v1/sessions` | [`sessions.rs`](../../../runtime-rs/crates/rig-runtime/src/sessions.rs), `create_session` |
| the hosted start form (`POST /sessions`) | [`web/mod.rs`](../../../runtime-rs/crates/rig-runtime/src/web/mod.rs), `create_from_form` |
| a trigger webhook (`POST /v1/agents/{agent}/{route}`) | [`webhooks.rs`](../../../runtime-rs/crates/rig-runtime/src/webhooks.rs), `webhook` |
| an editor's ACP `session/new` | [`acp_transport/operations.rs`](../../../runtime-rs/crates/rig-runtime/src/acp_transport/operations.rs) |
| an SSH login that starts or opens a session home | [`ssh_server/channel.rs`](../../../runtime-rs/crates/rig-runtime/src/ssh_server/channel.rs), `create_as` |

Each handler writes out its own sequence of admission checks. The individual
rules are shared already — `Token::admits_agent`, `TokenStore::creation_bag`,
`session_ns::host_workdir_refusal`, `harness_runner::refused_session_env`,
`SessionRegistry::claim_workdir` — but which of them a surface applies, in
which order, and against which requested values lives in the handler.

Evidence that this costs every admission change:

- `git log --oneline --since=2026-10-20 -G'admits_agent|creation_bag|claim_workdir|host_workdir_refusal|refused_session_env' -- runtime-rs rig-cli` lists 18 commits, among them the security fixes `c92f8e5b`, `ebbe1d99`, `214177cc` and `07f6856d`.
- `c92f8e5b` ("keep the runtime's env, other sessions and host paths out of a session") had to add the host-workdir refusal as the same block in three handlers in one commit: `POST /v1/sessions`, ACP `session/new`, and the webhook's `workdirHost` query key. Each keeps its own error shape.
- `bdeb807f` ("a trigger may carry a token that owns the session it creates") added 91 lines to the webhook handler that restate how a caller's token bag, creator token and tenant decide the session, which `POST /v1/sessions` already does.
- `214177cc` touched the create handler and the core secrets code together again for stored-secret stripping.

The five copies also differ in shape in ways no single place states. The
webhook decides the host-workdir rule on the raw `workdirHost` query key
before any workdir spec exists, while the REST and ACP handlers decide it on
the parsed workdir kind; they agree today only because the query parser maps
that one key to the host kind. `admits_agent` is checked in all five; the
host-workdir refusal in three; the env refusal in two; the workdir claim in
three. A reviewer of a session-creation security fix has to know the whole
matrix and check it by hand.

Six places build a new session's record in all — the five surfaces (the
webhook's through the trigger session upsert in
[`triggers/prompt.rs`](../../../runtime-rs/crates/rig-runtime-core/src/triggers/prompt.rs))
and the overlay fork — and a seventh rebuilds one from a stored record, so a
new create-time field is also easy to leave out of one of them.

## Solution

One admission step decides whether a caller may create a session as requested
and, when it may, produces the admitted session fields: the caller's token bag,
its creator token, the claimed workdir, and the env the session may carry. A
surface hands it the caller's token, the requested agent, workdir and env, and
gets back either those fields or a typed refusal.

Each surface keeps what belongs to its transport — which credential it reads,
which scopes it requires first, and how it words and shapes an answer — and
loses the copy of the rule sequence. Adding a rule to admission, or narrowing
one, is a change to one place with one set of tests, and every surface that
creates a session enforces it.

## Delivery shape

- Size: medium
- Shape: single-task
- Rationale: one shared admission step in `rig-runtime`, its unit tests, and
  five handlers rewriting their existing checks as calls to it. No wire change,
  no new crate, no per-surface behavior change.

## User Stories

1. As a maintainer changing an admission rule (a refused env name, a workdir
   restriction, an agent limit), I want to change it in one admission step, so
   every surface that creates a session enforces it and none is missed.
2. As a reviewer of a security fix in session creation, I want the whole rule
   set, its order and its tests in one module, so I can check the rule once
   instead of proving it five times.
3. As an operator, editor client, web visitor or webhook sender, I want every
   refusal and every created session to be exactly what it is today — same
   status code, same error text, same JSON or HTML or ACP error shape, same
   session fields — so nothing I depend on changes.

## Implementation Decisions

- Admission is one function in `rig-runtime` (not a new crate and not
  `rig-core`): it takes the caller's token (optional), the requested agent, the
  requested workdir, the requested env, and whether the caller is treated as
  administrative; it returns the admitted fields or a refusal value.
- The admitted fields are the ones the five handlers build today: the token bag
  (`creation_bag`), the creator token (`creator_token`), the claimed workdir
  with the claim owner (`claim_workdir`), the admitted env map, and the
  administrative flag. The caller's bag and the workdir claim stay in the core
  and registry where they are; the admission step is their one caller in the
  runtime.
- A refusal is a small typed value naming the rule that refused — agent not
  admitted, host workdir refused, env key refused, env key refused as a
  trigger env name, workdir claimed by someone else, caller bag unreadable —
  and carries the message the core rule already produces. It carries no HTTP
  status and no body: each surface maps it to the answer it gives today.
- Each surface keeps what is about its transport rather than about creating a
  session: the hosted form accepts only its cookie token; the webhook checks
  its provider secret and admits a bearer token before anything else; ACP
  refuses a session-bound token and checks `session:create`; the SSH login also
  requires `acp`; `POST /v1/sessions` is admitted by its route middleware.
  These preconditions stay where they are and keep their current order.
- Surfaces that cannot accept an input do not gain that rule: the hosted form
  and the SSH login take no workdir and no env, so they pass none and the
  admission step applies no workdir or env rule for them.
- The webhook decides the host-workdir rule on the workdir it parses from the
  query, which is the one the trigger session is created with, so the rule and
  the session agree by construction. That parse runs whenever the query names
  a workdir — including for a request that matches no prompt trigger and
  reuses or skips a session — exactly where today's raw key check runs, so the
  set of requests refused on a root runtime is unchanged.
- Env filtering stays two-step where it is today: the refusal check is shared,
  and the trigger-only allowlist (`trigger_env_key_allowed`, which logs and
  drops rather than refusing) stays in the webhook.
- No new public API in `rig-client`, the TypeScript client, the CLI, or any
  config file. No route, status code, error text, JSON key, header or stored
  field changes.
- Migration order: pin each surface's current outcomes with tests first; then
  add the admission step with its own tests; then move `POST /v1/sessions`;
  then the webhook; then ACP `session/new`; then the hosted form; then the SSH
  login. Each step keeps the crate's tests green.
- Recreate stays out of scope: rebuilding a record the runtime already admitted
  (`spec_from_record`, recovery, renewal after recycling) is not a new request.

## Testing Decisions

- Behavior is observed at the existing seams, with no new seam: the
  router-level tests in `rig-runtime` that call each surface through the
  runtime's test support, the ACP transport tests, the SSH channel tests, and
  the trigger prompt tests.
- Characterization first: before any handler changes, each surface that
  enforces a rule gets a test pinning the answer it gives today for that
  refusal (status and body), so a wording or shape change cannot pass as a
  refactor.
- The admission step gets unit tests of its own: given a caller, agent,
  workdir, env and administrative flag, which refusal comes back and which
  admitted fields are produced. These replace no existing test; the handler
  tests stay.
- Proof of the change is the same test names before and after, plus the new
  admission unit tests.

## Out of Scope

- Changing who may create a session, which scopes or credentials any surface
  accepts, or how any surface words or shapes a refusal.
- A new surface, route, scope, config key or env rule.
- The token model (`Token`, `validate`, `reaches_session`), the workdir claim
  store, the secret bags, the backends, session start and recovery.
- Moving admission into `rig-core`, a new crate, or the CLI.
- Recreate paths (`spec_from_record`, home hand-over) and the overlay fork's
  spec.
- Tidyings in the handlers that are not about admission, including splitting
  the long webhook handler.
- Making admission configurable, or turning the rule set into data.

## Further Notes

- Rejected: putting the rules in one shared module while the handlers still
  call them one by one. The per-handler sequence and coverage is the part that
  drifts; a module the handlers still sequence changes nothing.
- Rejected: a new crate. Every caller is in `rig-runtime`, and the rules
  themselves already live in `rig-runtime-core`.
- Rejected: adding a `create` method to `SessionRegistry`. The registry has no
  token store, does not know which surface is asking, and the refusal wording
  is per surface; admission belongs above the registry.
- The rules today, by surface: agent admission — all five; token bag and
  creator token — all five; workdir claim — `POST /v1/sessions`, webhook, ACP;
  host-workdir refusal — the same three; refused env — `POST /v1/sessions` and
  the webhook's `x-kit-session-env`.
- Survey baseline on this host (main `379dd4a7`), dev shell
  `devenv shell --nix-option sandbox false`: `cargo fmt --all -- --check` and
  `cargo clippy --all-targets -- -D warnings` clean for both manifests;
  `rig-core` 255 passed (3 ignored), `rig-nix` 97 passed, `rig-runtime-core`
  524 passed with the four known host bubblewrap failures (`bwrap: Can't bind
  mount /oldroot/etc/hosts` and the throwaway trigger-handler sandbox test),
  `rig-client` 2 passed (1 ignored), `rig-cli` all test binaries green,
  `bun test client/tests` 18 passed. The full `rig-runtime` binary suite did
  not finish within this session's time and was not run; `bun run check` did
  not run because this checkout has no `node_modules`.
