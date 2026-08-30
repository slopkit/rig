---
name: github
description: Work with GitHub repositories, pull requests, Actions, and issues via gh and the GitHub MCP.
---

# GitHub layer

Use this skill when the task involves GitHub (repos, PRs, Actions, issues, or GitHub API).

## Capabilities

- **CLI**: `gh` for forge operations in the shell.
- **MCP**: server `github` (SecretSpec scope `github`) for structured tool calls.
- **Secrets**: `GITHUB_TOKEN` — never hard-code tokens.

## Workflows

### Pull request review

1. Resolve owner/repo and PR number from the user or `gh repo view`.
2. Fetch PR metadata and diff via MCP or `gh pr view` / `gh pr diff`.
3. Summarize intent, risks, and test gaps; do not approve or merge unless asked.

### Actions failure

1. Find the failed run with `gh run list` / MCP.
2. Inspect logs; propose a minimal fix grounded in the repo.

## Guardrails

- Prefer read-only operations unless the user explicitly requests a write.
- Scope secret access with reasons when spawning tools that need `GITHUB_TOKEN`.
