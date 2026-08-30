---
name: gitlab
description: Work with GitLab projects, merge requests, CI, and issues via glab and the GitLab MCP.
---

# GitLab layer

Use this skill when the task involves GitLab (projects, MRs, pipelines, issues, or GitLab API).

## Capabilities

- **CLI**: `glab` for interactive forge operations in the shell.
- **MCP**: server `gitlab` (SecretSpec scope `gitlab`) for structured tool calls.
- **Secrets**: `GITLAB_TOKEN`, optional `GITLAB_HOST` — never hard-code tokens.

## Workflows

### Merge request review

1. Identify project path / IID from the user or `git remote`.
2. Fetch MR metadata and diff via MCP or `glab mr view`.
3. Summarize intent, risks, and test gaps; do not approve or merge unless asked.

### CI failure

1. Locate the failing job with `glab ci` / MCP.
2. Pull logs; propose a minimal fix grounded in the repo.

## Guardrails

- Prefer read-only operations unless the user explicitly requests a write.
- Scope secret access with reasons (`secretspec --reason ...`) when spawning tools yourself.
