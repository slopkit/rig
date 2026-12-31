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

The copies already disagree in shape: the webhook decides the host-workdir rule
on the raw `workdirHost` query key before any workdir spec exists, ACP exempts
its home-mapped `host` workdir from that refusal inside the ACP handler, and the
hosted form parses an `env` block without running the env refusal, so a runtime
token typed there is dropped at start instead of refused.

## What the epic delivers

One admission step in `rig-runtime` decides whether a requested session may be
created and returns the admitted fields — the caller's token bag, the creator
token, the claimed workdir with its claim owner, the env the session may carry,
and the administrative flag — or a typed refusal naming the rule that refused,
in the wording the core rule already produces. The step applies one fixed check
order: agent, bag, host workdir, workspace, env, workdir claim. Each surface
hands it the caller's credential and the requested agent, workdir (with whether
the runtime computed it), env and workspace, and keeps only its transport
concerns: which credential it reads, which scopes it requires first, and how it
maps the refusal to the status, text and body it gives today.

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
- Moving admission into `rig-core`, a new crate, or the CLI.
- Recreate paths (`spec_from_record`, recovery, renewal, home hand-over) and
  the overlay fork's spec.
- Tidyings in the handlers that are not about admission, including splitting
  the webhook handler.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | One admission step, with every surface's current answers pinned | — | admission exists as one tested function returning the admitted fields or a typed refusal in the fixed check order; each surface's refusal — status, text and body shape — is pinned by a test written against today's handlers before any handler changes |
| 2 | `POST /v1/sessions` admits through the shared step | 1 | the create route's own copy of the sequence is gone and its admitted fields and refusals, including the root-runtime workspace refusal, are unchanged |
| 3 | The trigger webhook admits through the shared step | 2 | a webhook session is created through admission; the raw `workdirHost` parse runs wherever the query names a workdir, including requests that match no prompt trigger; the trigger env allowlist still logs and drops while a runtime secret is refused only when a matched prompt trigger resolves a session |
| 4 | ACP `session/new` admits through the shared step | 2 | an ACP session is created through admission; the home-mapped workdir reaches it marked runtime-computed and still passes on a root runtime, while a client-supplied host workdir is refused in the ACP error shape |
| 5 | The hosted start form admits through the shared step | 2 | the form creates sessions through admission and a runtime secret in its env block now answers the form's 400 error page; every other form refusal and the created session are unchanged |
| 6 | The SSH login admits through the shared step | 2 | a login that starts a session creates it through admission with the `acp` precondition kept; the session carries the same bag and creator token as today |

Task 1 is the contract and the guard: the admission function and its unit tests
land with characterization pins for all five surfaces, so a wording, status or
JSON/HTML/ACP shape change in tasks 2 to 6 fails a test that predates the
handler move. Task 2 is the reference surface and fixes the check order the
others adopt. Tasks 3 to 6 all use the step task 1 adds and can be reviewed and
merged in any order once task 2 has shown the shape, though the webhook carries
the most transport-specific logic and should go before ACP and the form.

## Risks that shape the split

- **A rule lost in a move widens who can create a session.** Admission is the
  gate for session creation and session secrets; a surface that drops the
  host-workdir refusal, the env refusal or the workdir claim while it moves
  would admit a session that is refused today. Task 1's pins own the guard: one
  test per surface per rule it enforces, keeping status and body, and admission
  unit tests prove every rule and the check order. Each surface task keeps its
  surface's pins green and adds none that excuse a change.
- **Each surface refuses in its own shape.** HTTP JSON bodies, the form's HTML
  400 page, ACP's JSON-RPC error and the SSH login's answer differ in status,
  text and shape. The typed refusal carries the core wording only; task 2 must
  not introduce a shared error mapping, and tasks 3 to 6 map refusals to their
  existing answers.
- **The webhook decides on a different value and at a different time.** It
  checks `workdirHost` as a raw query key before a workdir exists, and its env
  refusal runs only when a matched prompt trigger resolves a session; its
  trigger allowlist logs and drops where the shared refusal rejects. Task 3
  owns moving the workdir parse earlier to where the raw-key check runs and
  keeping the allowlist in the webhook, so the set of requests refused on a root
  runtime is unchanged.
- **ACP's home mapping is an exemption, not a rule.** The mapped `host` workdir
  is runtime-computed and skips the host-workdir refusal on a root runtime. The
  exemption must travel to admission as a property of the workdir, and task 4's
  pins must cover both the mapped workdir accepted on a root runtime and a
  client-supplied host workdir refused.
