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

Two more differences sit outside that shared set. `POST /v1/sessions` also
refuses a client `workspace` on a root runtime for a non-administrative
caller, a rule no other surface has because only that surface accepts a
workspace. And the hosted form parses an `env` block into the session without
running the env refusal: a runtime token put there today is not refused, it
is silently dropped when the session starts (`withhold_runtime_secrets`).
The SSH login is the only surface that takes neither workdir, env nor
workspace. ACP's home mapping computes a `host` workdir itself and skips the
host-workdir refusal for it; that exemption lives in the ACP handler today.

Six places build a new session's record in all — the five surfaces (the
webhook's through the trigger session upsert in
[`triggers/prompt.rs`](../../../runtime-rs/crates/rig-runtime-core/src/triggers/prompt.rs))
and the overlay fork — and a seventh rebuilds one from a stored record, so a
new create-time field is also easy to leave out of one of them.

## Solution

One admission step decides whether a caller may create a session as requested
and, when it may, produces the admitted session fields: the caller's token bag,
its creator token, the claimed workdir, and the env the session may carry. A
surface hands it the caller's token, the requested agent, workdir and env,
plus the claim it makes and the claim owner and administrative flag of its
caller, and gets back either those fields or a typed refusal. The step has two
stages — an entry stage for the checks the webhook answers before resolving,
and a resolve stage for the rest — so the webhook keeps its timing.

Each surface keeps what belongs to its transport — which credential it reads,
which scopes it requires first, and how it words and shapes an answer — and
loses the copy of the rule sequence. Adding a rule to admission, or narrowing
one, is a change to one place with one set of tests, and every surface that
creates a session enforces it.

## Delivery shape

- Size: medium
- Shape: single-epic
- Rationale: one admission step and five handler rewrites in one crate, with
  a characterization test per surface before any handler changes; the epic
  split groups the surfaces into independently reviewable tasks.

## User Stories

1. As a maintainer changing an admission rule (a refused env name, a workdir
   restriction, an agent limit), I want to change it in one admission step, so
   every surface that creates a session enforces it and none is missed.
2. As a reviewer of a security fix in session creation, I want the whole rule
   set, its order and its tests in one module, so I can check the rule once
   instead of proving it five times.
3. As an operator, editor client, web visitor or webhook sender, I want every
   refusal and every created session to be exactly what it is today (same
   status code, same error text, same JSON or HTML or ACP error shape, same
   session fields), except that a runtime secret typed into the hosted form's
   env block now gets the 400 error page instead of a session created with
   the variable dropped at start, so nothing else I depend on changes.

## Implementation Decisions

