# Agency child and Cursor skill Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Finish `slopkit/rig` as an Agency child with a Cursor skill that can open `kit::*` work and dispatch remote agents on production Rig, plus 5Gi review apps that clean up.

**Architecture:** Keep Agency CI include and `.slopkit/config.ts`. Add `KIT_WEBHOOK_URL`, Push `deploy_review` / `stop_review`, and preview-specific `deploy.nix` env/PVC. Add `.cursor/skills/slopkit-agency/SKILL.md` for the three-way ask. Remote Agency sessions stay on production Rig.

**Tech Stack:** GitLab CI, SlopKit Push (`@main`), Nix `deploy.nix`, Bun tests, Cursor project skill, GitLab MCP (skill text only).

**Spec:** [`docs/superpowers/specs/2026-09-12-agency-child-design.md`](../specs/2026-09-12-agency-child-design.md)

## Global Constraints

- No `rig agency` CLI and no second work tracker inside Rig.
- Do not reimplement Agency tools (`mr_set_status`, `spec_split_to_plans`) in this repo.
- Kit-relay and Agency dispatch stay on production Rig (`https://relay.slopkit.dev/hooks/gitlab`). Do not point child webhooks at preview supervisors.
- Tracker is Agency `kit::spec` / `kit::epic` / `kit::task` MRs, not GitLab native Epics.
- Preview must not run `agency-*` role agents (no `KIT_TOKEN_*`, no Flue DB on preview).
- Do not add `flue.config.ts`.
- Preview PVC is **5Gi**. Production PVC stays **20Gi**.
- Review `auto_stop_in` is **1 day**. `on_stop: stop_review`.
- `GET /` stays public. Pin slopkit/push catalog component to `@main`.
- Learned `AGENTS.md` sections stay at most 12 bullets each. Merge, do not grow past 12.
- Conventional commits. Do not commit secrets, `node_modules`, or preview tokens in dotenv artifacts.

## File map

| File | Responsibility |
|------|----------------|
| `.slopkit/config.ts` | Child Agency config; `previewEnvironments: true` |
| `.gitlab-ci.yml` | `KIT_WEBHOOK_URL`, `deploy_review`, `stop_review`, 1-day auto-stop, preview token override |
| `deploy.nix` | Production vs preview env, 20Gi vs 5Gi, omit GitLab/Flue secrets on preview |
| `.cursor/skills/slopkit-agency/SKILL.md` | Three-way ask, dispatch path, managing `kit::*` MRs |
| `AGENTS.md` | Learned preference (three-way ask) and fact (webhook + `.slopkit/`) |
| `rig/tests/agency-child.test.ts` | File-level assertions for config, CI, deploy.nix, skill |

---

### Task 1: Child config and review-app CI

**Files:**
- Create: `rig/tests/agency-child.test.ts`
- Modify: `.slopkit/config.ts`
- Modify: `.gitlab-ci.yml` (after `stages:`, around `deploy:`)

**Interfaces:**
- Consumes: Push jobs `.push:review` / `.push:stop-review` from `slopkit/push/deploy@main`; Agency include already present
- Produces: `previewEnvironments: true`; `KIT_WEBHOOK_URL`; jobs `deploy_review` and `stop_review`; review job exports a fresh `RIG_RUNTIME_TOKEN` for that job only (not written to `push-environment.env`)

- [ ] **Step 1: Write the failing tests**

Create `rig/tests/agency-child.test.ts`:

