# Process tab trigger logs and OpenCode harness runner

Status: draft (kit::spec). Scope: Slack mention prompts must run OpenCode, and the
session Process tab must show trigger and process output with timestamps and
category filters.

## Problem Statement

A Slack `app_mention` upserts the session named after the agent image and queues
the rendered prompt. `runSessionHarness` (`runtime/src/harness-runner.ts`) needs
`harness.json` in the session home, and only the Flue harness module writes one
(`modules/harness/flue.nix`, service mode). `slack-agent` is an OpenCode stack
(`opencode.json`, `slack.send-message`, DeepSeek) with no Flue layer, so the run
returns `no harness.json in /data/sessions/<id>/home — agent stack declares no
harness runner` and the mention never gets a reply. Observed on session
`523d6967-b605-4d46-9816-1edc742885ab`; the eyes handler still succeeded, because
handlers do not need a harness.

Trigger work is also invisible on the session page:

- `spawnHandler` (`runtime/src/triggers/handler.ts`) spawns `bun <handler>` with
  inherited stdio, so handler output lands on the supervisor's stderr and is
  dropped.
- Prompt enqueue and rejection lines go to `runtimeLog` only
  (`runtime/src/triggers/prompt.ts`).
- Process frames already carry `at`, `channel`, and `text`, but the Process pane
  renders `text` only (`runtime/src/web/page.ts`), with no source label and no
  filter. Telling a webhook handler from harness stdout means `kubectl logs`.

## Solution

OpenCode agents emit a one-shot harness runner, so `runSessionHarness` can start
`opencode run` with the prompt. Flue keeps owning `harness.json` when the Flue
layer is on the stack. One rig conversation keeps one OpenCode session, so the
second mention in a Slack thread continues where the first left off.

Process frames gain a `category`, and the Process tab renders `at` plus filter
chips. Trigger handler IO and the trigger enqueue/reject lines land on the
session the webhook targeted.

## Delivery shape

- Size: medium
- Shape: epic+tasks
- Rationale: two ships of one session-logs feature. The OpenCode runner fixes the
  mention reply; categorized frames plus the filtered pane make trigger work
  readable. The runtime frame work and the pane ship together, because neither
  is demonstrable alone, and the runner is independent of both.
- Tasks at epic split (confirmed by the human on this MR):
  `opencode-one-shot-runner` (harness.json, helper, `./` path rule, session-id
  continuity) and `process-log-categories` (category field and writers, trigger
  tee, Process tab timestamps and chips).

## User Stories

1. As someone mentioned in Slack, I want slack-agent to run OpenCode on that
   mention, so that it replies in the thread with `slack.send-message`.
2. As an operator watching a mention session, I want trigger handler output and
   the enqueue/reject lines in the Process tab, so that I can see why a mention
   did or did not run.
3. As an operator reading the Process tab, I want a timestamp on every frame, so
   that I can line up a Slack event with a log line.
4. As an operator, I want to filter Process frames by category, so that I can
   hide supervisor noise while a trigger runs.
5. As an operator with more than one category selected, I want a category label
   on each frame, so that I can tell trigger output from harness stdout.
6. As someone continuing a Slack thread, I want the agent to stay in the same
   OpenCode session across mentions, so that the conversation does not restart
   from scratch.

## Acceptance

- `slack-agent` and `deepwriter` materialize `harness.json` (run mode) pointing at
  an OpenCode helper; `devops`, `github-skill-demo`, and the empty materialize do
  not, and still report `no harness.json` when prompted.
- An agent that stacks both `flue` and a model layer materializes service-mode
  `harness.json`.
- A Slack mention on `slack-agent` produces an `opencode run` invocation whose
  prompt is the rendered mention, and the run's stdout reaches the session
  transcript and the Process tab.
- A second mention for the same conversation id reuses the OpenCode session id
  from the first run, through a stored mapping under
  `$XDG_STATE_HOME/opencode-run/` when the CLI needs one. A stale stored id still
  runs, on a fresh session.