- **The hosted form gains a refusal.** Today a runtime token in the form's env
  block yields a session that starts with the variable withheld; after task 5
  it yields the 400 error page. The pin in task 1 records today's behaviour, and
  task 5 replaces it with a test for the 400 page and one for ordinary env still
  reaching the session.
- **The SSH login has no workdir, env or workspace.** It is the only surface
  that passes none, so admission must apply no rule for absent inputs; task 6
  keeps the `acp` scope precondition and the session's bag and creator token.
- **Six places build a session record.** Admission produces the fields the
  handlers build today; task 1 must not touch the record builders of recreate
  or the overlay fork, and the stored fields stay byte-for-byte what they are.

## Acceptance criteria

- Given a maintainer changes an admission rule in the one step, when the
  runtime is built and tested, then every surface that creates a session
  enforces the new rule and no handler carries its own rule sequence.
- Given a caller on any of the five surfaces who breaks exactly one rule, when
  they request a session, then the status, error text and body shape are those
  of today — including the REST JSON error, the hosted form's error page, the
  webhook's answer, the ACP error and the SSH answer.
- Given a webhook request that breaks two rules at once, or an ACP
  `session/new` request that does, when the epic is done, then the refusal may
  name the earlier rule in the fixed order, but no request that is refused today
  creates a session and no request that succeeds today is refused.
- Given a hosted start form submission whose env block names a runtime secret,
  when it is submitted, then the visitor gets the form's 400 error page and no
  session is created; given an ordinary env name, the session is created with
  that env as today.
- Given an ACP `session/new` on a root runtime, when the session uses ACP's
  home-mapped workdir, then it is admitted; when the client supplies a host
  workdir, then it is refused in the ACP error shape.
- Given a webhook request whose query names `workdirHost` and matches no prompt
  trigger, when it arrives on a root runtime, then it is refused exactly as
  today; given a matched prompt trigger whose env carries a runtime secret, it
  is refused; given a trigger-only env name, it is dropped with a log as today.
- Given `POST /v1/sessions` with a client `workspace` on a root runtime by a
  non-administrative caller, when it arrives, then it is still refused; given
  an administrative caller, the session is created.
- Given an SSH login that starts or opens a session home, when the token
  carries `acp` and admits the agent, then the session has the same bag and
  creator token and the workdir claim of today; without `acp` it is refused as
  today.
- Given the epic is done, then no route, scope, status code, error text, JSON
  key, header, stored field or config key differs from today, except the
  hosted form's env refusal.

## Proof

- `cargo test` for `runtime-rs/Cargo.toml` green in the CI `test` job,
  including the admission unit tests, the per-surface characterization pins and
  the existing router, ACP transport, SSH channel and trigger prompt tests.
- Admission unit tests showing each rule's refusal, that a request breaking two
  rules returns the earlier one in the fixed order, and the admitted bag,
  creator token, claim owner, env and administrative flag produced.
- Surface tests showing, per surface, the pinned status and body for each rule
  it enforces, unchanged from the commit that pinned them in task 1, plus the
  hosted form's 400 page for a runtime secret and a created session for an
  ordinary env name.
- Commit history showing task 1's pins merged before the first handler move,
  and each surface's task keeping its pins green in the same diff.
- `cargo clippy --all-targets -- -D warnings` and
  `cargo fmt --all -- --check` clean on `runtime-rs/Cargo.toml`, as the CI
  job runs them.
- A search showing the five handlers no longer call `admits_agent`,
  `creation_bag`, `host_workdir_refusal`, `refused_session_env` or
  `claim_workdir` directly; the only caller outside the core and registry is
  the admission step (the webhook's `trigger_env_key_allowed` and the form's
  cookie precondition stay).
- Note for the host: the spec's survey baseline records four known bubblewrap
  failures in `rig-runtime-core` tests on this host
  (`bwrap: Can't bind mount /oldroot/etc/hosts` and the throwaway
  trigger-handler sandbox test); a CI run on the merge request settles what the
  host cannot.

## Open decisions

None blocking the split. The module name (`session_admission` is the spec's
example, kept clear of `acp_transport::admission`), the shape of the refusal
type, and how the runtime-computed workdir flag travels into admission are the
developer's call, provided the typed refusal stays free of HTTP status and body
and the pins from task 1 stay green.
