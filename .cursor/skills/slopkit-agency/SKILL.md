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

Do not call Agency mutation tools. Remote agents own those.

## Manage

List open `kit::*` MRs, read notes, comment to resume, report Rig session links from notes. A human, or this session at the user's request, can leave `status::blocked`. Do not flip agent status labels the way roles do.

Agency dispatch always targets production Rig (`https://relay.slopkit.dev/hooks/gitlab`). Preview URLs are for Tester and for `rig session create` against the review app, not for kit-relay.