- Every Process frame carries `category`; harness output is `harness`, session
  services are `service`, trigger IO and trigger notices are `trigger`, and
  everything else is `supervisor`.
- A webhook with a matching prompt trigger appends `trigger` frames (handler
  stdout/stderr, enqueue, reject) to the target session, and still returns 202,
  or 409 when the session is stopped/failed.
- The Process tab renders a time for every frame, offers the four category chips
  with all categories enabled, and shows the category label only while more than
  one chip is selected.
- `bun run test:nix`, `bun test runtime/tests`, and the static-page tests pass.

## Implementation Decisions

### OpenCode one-shot runner

- The OpenCode harness module emits `harness.json`
  `{ "mode": "run", "run": ["bash", "./harness/opencode/run.sh"] }` plus the helper
  at `harness/opencode/run.sh`. Gate both on `models.default != null`: an agent
  that declares no model has nothing to answer a prompt with, and today only
  `layers/deepseek` provides the model and the `opencode` CLI. This keeps the
  `no harness.json` skip meaningful for `devops`, `github-skill-demo`, `support`,
  and the empty materialize instead of spawning a missing binary.
- The helper is a real bash file in the repo (`modules/harness/opencode-run.sh`,
  read into the generated `files` entry) rather than a heredoc inside `opencode.nix`,
  so it stays readable and lintable. Materialize writes generated `files` without
  an exec bit, so the run argv names `bash` (always present in the session root,
  and `bwrapEnterArgs` sets `PATH=/bin:/usr/bin`) and never relies on `chmod +x`.
- `run.sh` parses `--id`, `--message`, and `--data`, and maps the message onto
  `opencode run` as a positional argument. `--data` has no OpenCode equivalent
  and is ignored. The helper prints nothing of its own and exits with OpenCode's
  code, so `end_turn`/`error` still reflect the run.
- One rig conversation id keeps one OpenCode session. The helper receives the id
  as `--id` (`buildHarnessArgv`; `conversationIdFromWork` in
  `runtime/src/harness-runner.ts` falls back to the rig session id, so trigger
  prompts always carry one). Try these mechanisms in order and take the first the
  pinned CLI actually supports; do not carry two of them at once.
  1. Pass the id straight through. If `opencode run --session <unknown id>`
     creates the session instead of rejecting it, forward `--id` as `--session`
     and store nothing. Verify in a session root: run the same id twice and check
     the second run continues rather than errors. This is the preferred outcome,
     because both sides then share one id by construction.
  2. Store the mapping in the session home. The home is the persisted per-session
     copy (`$RIG_DATA_DIR/sessions/<id>/home` on the relay PVC), it is writable at
     run time, and `sandbox.json` `fs.writeAllow` is advisory on the nix backend,
     so state survives suspend/resume and supervisor restarts.
     - Path `$XDG_STATE_HOME/opencode-run/<conversationId>`, one OpenCode session
       id per line, written atomically (`printf` to a temp name, then `mv`).
       `bwrapEnterArgs` already sets `XDG_STATE_HOME=/home/agent/.local/state`.
     - Stored id present → `opencode run --session <stored> <message...>`. Absent,
       or no `--id` → run without `--session`; record the id only when `--id` was
       given.
     - Learn the created id from a surface the pinned CLI promises: the run's own
       output (tee stdout, match the session id it prints) or OpenCode's own
       session store under `$XDG_DATA_HOME/opencode` for this home. Confirm which
       one exists before relying on it; do not parse a log format the CLI does not
       guarantee.
     - A stale or rejected stored id falls back to a fresh run and rewrites the
       file. Continuity must never turn a mention into a failure.
     - Nothing else keys the file, and the helper writes only inside the session
       home.
  3. If neither works, run without `--session` and record the limitation in the
     helper comment. Do not fake continuity.
