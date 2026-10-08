# Agency child and Cursor skill

Date: 2026-09-12
Status: accepted (implemented in de97915; preview `GITLAB_TOKEN` scope corrected in 7490c12)
Related: [`2026-09-07-flue-session-service-design.md`](./2026-09-07-flue-session-service-design.md),
Agency `AGENTS.md` (GitLab `slopkit/agency`)

## Problem

`slopkit/rig` already includes Agency CI and has `.slopkit/config.ts`, but
there is no operating loop. You cannot create `kit::spec` / `kit::epic` /
`kit::task` work from Cursor and have remote Agency agents on production Rig
implement it. Review apps for the runtime are also missing, so Tester has no
branch URL.

## Goals

- Finish this repo as an Agency child, same shape as `slopkit/site`.
- Add a project Cursor skill that can create Agency work and, when asked,
  dispatch implementation to remote agents on production Rig.
- Ship MR review apps of the runtime so Tester (and a human) can hit the
  branch URL, including `rig session create` against that preview.
- Tear review apps down so namespaces and PVCs do not linger.

## Non-goals

- A `rig agency` CLI or a second work tracker inside Rig.
- Reimplementing Agency tools (`mr_set_status`, `spec_split_to_plans`) in
  this repo.
- Pointing kit-relay at preview runtimes. Agency dispatch stays on production
  Rig.
- GitLab native Epics as the tracker. Tracker is Agency `kit::*` MRs.
- Running `agency-*` role agents on preview (no `KIT_TOKEN_*`, no Flue DB on
  preview).
- `flue.config.ts` in this repo.

## Decision summary

1. GitLab child wiring: webhook + `KIT_WEBHOOK_URL` + `previewEnvironments`.
2. Project skill at `.cursor/skills/slopkit-agency/SKILL.md` with a three-way
   ask before writing code.
3. Push review apps: unique namespace, 5Gi PVC, generated token, no prod
   Flue/GitLab secrets. Agency sessions still run on production Rig.

---

## GitLab wiring

CI already includes `slopkit/agency` `templates/gitlab-ci/agentic.yml` and
`.slopkit/config.ts` enables all five agents.

Add:

- `KIT_WEBHOOK_URL: https://relay.slopkit.dev/hooks/gitlab` (same as
  `slopkit/site`).
- Register the project webhook (push, issue, MR, note). Do not only document
  the URL. `kit:sync-webhook` stays issue to filesystem. Comments and labels go
  relay to production Rig sessions named `agency-{projectId}-{mrIid}-{role}`.
- `previewEnvironments: true` in `.slopkit/config.ts`.
- Specs and plans under `.slopkit/specs/` and `.slopkit/plans/` when work
  exists. Do not add an empty stub tree.
- Tracker labels: `kit::spec`, `kit::epic`, `kit::task`, plus `status::*`.
  Staged split stays Agency's: spec merge then Scaffolder split; epic merge
  then tasks.
- `kit:ensure-agent-members` stays the existing manual default-branch job from
  the template.

Record the loop in this repo's `AGENTS.md` learned sections (webhook URL,
`.slopkit/` overlays, ask-before-implement). No `flue.config.ts`.

## Cursor skill

Path: `.cursor/skills/slopkit-agency/SKILL.md` (project skill, not personal,
not a new MCP, no scripts).

The description should match when this session is asked to manage tasks or
epics, open Agency work, or implement something that might belong on Rig.

**Ask first.** Before writing code, ask which of these to do. Do not default.

1. **Keep in Cursor.** This session implements. The Agency skill still applies
   for specs, `.slopkit/`, and GitLab `kit::*` tracking when the work is a
   tracked item.
2. **Dispatch to Rig.** Open Agency work (`kit::spec`, or `kit::task` when
   the user asked for one ticket) and hand implementation to remote agents on
   production Rig.
3. **Execute without the Agency skill.** Implement here as a normal coding
   session. No `.slopkit/` files, no kit MRs, no `@kit-*` comments.

**Dispatch path.** Write `.slopkit/specs/<slug>/SPEC.md` (or a single task
plan when the user already sized it tiny). Open a draft MR with the kit label
and `status::draft` via GitLab MCP. Push so kit-relay upserts. Hand-off is
labels plus an MR comment (`@kit-scaffolder` / `@kit-developer` as the loop
requires). Remote agents own Agency tools.

**Managing.** List open `kit::*` MRs, read notes, comment to resume, report Rig
session links from notes. A human, or this session at the user's request, can
leave `status::blocked`. Do not flip agent status labels the way roles do.

One `AGENTS.md` learned bullet: when asked to implement, ask the three-way
choice. The skill holds the procedure.

## Preview isolation and cleanup

Review apps exist so Agency Tester can hit this branch's runtime HTTP UI and
API, and so a human can run a session there. They are not a second Agency
fleet.

