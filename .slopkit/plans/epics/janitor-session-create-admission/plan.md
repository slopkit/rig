---
title: One admission step for every way a session is created
status: "status::draft"
kind: epic
spec: janitor-session-create-admission
source_mr_iid: 347
split_from_mr_iid: 347
mr_iid: 347
---
# One admission step for every way a session is created

**Outcome:** a maintainer changes who may create a session, with which workdir,
env and token bag, in one admission step, and every surface that creates a
session — the REST create route, the hosted start form, the trigger webhook,
ACP `session/new` and the SSH login — enforces it without the same rule
sequence written in five handlers.

**Spec:** `.slopkit/specs/janitor-session-create-admission/SPEC.md` (this MR, !347).

**Delivery shape:** medium · single-epic · one admission step and five handler
rewrites in `rig-runtime`, with the per-surface characterization pins landing
before any handler changes; the epic split gives each surface its own task.

## Problem and evidence

The runtime creates a session five ways, and each handler writes out its own
order of admission checks. The rules exist in shared helpers —
`Token::admits_agent`, `TokenStore::creation_bag`, `session_ns::host_workdir_refusal`,
`harness_runner::refused_session_env`, `SessionRegistry::claim_workdir` — but
which of them a surface runs, in what order, and against which requested values
lives in the handler.

The spec's evidence holds: 18 commits touch these rules since 2026-10-20 — the
host-workdir refusal fix `c92f8e5b` landed the same block in three handlers in
one commit, the trigger token change `bdeb807f` added 91 lines to `webhooks.rs`
that restate the create route's bag and creator-token decisions, and the stored
secret fix `214177cc` touched the create handler and core secrets together. A
security fix has to be applied and re-proved per surface, and a reviewer checks
the five-way matrix by hand.

The copies also disagree in shape and timing. The webhook admits the caller
(`admit_trigger_caller`, `webhooks.rs:64`) before the agent's triggers are read,
decides the host-workdir rule on the raw `workdirHost` query key (`:151`) before
matching, and runs env, bag and the workdir claim only inside `needs_session`
(`:225`–`:296`) — so it cannot run one call in one order without changing
answers. The webhook with no bearer claims a named workdir as `agent:{agent}`
and is not administrative (`:152`, `:286`), while REST and ACP treat no caller
as the operator (`is_none_or`) and claim the default workdir named after the
session id when none is requested. ACP exempts its home-mapped `host` workdir
from the host-workdir refusal inside the ACP handler, may create a session with
no agent (an unbound session), and the hosted form parses an `env` block without
running the env refusal, so a runtime token typed there is dropped at start.

## What the epic delivers

One admission step in `rig-runtime` decides whether a requested session may be
created and returns the admitted fields — the caller's token bag, the creator
token, the claimed workdir, the env the session may carry — or a typed refusal
naming the rule that refused, in the wording the core rule already produces.

The step has two stages. Its entry stage runs the checks a surface can need
before it resolves further: agent admission (only when an agent is requested,
since an ACP session may be unbound) and the host-workdir refusal. Its resolve
stage runs the rest in a fixed order: bag, workspace, env, workdir claim. The
webhook calls the entry checks where they run today — the caller check before
the agent's triggers are read, and the host-workdir check on the raw
`workdirHost` key before matching — and the resolve stage only when a matched
trigger resolves a session; a surface that checks at one point calls the two
stages in sequence.

Everything admission needs beyond the request is an input, never derived inside
the step: the claim is explicit — none, the default workdir named after the
session id, or a named one — and the claim owner and the administrative flag
come from the surface, so the webhook's no-bearer case (`agent:{agent}`, not
administrative) and REST and ACP's no-caller case (the operator, administrative)
stay what they are. Each surface keeps its transport concerns: which credential
it reads, which scopes it requires first, and how it maps the refusal to the
status, text and body it gives today.