- A mention run must not stall on a permission prompt. `slack-agent` already sets
  `disableNativeTools`, which writes an explicit `permission` block
  (`"*" = "deny"`, layer tools `"allow"`), so layer tools never ask. The helper
  passes OpenCode's auto-approve flag only if the pinned CLI has one: confirm with
  `opencode run --help` in a session root, and if the flag is absent, rely on the
  `permission` block and document that choice in the helper's comment. Do not
  guess a flag name.
- The runner gains one harness-agnostic rule instead of an OpenCode switch: a
  `run[0]` starting with `./` is resolved against the session home and passed to
  bwrap as the guest path (`./harness/opencode/run.sh` → `/home/agent/harness/opencode/run.sh`).
  Bare names (`flue-agent-server`) and absolute paths pass through unchanged. No
  `/home/agent` literal in Nix, and materialized config stays meaningful outside
  the guest.
- The resolved argv must keep `harnessProcessId` returning `harness:opencode`
  (the path match), because that id is what `secretGuard.json` privileges so
  OpenCode sees real `DEEPSEEK_API_KEY` with its static BoringSSL. Do not rename
  the helper directory.
- Harness write order in `modules/harness/default.nix` is `opencode`, `claude`,
  `flue`, and Flue overwrites `harness.json` last. That order is now load-bearing,
  so a Flue stack always lands service mode. Keep it and assert it.
- `slack-agent` already stacks `deepseek` and `slackChat`. No layer change is
  needed; the image is republished by the existing `publish-images` job on the
  default branch.
- Update the stale sentence in
  `docs/superpowers/specs/2026-09-07-flue-session-service-design.md` that claims
  OpenCode keeps a `run` harness.json, to say that the OpenCode harness now emits
  one and shells out to `opencode run`.

### Process log categories

- `LogFrame` gains `category?: "supervisor" | "harness" | "service" | "trigger"`
  (`runtime/src/session-logs.ts`). Missing category means `supervisor`, so the
  existing supervisor progress writers (`sessions.ts`, `backends/nix.ts`,
  `progress.ts`) need no change and old tests keep passing.
- Explicit writers: harness stdout/stderr → `harness` (`defaultSpawnHarness`);
  session service output → `service` (`session-services.ts`); trigger handler IO,
  enqueue, and reject → `trigger`.
- `spawnHandler` pipes stdout and stderr and takes an optional log sink plus
  session id, mirroring `defaultSpawnHarness`. Non-zero exit and timeout notices
  become `trigger` frames as well as the existing `log` line. Timeout and non-zero
  exit still do not change the 202.
- Session resolution moves ahead of handler fan-out in `runtime/src/routes/webhooks.ts`:
  extract the upsert from `upsertAndPrompt` into a resolver that runs once per
  request, spawn handlers with that session id, then enqueue the prompt against
  the already-resolved session. Handler frames land on the target session
  (including when the prompt path answers 409) instead of supervisor stderr.
- A request with no matching prompt trigger resolves no session, creates none, and
  leaves handler IO on supervisor stderr. Do not create a session to hold handler
  logs.
- Keep the existing `runtimeLog` lines for enqueue and reject; add the `trigger`
  frames next to them. Do not add new frames for harness start/exit or webhook
  match.
- ACP (`stream: "session"`) frames stay as they are; categories describe Process
  frames.

### Process tab

- Each appended frame renders one compact local timestamp (`at`, hour:minute:second)
  followed by the text. One timestamp per frame, not per embedded newline.
- Four chips (`supervisor`, `harness`, `service`, `trigger`) sit above the pane,
  all enabled by default. Filtering is client-side over the frames already in the
  DOM: every rendered frame carries `data-category` and chips toggle visibility.
  No server-side filter parameter.
- The category label is present in the DOM for every frame and hidden by CSS
  unless the pane carries a multi-category class, which the client toggles when
  more than one chip is selected. Label visibility rule stays testable from the
  static HTML.
- Keep the existing `stderr` styling, the Session tab, the creating-session
  notice, and the `#process` hash handling unchanged.
- Categories ride on `/v1/sessions/:id/logs/ws` frames, so the supervisor
  contract changes: the default-branch `set-version` job bumps
  `runtime/package.json` on merge. Do not hand-edit the version in this work.

