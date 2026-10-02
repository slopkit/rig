# forge
Provides `gh`, `glab`, and `jj`.

Tokens are read from the environment: `GH_TOKEN` (or `GITHUB_TOKEN`) for `gh`,
`GITLAB_TOKEN` for `glab`. `GITLAB_HOST` defaults to `gitlab.com`; set it for a
self-hosted instance and add that domain to `sandbox.network.allow`.