- Admission is one module and step in `rig-runtime` (not a new crate and not
  `rig-core`). Its inputs are the caller's token (optional), the requested
  agent (optional: an ACP `session/new` may be unbound), the requested workdir
  (including whether the runtime computed it, as ACP's home mapping does), the
  requested env, the requested workspace, the workdir claim (none, the default
  workdir named after the session id, or a named workdir), the claim owner and
  the administrative flag. The claim owner and administrative flag are always
  passed in by the surface and never derived inside admission: with no bearer
  the webhook claims a named workdir as `agent:{agent}` and is not
  administrative (`is_some_and`), while REST and ACP treat no caller as the
  operator (`is_none_or`). It returns the admitted fields or a refusal value.
  Name the module so it does not read as the existing
  `acp_transport::admission` (for example `session_admission`).
- The admitted fields are the ones the five handlers build today: the token bag
  (`creation_bag`), the creator token (`creator_token`), the claimed workdir
  from the explicit claim input (`claim_workdir`: REST and ACP claim the
  default workdir when none is requested, the webhook claims only a named one,
  the form and SSH claim none), and the admitted env map. The caller's bag and
  the workdir claim stay in the core and registry where they are; the admission
  step is their one caller in the runtime.
- A refusal is a small typed value naming the rule that refused: agent not
  admitted, host workdir refused, client workspace refused on a root runtime,
  env key refused, workdir claimed by someone else, caller bag unreadable. It
  carries the message the core rule already produces. It carries no HTTP
  status and no body; each surface maps it to the answer it gives today.
- Admission has two stages with a fixed check order inside each. The entry
  stage runs agent admission (only when an agent is requested) and the
  host-workdir refusal. The resolve stage runs the token bag, the client
  workspace refusal, the env refusal and the workdir claim, in that order. A
  surface that checks at one point calls the entry stage then the resolve
  stage; the webhook calls the entry checks where they run today — the caller
  check before the agent's triggers are read, and the host-workdir rule on the
  raw `workdirHost` key before matching — and the resolve stage only when a
  matched prompt trigger resolves a session. ACP and the webhook order some of
  these differently now, so a request that breaks two rules at once can report
  a different refusal (in the surface's existing shape) than it does today. No
  request gains or loses access, and a request that breaks one rule gets the
  same refusal as before. Callers do not pass an order.
- Each surface keeps what is about its transport rather than about creating a
  session: the hosted form accepts only its cookie token; the webhook checks
  its provider secret and keeps `admit_trigger_caller` (refuses a
  session-bound token and requires `session:create`) before anything else; ACP
  refuses a session-bound token and checks `session:create`; the SSH login also
  requires `acp`; `POST /v1/sessions` is admitted by its route middleware.
  These preconditions stay where they are and keep their current order.
- Surfaces that cannot accept an input do not gain that rule: only
  `POST /v1/sessions` passes a workspace, only ACP passes a mapped workdir, and
  the SSH login takes no workdir, env or workspace and claims none, so it
  passes none and the admission step applies no rule for them. The agent check
  in SSH `home()` (`channel.rs:262`, which also guards existing homes), ACP's
  catalog and bind agent checks and the form's agent list stay where they are;
  they are not session creation.
- The workdir claim is explicit because the surfaces differ today: REST and
  ACP call `claim_workdir` even with no workdir, claiming the default workdir
  named after the session id; the webhook claims only a named persistent
  workdir, under the workdir name before it knows a session id; the form and
  the SSH login claim nothing.
- The hosted form passes its parsed env block through admission. This is the
  one refusal the change adds: a runtime secret in that block now gets the
  form's 400 error page instead of a session created with that variable
  dropped at start.
- ACP's home mapping stays in the ACP handler, before admission. The mapped
  `host` workdir is the runtime's own and keeps skipping the host-workdir
  refusal; the mapped value reaches admission marked as runtime-computed.
- The webhook runs admission's entry checks where they run today: the caller
  check at the top of the handler before the agent's triggers are read, and the
  host-workdir rule on the workdir it parses from the query, at the point
  today's raw `workdirHost` key check runs — before matching, the no-match 204,
  dedup and the `respond` kinds. That parse runs whenever the query names a
  workdir — including for a request that matches no prompt trigger and reuses
  or skips a session — so the set of requests refused on a root runtime is
  unchanged and the rule and the session's workdir agree by construction. Its
  resolve checks — env, bag, claim — run only inside `needs_session`, as today.
- Env filtering stays two-step where it is today: the refusal check is shared,
  and the trigger-only allowlist (`trigger_env_key_allowed`, which logs and
  drops rather than refusing) stays in the webhook. The webhook runs the env
  refusal only when a matched prompt trigger actually resolves a session, as
  it does today.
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
  workdir, env, workspace, claim input, claim owner and administrative flag,
  which refusal comes back, in which stage and order, and which admitted fields
  are produced. These replace no existing test; the handler tests stay.
- Characterization covers each surface's claim and the webhook's timing too:
  REST's and ACP's default workdir claim refusal, the form's and SSH's lack of
  a claim, the webhook's no-match 204 and pre-match `workdirHost` refusal, and
  its `agent:{agent}` claim owner with no bearer.
- The hosted form gets a characterization test for its env block as it behaves
  today (a runtime secret is dropped at start, not refused) and, after the
  move, a test pinning the 400 page.
- Proof of the change is the same test names before and after (plus the new
  form refusal and admission unit tests).

## Out of Scope

- Changing who may create a session, which scopes or credentials any surface
  accepts, or how any surface words or shapes a refusal. The one exception is
  the hosted form's env refusal above, which applies the existing rule to that
  surface.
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
- The rules today, by surface: agent admission — all five (ACP only when an
  agent is named); token bag and creator token — all five; workdir claim —
  `POST /v1/sessions` and ACP (including the default workdir named after the
  session id), the webhook (a named workdir only), none on the form and SSH;
  host-workdir refusal — REST, webhook, ACP (ACP exempt when the workdir came
  from home mapping); client workspace refusal on a root runtime —
  `POST /v1/sessions` only; refused env — `POST /v1/sessions` and the
  webhook's `x-kit-session-env`; the hosted form parses env but does not run
  the refusal.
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