## Testing Decisions

Test external behavior: materialized files, the argv the runner spawns, the frames
a webhook leaves on a session, and the markup the Process tab ships. Do not assert
helper internals line by line.

- Nix flake checks (`bun run test:nix`, `nix flake check`):
  - `slack-agent` and `deepwriter` have `harness.json` with
    `run == ["bash","./harness/opencode/run.sh"]` and the helper file present.
  - `devops`, `github-skill-demo`, and the empty materialize have no
    `harness.json` and no `services.json`; the `harness-modules` check loops must
    be split so `deepwriter` is asserted for the new shape.
  - A synthetic agent with `flue` and `deepseek` gets
    `.mode == "service"` in `harness.json` (write order).
  - Run the helper with a stub `opencode` earlier on `PATH`: it receives `run`, the
    message, and exits with the stub's code.
  - Session continuity with the same stub, which prints a session id and appends
    its argv to a file: first run with `--id A` passes no `--session` and stores
    the printed id; a second run with `--id A` passes `--session <stored>`; a
    pre-seeded id the stub rejects falls back to a run without `--session` and
    rewrites the file; a run with no `--id` stores nothing.
- Runtime (`bun test runtime/tests`):
  - `./harness/opencode/run.sh` resolves to `/home/agent/harness/opencode/run.sh`
    while `flue-agent-server` and absolute paths are untouched.
  - `harnessProcessId` returns `harness:opencode` for the resolved OpenCode argv.
  - A fixture home with the helper plus `harness.json` makes `runSessionHarness`
    spawn argv that starts with `bash` and the helper path and includes
    `--message`; a home without `harness.json` keeps the current skip message.
  - Categories: harness output is `harness`, service output is `service`, a frame
    with no category reads `supervisor`, and the owner writers above set what
    Acceptance states.
  - Webhook with a prompt trigger and a handler trigger: the session exists before
    the handler spawns, handler stdout lands as a `trigger` frame with channel
    `stdout`, enqueue is a `trigger` frame, and timeout / non-zero still answer
    202.
- Web: `renderSessionDetailPage` contains the timestamp span, the four chips, and
  the client rule that toggles the multi-category class. Keep the existing
  creating-session and `#process` assertions.

## Out of Scope

- Giving `support` a model, OpenCode package, or reply tool. Its mention prompt
  keeps failing with the `no harness.json` notice.
- A Claude `harness.json` one-shot runner.
- MCP server stdout on the Process tab (still ignored).
- Changing webhook auth, kinds, Mustache rendering, or Slack HMAC.
- AG-UI, a third log tab, or server-side log filtering.
- Auto-pull of an agent on a webhook 404.
- Reading or resuming an OpenCode session from the CLI or the session page. The
  mapping goes one way: the helper owns it, the supervisor never sees it.

## Further Notes

- Verified against this checkout: `runSessionHarness` requires `harness.json`;
  `defaultSpawnHarness` already tags process frames with `channel` and `at`;
  `handlers/logs-ws.ts` serialises whole frames, so `category` needs no protocol
  work beyond the field; nothing outside `runtime/` consumes log frames.
- Unverifiable from here: the pinned OpenCode CLI's auto-approve flag, whether
  `opencode run` prints the assistant text to stdout, and whether `--session`
  accepts an unknown id. Confirm all three inside a session root (`rig shell`)
  before finishing the helper; the mention reply only reaches Slack if the tool
  call actually happens, and the continuity mechanism depends on the third
  answer.
- Acceptance stops at CI: green `test:nix`, runtime tests, and the static-page
  tests. A live mention is operator work, not a task deliverable. Two things
  matter if someone does run one: session homes are a copy of the materialize
  store path, so a session created before the republish keeps the old home and
  still fails (use a session created after the new image lands, for example the
  documented `?session=<name>` query on the webhook URL), and the relay runs the
  default-branch deploy, whose automatic version bump is what recycles the
  supervisor.