**Lifecycle.** Same Push jobs as `slopkit/site`:

- `deploy_review` extends `.push:review` on merge request pipelines. Push
  names the app `slopkit-rig-rev-<slug>`, unique namespace, `app.preview =
  true`, SSO off.
- `stop_review` extends `.push:stop-review`. Stop deletes that namespace. The
  PVC goes with it. Push already refuses names that are not `*-rev-*`.
- GitLab `on_stop: stop_review` on merge or close. Override `auto_stop_in` to
  **1 day** (the template default is 1 week).
- `PUSH_ENVIRONMENT_URL` is the Tester URL
  (`https://slopkit-rig-rev-<slug>.slopkit.dev/`). `KIT_WEBHOOK_URL` stays the
  production relay.

**Isolation.** Push already sets `PUSH_PREVIEW=1` on review jobs.
`deploy.nix` branches on `variables.PUSH_PREVIEW` and must not reuse production
`/data`, `RIG_RUNTIME_TOKEN`, `FLUE_DATABASE_URL`, `GITLAB_TOKEN`, or
`KIT_TOKEN_*`. Preview gets:

- `privileged = true` (same image, bwrap).
- Its own **5Gi** PVC and empty `/data`.
- A `RIG_RUNTIME_TOKEN` generated in the review job.
- Model keys (`DEEPSEEK_API_KEY`) so a harness can start.
- No Flue secrets. `GET /` stays public. Session create against the preview
  URL uses the preview token (`rig runtime login` / session create
  on `https://slopkit-rig-rev-<slug>.slopkit.dev`).
- `GITLAB_TOKEN` moved onto preview later (7490c12, see As built below).

A pulled agent can run on preview. `agency-*` role images that comment as
kit-developer are out of scope for preview.

## Testing

No new Nix composition checks. This is child wiring plus a Cursor skill.

- CI YAML: `deploy_review` / `stop_review` exist, `KIT_WEBHOOK_URL` is set,
  review `auto_stop_in` is 1 day. Default-branch `deploy` and package jobs stay
  unchanged.
- `.slopkit/config.ts` has `previewEnvironments: true`.
- The skill states the three-way ask and the dispatch path.
- Review job dotenv has `PUSH_ENVIRONMENT_URL`. Preview deploy uses 5Gi plus
  a generated token and omits prod Flue tokens. `GITLAB_TOKEN` arrives on
  preview later (7490c12).
- Manual once: register the GitLab webhook; confirm `kit:ensure-agent-members`
  can run. Do not add a live webhook call to unit tests.

## Ownership

| Piece | Owner |
| --- | --- |
| Child include, webhook, `.slopkit/config.ts` | this repo |
| Cursor skill + learned `AGENTS.md` bullets | this repo |
| Preview `deploy.nix` / CI review jobs | this repo (Push lifecycle) |
| Role agents, `mr_set_status`, staged split | Agency (`slopkit/agency`) |
| Named sessions `agency-*-*` | production Rig + kit-relay |

## As built (7490c12)

Preview now carries `GITLAB_TOKEN`. That softens the isolation rule above, deliberately and
with a scope.

[`deploy.nix`](../../../deploy.nix) moved `GITLAB_TOKEN` out of the production-only branch,
so both environments take `variables.GITLAB_GROUP_ACCESS_TOKEN or variables.GITLAB_TOKEN`.
The reason is the gawk agent-mode review app: it pushes its dashboard repo from a session
running on the preview runtime.

The token only reaches a session because a layer asks for it. The runtime resolves no
secret name of its own; it reads the materialized SecretSpec manifest and resolves what
composed layers declare. The gawk layer lists `GITLAB_TOKEN`, and this repo's own
[`layers/gitlab`](../../../layers/gitlab/default.nix) does the same (`required = true`), so
the value has to exist in the runtime env for the scope to resolve. Set it only on
production and a preview session sees nothing to resolve, and the push fails.

What preview still does not get: `FLUE_DATABASE_URL` and `DATABASE_URL` stay
production-only, preview keeps its own 5Gi PVC and empty `/data`, its `RIG_RUNTIME_TOKEN`
comes from the review job, and the per-role `KIT_TOKEN_<ROLE>` PATs still arrive per
session from the trigger's `x-kit-session-env` header rather than from the runtime. So a
preview session can push to the GitLab group as the token's user and still cannot read the
Flue database or the role PATs.

One consequence worth stating plainly: the review app runs with a group token, so anything
running there can write to the group. It is a one-day, `slopkit-rig-rev-<slug>` app, not a
general-purpose environment for third-party agents.

`deploy_review` fires on `merge_request_event`, so `GITLAB_GROUP_ACCESS_TOKEN` has to be
visible to merge-request pipelines. A protected variable resolves empty there, the preview
session gets no token, and the push fails again for a different reason.