```ts
import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../..");

function read(rel: string): string {
  return readFileSync(join(ROOT, rel), "utf8");
}

describe("agency child wiring", () => {
  test("enables preview environments in slopkit config", () => {
    expect(read(".slopkit/config.ts")).toContain("previewEnvironments: true");
  });

  test("points KIT_WEBHOOK_URL at the production relay", () => {
    const ci = read(".gitlab-ci.yml");
    expect(ci).toContain("KIT_WEBHOOK_URL: https://relay.slopkit.dev/hooks/gitlab");
  });

  test("defines review and stop jobs with a one-day auto stop", () => {
    const ci = read(".gitlab-ci.yml");
    expect(ci).toMatch(/deploy_review:\s*\n(?:  .*\n)*  extends: \.push:review/);
    expect(ci).toMatch(/stop_review:\s*\n(?:  .*\n)*  extends: \.push:stop-review/);
    expect(ci).toContain("auto_stop_in: 1 day");
    expect(ci).toContain("on_stop: stop_review");
  });
});
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: FAIL (`previewEnvironments: false`, no `KIT_WEBHOOK_URL`, no `deploy_review`)

- [ ] **Step 3: Enable previews in config**

In `.slopkit/config.ts` set `previewEnvironments: true`. Leave agents and `sync` as they are. Do not add `flue.config.ts`.

- [ ] **Step 4: Add webhook URL and review jobs**

In `.gitlab-ci.yml`, add a top-level `variables` block (after `stages:` is fine) containing only:

```yaml
variables:
  KIT_WEBHOOK_URL: https://relay.slopkit.dev/hooks/gitlab
```

Do not remove other jobs' `variables:` keys. GitLab merges job-level variables over this.

After the existing `deploy:` job, add:

```yaml
deploy_review:
  extends: .push:review
  before_script:
    - !reference [.push:ci-before, before_script]
    - |
      set -euo pipefail
      export RIG_RUNTIME_TOKEN="$(openssl rand -hex 32)"
  environment:
    name: review/$CI_COMMIT_REF_SLUG
    url: $PUSH_ENVIRONMENT_URL
    on_stop: stop_review
    auto_stop_in: 1 day

stop_review:
  extends: .push:stop-review
```

Copy the full `environment:` map (extends does not deep-merge). Do not append `RIG_RUNTIME_TOKEN` to `push-environment.env`. Production `deploy:` stays as it is (20Gi image, `needs: set-version`, default branch only).

If `!reference [.push:ci-before, before_script]` is missing after the component include, reference `.push:setup` instead. The review job must still clone Push and then override `RIG_RUNTIME_TOKEN` before `ci/run-deploy.sh`.

- [ ] **Step 5: Run tests to verify they pass**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add rig/tests/agency-child.test.ts .slopkit/config.ts .gitlab-ci.yml
git commit -m "$(cat <<'EOF'
Enable Agency previews and point the webhook at production relay.

EOF
)"
```

---

### Task 2: Preview isolation in deploy.nix

**Files:**
- Modify: `rig/tests/agency-child.test.ts` (add tests)
- Modify: `deploy.nix`

**Interfaces:**
- Consumes: `variables.PUSH_PREVIEW` (Push sets `PUSH_PREVIEW=1` on review jobs); `variables.RIG_RUNTIME_TOKEN` (Task 1 review job generates it)
- Produces: production env unchanged (20Gi, GitLab/Flue/KIT tokens); preview 5Gi, no `GITLAB_TOKEN` / `KIT_TOKEN_*` / `FLUE_DATABASE_URL` / `DATABASE_URL`; still `privileged = true` and `DEEPSEEK_API_KEY`

- [ ] **Step 1: Write the failing tests**

Append to `rig/tests/agency-child.test.ts`:

```ts
describe("deploy.nix preview isolation", () => {
  test("branches on PUSH_PREVIEW and uses a 5Gi preview volume", () => {
    const nix = read("deploy.nix");
    expect(nix).toContain("variables.PUSH_PREVIEW");
    expect(nix).toContain("5Gi");
    expect(nix).toContain("20Gi");
  });

  test("keeps GitLab and Flue secrets off the preview env", () => {
    const nix = read("deploy.nix");
    expect(nix).toContain("if preview then {} else");
    expect(nix).toMatch(/KIT_TOKEN_SCAFFOLDER/);
    expect(nix).toMatch(/FLUE_DATABASE_URL/);
    expect(nix).toContain("DEEPSEEK_API_KEY");
    expect(nix).toContain("privileged = true");
  });
});
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: FAIL (`variables.PUSH_PREVIEW` and `5Gi` missing)

- [ ] **Step 3: Split production vs preview in deploy.nix**

Replace `deploy.nix` with:

```nix
{ variables, ... }:
let
  preview =
    (variables.PUSH_PREVIEW or "") == "1"
    || (variables.PUSH_PREVIEW or "") == "true";
  storageSize = if preview then "5Gi" else "20Gi";