Behaviour stays as it is at every surface. The one change is the hosted start
form's env block: a runtime secret there now gets the form's 400 error page
instead of a session created with the variable dropped at start. A request that
breaks two rules at once on ACP or the webhook can report the earlier refusal in
the fixed order rather than the one it reports today; no request gains or loses
access, and a request that breaks one rule gets the same answer as before.

## Out of scope

- Changing who may create a session, which scopes or credentials any surface
  accepts, or how any surface words or shapes a refusal — except the hosted
  form's env refusal above.
- A new surface, route, scope, config key or env rule; any new public API in
  `rig-client`, the TypeScript client, the CLI or a config file.
- The token model, the workdir claim store, the secret bags, session start and
  recovery.
- The agent checks outside session creation: the webhook's `admit_trigger_caller`
  precondition, SSH `home()`'s agent check (`channel.rs:262`, which also guards
  existing homes), and the agent lists ACP and the form render and re-check when
  binding (`acp_transport/options.rs:43`, `:289`, `web/mod.rs:324`).
- Moving admission into `rig-core`, a new crate, or the CLI.
- Recreate paths (`spec_from_record`, recovery, renewal, home hand-over) and
  the overlay fork's spec.
- Tidyings in the handlers that are not about admission, including splitting
  the webhook handler.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | One staged admission step, with every surface's current answers pinned | — | admission exists as one tested module with an entry stage (agent when given, host workdir) and a resolve stage (bag, workspace, env, claim from an explicit none/default/named claim input, owner and administrative flag passed in), returning the admitted fields or a typed refusal; each surface's refusal — status, text and body — and its claim (REST and ACP the default workdir named after the session id, the webhook a named one or none, the form and SSH none), the webhook's pre-match answers and its no-bearer claim owner are pinned against today's handlers before any handler changes |
| 2 | `POST /v1/sessions` admits through the shared step | 1 | the create route's own copy of the sequence is gone; its refusals, the root-runtime workspace refusal and its default workdir claim are unchanged |
| 3 | The trigger webhook admits through the shared step | 2 | the webhook calls the entry stage where it does today — the caller check before the triggers are read, the host-workdir rule on the raw `workdirHost` key before matching, so a no-match request still refuses or answers 204 as today — and the resolve stage only when a matched prompt trigger resolves a session; a no-bearer claim is still `agent:{agent}` and not administrative; the trigger env allowlist still logs and drops while a runtime secret is refused |
| 4 | ACP `session/new` admits through the shared step | 2 | an ACP session is created through admission, with or without an agent; the home-mapped workdir reaches it marked runtime-computed and still passes on a root runtime, while a client-supplied host workdir is refused in the ACP error shape; a workdir-less session still claims the default workdir |
| 5 | The hosted start form admits through the shared step | 2 | the form creates sessions through admission and a runtime secret in its env block now answers the form's 400 error page; every other form refusal and the created session are unchanged; the form claims no workdir |
| 6 | The SSH login admits through the shared step | 2 | a login that starts a session creates it through admission with the `acp` precondition kept; the session carries the same bag, creator token and home, and no workdir claim; the agent check for an existing home stays in `home()` |

Task 1 is the contract and the guard: the admission module and its unit tests
land with characterization pins for all five surfaces, so a wording, status,
JSON/HTML/ACP shape or claim change in tasks 2 to 6 fails a test that predates
the handler move. Task 2 is the reference surface and shows the shape. Tasks 3
to 6 all use the step task 1 adds and can be reviewed and merged in any order
once task 2 has landed; the webhook carries the staged timing and should go
first of them.

## Risks that shape the split

- **A rule lost in a move widens who can create a session.** Admission is the
  gate for session creation and session secrets; a surface that drops the
  host-workdir refusal, the env refusal or the workdir claim while it moves
  would admit a session that is refused today. Task 1's pins own the guard: one
  test per surface per rule it enforces, keeping status and body, and admission
  unit tests prove every rule and both stages' order. Each surface task keeps
  its surface's pins green and adds none that excuse a change.