in
{
  app = {
    name = "slopkit-rig";
    type = "dockerfile";
    domain = "rig-runtime.slopkit.dev";

    env = {
      RIG_RUNTIME_PLAIN = "1";
      RIG_RUNTIME_PORT = "80";
      RIG_RUNTIME_TOKEN = variables.RIG_RUNTIME_TOKEN;
      RIG_DATA_DIR = "/data";
      GITLAB_HOST = "gitlab.techtailors.net";
      DEEPSEEK_API_KEY = variables.DEEPSEEK_API_KEY;
      SECRETSPEC_PROVIDER = "env";
    } // (if preview then { } else {
      GITLAB_TOKEN = variables.GITLAB_GROUP_ACCESS_TOKEN or
        variables.GITLAB_TOKEN;
      KIT_TOKEN_SCAFFOLDER = variables.KIT_TOKEN_SCAFFOLDER;
      KIT_TOKEN_PLANNER = variables.KIT_TOKEN_PLANNER;
      KIT_TOKEN_DEVELOPER = variables.KIT_TOKEN_DEVELOPER;
      KIT_TOKEN_REVIEWER = variables.KIT_TOKEN_REVIEWER;
      KIT_TOKEN_TESTER = variables.KIT_TOKEN_TESTER;
      # In-cluster Postgres (db-operator → postgresql.postgresql.svc).
      # Group FLUE_DATABASE_URL stays @127.0.0.1 for discworld kubectl-postgres-tunnel.
      FLUE_DATABASE_URL =
        "postgres://${variables.FLUE_PG_USER}:${variables.FLUE_PG_PASSWORD}@postgresql.postgresql.svc.cluster.local:5432/${variables.FLUE_PG_DATABASE}?sslmode=disable";
      DATABASE_URL =
        "postgres://${variables.FLUE_PG_USER}:${variables.FLUE_PG_PASSWORD}@postgresql.postgresql.svc.cluster.local:5432/${variables.FLUE_PG_DATABASE}?sslmode=disable";
    });

    # Production must stay 20Gi (fast-essential cannot expand). Preview is 5Gi
    # in a unique slopkit-rig-rev-* namespace; stop_review deletes that namespace.
    storage.enable = true;
    storage.size = storageSize;
    storage.path = "/data";

    replicas = 1;

    components.relay = {
      dockerfile = "Dockerfile";
      port = 80;
      prefix = [ "/" ];
      healthPath = "/healthz";
      privileged = true;
      storage.enable = true;
      storage.size = storageSize;
      storage.path = "/data";
    };
  };
}
```

Push already force-sets `app.name` to `slopkit-rig-rev-<slug>` and `app.preview = true` on review deploys. Do not set `app.preview` here.

- [ ] **Step 4: Run tests to verify they pass**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add rig/tests/agency-child.test.ts deploy.nix
git commit -m "$(cat <<'EOF'
Isolate preview runtime env and cap the review PVC at 5Gi.

EOF
)"
```

---

### Task 3: Cursor Agency skill

**Files:**
- Create: `.cursor/skills/slopkit-agency/SKILL.md`
- Modify: `rig/tests/agency-child.test.ts`

**Interfaces:**
- Consumes: GitLab MCP (`create_merge_request`, notes, search) at runtime; Agency labels `kit::spec` / `kit::epic` / `kit::task` / `status::*`
- Produces: project skill that asks the three-way choice before writing code

- [ ] **Step 1: Write the failing test**

Append to `rig/tests/agency-child.test.ts`:

```ts
describe("slopkit-agency skill", () => {
  test("asks local vs dispatch vs execute without the skill", () => {
    const skill = read(".cursor/skills/slopkit-agency/SKILL.md");
    expect(skill).toContain("name: slopkit-agency");
    expect(skill).toContain("Keep in Cursor");
    expect(skill).toContain("Dispatch to Rig");
    expect(skill).toContain("Execute without the Agency skill");
    expect(skill).not.toContain("mr_set_status");
    expect(skill).not.toContain("disable-model-invocation: true");
  });
});
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: FAIL (skill file missing)

- [ ] **Step 3: Write the skill**

Create `.cursor/skills/slopkit-agency/SKILL.md` with this exact body (do not add `disable-model-invocation`; the agent should pick this up from the description):

```markdown
---
name: slopkit-agency
description: Manages SlopKit Agency kit::spec, kit::epic, and kit::task work for slopkit/rig and dispatches implementation to remote Agency agents on production Rig. Use when asked to manage tasks or epics, open Agency work, implement something that might belong on Rig, or choose local vs remote agents.
---

# SlopKit Agency

This repo is an Agency child. Tracker is GitLab `kit::*` MRs. Remote agents run on production Rig via kit-relay. Do not reimplement Agency tools in this repo.

## Ask first

Before writing code, ask which of these to do. Do not default.

1. **Keep in Cursor.** This session implements. Keep using this skill for specs, `.slopkit/`, and GitLab `kit::*` tracking when the work is a tracked item.
2. **Dispatch to Rig.** Open Agency work (`kit::spec`, or `kit::task` when the user asked for one ticket) and hand implementation to remote agents on production Rig.
3. **Execute without the Agency skill.** Implement here as a normal coding session. No `.slopkit/` files, no kit MRs, no `@kit-*` comments.

## Dispatch

1. Write `.slopkit/specs/<slug>/SPEC.md` (or a single task plan under `.slopkit/plans/tasks/` when the user already sized it tiny).
2. Open a draft MR with `kit::spec` or `kit::task` and `status::draft` using GitLab MCP.
3. Push so kit-relay upserts.
4. Comment `@kit-scaffolder` or `@kit-developer` as the loop requires.

Do not call `mr_set_status` or `spec_split_to_plans`. Remote agents own those.

## Manage

List open `kit::*` MRs, read notes, comment to resume, report Rig session links from notes. A human, or this session at the user's request, can leave `status::blocked`. Do not flip agent status labels the way roles do.

Agency dispatch always targets production Rig (`https://relay.slopkit.dev/hooks/gitlab`). Preview URLs are for Tester and for `rig session create` against the review app, not for kit-relay.
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add .cursor/skills/slopkit-agency/SKILL.md rig/tests/agency-child.test.ts
git commit -m "$(cat <<'EOF'
Add a project skill that asks before dispatching Agency work to Rig.

EOF
)"
```

---

### Task 4: Learned AGENTS.md bullets

**Files:**
- Modify: `AGENTS.md` (`## Learned User Preferences`, `## Learned Workspace Facts`)

**Interfaces:**
- Consumes: three-way ask from Task 3; `KIT_WEBHOOK_URL` from Task 1
- Produces: one preference bullet and one fact update; still ≤12 bullets per learned section

- [ ] **Step 1: Write the failing test**

Append to `rig/tests/agency-child.test.ts`:

```ts
describe("AGENTS.md agency loop", () => {
  test("records the three-way ask and production webhook", () => {
    const md = read("AGENTS.md");
    expect(md).toContain("Keep in Cursor");
    expect(md).toContain("Dispatch to Rig");
    expect(md).toContain("Execute without the Agency skill");
    expect(md).toContain("https://relay.slopkit.dev/hooks/gitlab");
    expect(md).toContain(".slopkit/");
  });
});
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: FAIL (learned sections lack those strings)

- [ ] **Step 3: Update learned sections without exceeding 12 bullets**

In `## Learned User Preferences`, **replace** the existing bullet that begins `Pulled agents and the local runtime must work without a workspace flake.nix` (that fact already lives under Learned Workspace Facts) with:

```
- When asked to implement something, ask which of: Keep in Cursor (this session implements, Agency skill still tracks kit work), Dispatch to Rig (open kit::spec or kit::task and hand off to remote Agency agents on production Rig), or Execute without the Agency skill (no .slopkit/ files, no kit MRs). Do not default.
```

In `## Learned Workspace Facts`, **extend** the existing GitLab-project bullet (do not add a 13th bullet) so it also contains:

```
Agency child webhook is `https://relay.slopkit.dev/hooks/gitlab`. Overlays live under `.slopkit/` (`config.ts`, specs, plans). `kit:ensure-agent-members` is the manual default-branch job from the Agency template. Register the project webhook (push, issue, MR, note) with that URL; do not only document it.
```

Keep the rest of that bullet (project path, website, install.sh) intact.

- [ ] **Step 4: Run tests to verify they pass**

Run: `bun test rig/tests/agency-child.test.ts`

Expected: PASS

- [ ] **Step 5: Register the webhook (manual, once)**

Do not put a live GitLab call in unit tests. If `GITLAB_TOKEN` or `GITLAB_GROUP_ACCESS_TOKEN` is available in the environment, register the hook:

```bash
api="https://gitlab.techtailors.net/api/v4/projects/slopkit%2Frig/hooks"
token="${GITLAB_TOKEN:-$GITLAB_GROUP_ACCESS_TOKEN}"
curl --fail --show-error --header "PRIVATE-TOKEN: ${token}" "$api" \
  | bun -e 'const hooks = await Bun.stdin.json(); const url = "https://relay.slopkit.dev/hooks/gitlab"; process.exit(hooks.some((h) => h.url === url) ? 0 : 2)'
```

If that exits 2 (missing), POST:

```bash
curl --fail --show-error \
  --header "PRIVATE-TOKEN: ${token}" \
  --header "Content-Type: application/json" \
  --data '{"url":"https://relay.slopkit.dev/hooks/gitlab","push_events":true,"issues_events":true,"merge_requests_events":true,"note_events":true,"enable_ssl_verification":true}' \
  "$api"
```

If the token is absent, skip and leave a note in the commit message body that webhook registration is still pending. Do not print the token.

- [ ] **Step 6: Commit**

```bash
git add AGENTS.md rig/tests/agency-child.test.ts
git commit -m "$(cat <<'EOF'
Record the Agency three-way ask and production webhook in AGENTS.md.

EOF
)"
```

---

## Spec coverage

| Spec requirement | Task |
| --- | --- |
| `KIT_WEBHOOK_URL` production relay | Task 1 |
| Register webhook (push/issue/MR/note) | Task 4 step 5 |
| `previewEnvironments: true` | Task 1 |
| No empty `.slopkit/specs` stub tree | no task creates one |
| `kit::*` tracker, staged split owned by Agency | Task 3 skill text |
| `kit:ensure-agent-members` stays template job | Task 4 fact |
| No `flue.config.ts`, no `rig agency` CLI | Global + Task 3 |
| Three-way ask | Task 3, Task 4 |
| Dispatch via `.slopkit/` + GitLab MCP, not Agency tools | Task 3 |
| Managing MRs / blocked | Task 3 |
| `deploy_review` / `stop_review`, 1-day auto-stop | Task 1 |
| Preview 5Gi, own token, no prod Flue/GitLab/KIT secrets | Task 1 token, Task 2 env |
| `privileged = true`, `DEEPSEEK_API_KEY` on preview | Task 2 |
| Agency sessions on production Rig | Task 3 skill, Task 1 webhook |
| File tests, no live webhook unit test, no new Nix checks | Tasks 1–4 |

## Placeholder / consistency

- Token name is `RIG_RUNTIME_TOKEN` in Task 1 (job export) and Task 2 (`variables.RIG_RUNTIME_TOKEN`).
- Preview size is `5Gi` in tests and `deploy.nix`.
- Skill option titles match Task 3 test strings and Task 4 AGENTS.md strings.
- Job name `stop_review` matches `on_stop: stop_review`.