- **The webhook cannot run the checks at one point.** It answers a caller check
  before the agent's triggers are read, a host-workdir refusal before matching,
  and the no-match 204, dedup and `respond` kinds in between matching and
  session resolve. Task 3 owns calling the entry checks where they run today and
  the resolve stage only inside `needs_session`; its pins cover the no-match
  request with `workdirHost` and a matched trigger that resolves no session.
  Moving the workdir parse to where the raw-key check runs keeps the set of
  requests refused on a root runtime unchanged.
- **The default workdir is claimed, and dropping it is silent.** REST and ACP
  claim the workdir named after the session id when no workdir is requested
  (`claim_workdir` with `None`), so a second session whose default collides —
  or a form or SSH session that never claims — differs only under a claim
  conflict. Task 1 pins REST's and ACP's default claim and the form's and SSH's
  lack of one; the claim is an explicit input so no surface inherits a claim it
  does not make today.
- **The claim owner and administrative flag have two no-caller policies.** The
  webhook with no bearer claims a named workdir as `agent:{agent}` and is not
  administrative (`is_some_and`), while REST and ACP with no caller are the
  operator (`is_none_or`). Admission must take both as inputs and never derive
  them from the token; task 1's unit tests pin each policy.
- **ACP's agent is optional and its home mapping is an exemption.** An unbound
  `session/new` has no agent and a later bind checks `admits_agent` in the ACP
  options path; the agent input to admission is optional and that bind check
  stays. The home-mapped `host` workdir is runtime-computed and skips the
  host-workdir refusal on a root runtime; task 4's pins cover both the mapped
  workdir accepted and a client-supplied host workdir refused.
- **Each surface refuses in its own shape.** HTTP JSON bodies, the form's HTML
  400 page, ACP's JSON-RPC error and the SSH login's answer differ in status,
  text and shape. The typed refusal carries the core wording only; task 2 must
  not introduce a shared error mapping, and tasks 3 to 6 map refusals to their
  existing answers.
- **The hosted form gains a refusal.** Today a runtime token in the form's env
  block yields a session that starts with the variable withheld; after task 5
  it yields the 400 error page. The pin in task 1 records today's behaviour, and
  task 5 replaces it with a test for the 400 page and one for ordinary env still
  reaching the session.
- **The SSH login has no workdir, env, workspace or claim.** Task 6 passes a
  none claim and no workdir, env or workspace, so admission applies no rule for
  them; the `acp` scope precondition and the session's bag, creator token and
  home stay as today.
- **The trigger allowlist is not a refusal.** `trigger_env_key_allowed` logs and
  drops; the env refusal is the shared rule. Task 3 keeps the allowlist in the
  webhook and runs the refusal only where it runs today.
- **Six places build a session record.** Admission produces the fields the
  handlers build today; task 1 must not touch the record builders of recreate
  or the overlay fork, and the stored fields stay byte-for-byte what they are.

## Acceptance criteria

- Given a maintainer changes an admission rule in the one step, when the
  runtime is built and tested, then every surface that creates a session
  enforces the new rule and no handler in the creation paths carries its own
  rule sequence.
- Given a caller on any of the five surfaces who breaks exactly one rule, when
  they request a session, then the status, error text and body shape are those
  of today — including the REST JSON error, the hosted form's error page, the
  webhook's answer, the ACP error and the SSH answer.
- Given a webhook request whose query names `workdirHost` that matches no
  prompt trigger, when it arrives on a root runtime, then it is refused exactly
  as today, and when an administrative caller sends it, the request still
  answers its no-match 204; given a matched prompt trigger whose env carries a
  runtime secret, it is refused; given a trigger-only env name, it is dropped
  with a log as today.
- Given a webhook request with no bearer that claims a named persistent
  workdir, when the workdir is unclaimed, then the claim is recorded under
  `agent:{agent}` and the host-workdir rule treats the caller as
  non-administrative, as today; given REST or ACP with no caller, the operator claims and the caller is
  administrative.
- Given `POST /v1/sessions` or an ACP `session/new` with no workdir, when two
  sessions would use the default workdir named after the session id and one
  already holds it, then the claim refusal is the one given today; given the
  form or an SSH login, no workdir is claimed.
- Given an ACP `session/new` with no agent and again with an agent, when it is
  admitted, then the unbound session is created and the agent check applies only
  when an agent is named; given a later bind, `admits_agent` still refuses an
  agent the token does not admit, as today.
- Given an ACP `session/new` on a root runtime, when the session uses ACP's
  home-mapped workdir, then it is admitted; when the client supplies a host
  workdir, then it is refused in the ACP error shape.
- Given `POST /v1/sessions` with a client `workspace` on a root runtime by a
  non-administrative caller, when it arrives, then it is still refused; given
  an administrative caller, the session is created.
- Given a hosted start form submission whose env block names a runtime secret,
  when it is submitted, then the visitor gets the form's 400 error page and no
  session is created; given an ordinary env name, the session is created with
  that env as today.
- Given an SSH login that starts or opens a session home, when the token
  carries `acp` and admits the agent, then the session has the same bag,
  creator token and home as today; an existing home still requires the agent
  check in `home()`; without `acp` the login is refused as today.
- Given the epic is done, then no route, scope, status code, error text, JSON
  key, header, stored field or config key differs from today, except the
  hosted form's env refusal. A request that breaks two rules at once may report
  the earlier refusal in the fixed stage order.

## Proof

- `cargo test` for `runtime-rs/Cargo.toml` green in the CI `test` job,
  including the admission unit tests, the per-surface characterization pins and
  the existing router, ACP transport, SSH channel and trigger prompt tests.
- Admission unit tests showing each rule's refusal, both stages' order, that a
  request breaking two rules returns the earlier one, the admitted bag, creator
  token and env, and each explicit claim input (none, default named after the
  session id, named with its owner) plus both administrative flag policies.
- Surface tests showing, per surface, the pinned status and body for each rule
  it enforces, unchanged from the commit that pinned them in task 1: REST's and
  ACP's default claim refusal, the form's and SSH's sessions claiming nothing,
  the webhook's pre-match refusal and no-match 204, its `agent:{agent}` claim
  owner with no bearer, ACP's unbound session with no agent, the hosted form's
  400 page for a runtime secret and a created session for an ordinary env name.
- Commit history showing task 1's pins merged before the first handler move,
  and each surface's task keeping its pins green in the same diff.
- `cargo clippy --all-targets -- -D warnings` and
  `cargo fmt --all -- --check` clean on `runtime-rs/Cargo.toml`, as the CI
  job runs them.
- A search over the five session-creation paths (the REST create handler, the
  hosted form's create, the webhook's session resolve, ACP `session/new` and the
  SSH login's create) showing none of them calls `admits_agent`,
  `creation_bag`, `host_workdir_refusal`, `refused_session_env` or
  `claim_workdir` directly; the admission step is their only caller. These
  checks outside session creation stay and are not findings: the webhook's
  `admit_trigger_caller` precondition, SSH `home()`'s agent check
  (`channel.rs:262`, guarding existing homes), ACP's catalog and bind checks
  (`acp_transport/options.rs:43`, `:289`), the form's agent list
  (`web/mod.rs:324`) and the webhook's `trigger_env_key_allowed`.
- Note for the host: the spec's survey baseline records four known bubblewrap
  failures in `rig-runtime-core` tests on this host
  (`bwrap: Can't bind mount /oldroot/etc/hosts` and the throwaway
  trigger-handler sandbox test); a CI run on the merge request settles what the
  host cannot.

## Open decisions

None blocking the split. The module name (`session_admission` is the spec's
example, kept clear of `acp_transport::admission`), how the two stages are
shaped as functions, the shape of the refusal type and the claim input, and how
the runtime-computed workdir flag travels into admission are the developer's
call, provided the typed refusal stays free of HTTP status and body and the pins
from task 1 stay green.
