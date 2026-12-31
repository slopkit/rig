---
mr_iid: 344
---
# Format the SSH, forge and trigger provider Nix files and delete their nixfmt waivers

## Problem statement

`.protector/expect.nix` holds 44 waivers on current main, every one
`nixfmt/nixfmt`. The layout is current: `.protector/stack.nix` and
`.protector/expect.nix` sit in `.protector/`, no legacy root file remains, and
every `rev` pinned in `stack.nix` appears in `.protector/flake.nix` and
`.protector/flake.lock`. The local `protector` binary reports itself as `0.1.0`
and rejects `.protector/stack.nix` with `Unknown field
backends.gitlab-ci.dependsOn`, so `protector sync --check` cannot run here; the
pins were compared by hand and match, and `.gitlab-ci.yml` pins the same
protector build. The MR pipeline's `protector:check` job is the authority for
the gate.

All 44 waivers are formatting. Yesterday's review took the secret, harness and
base files. Five of the remaining entries name files that carry credentials,
accept webhook authentication or allow network egress:

- `layers/git-ssh/default.nix` declares the required `GIT_SSH_PRIVATE_KEY`
  secret, ships `bin/kit-ssh-setup`, and allows writes under `/tmp/kit-ssh-*`.
- `layers/github-triggers/default.nix` defines the GitHub webhook ingress:
  HMAC `x-hub-signature-256` verification with `GITHUB_WEBHOOK_SECRET`, the
  event kinds and their dedup headers.
- `layers/gitlab-triggers/default.nix` defines the GitLab webhook ingress:
  `x-gitlab-token` header auth with `GITLAB_WEBHOOK_TOKEN` and no HMAC, the
  event kinds and their dedup headers.
- `layers/forge/default.nix` declares the `GH_TOKEN`, `GITHUB_TOKEN`,
  `GITLAB_TOKEN` and `GITLAB_HOST` secrets and the GitHub and GitLab network
  allow-list.
- `layers/gitlab/default.nix` declares the required `GITLAB_TOKEN` secret,
  configures the GitLab MCP server with `secretsScope = "gitlab"`, a
  `tool.before` hook and the GitLab network allow-list.

Each waiver pins a SHA-256 digest of the file content. Any unrelated edit to
one of these five files stales its waiver and forces a re-pin or deletion, so
the formatter stays unenforceable on credential, trigger-auth and egress
config, and a future formatting change can hide behind the waiver.

## Solution

The five files are formatted with the nixfmt the protector nixfmt adapter
runs, and their five `nixfmt/nixfmt` entries are deleted from
`.protector/expect.nix`. The files evaluate and build to the same outputs as
before, because nixfmt changes whitespace and layout only. With the waivers
gone, a formatting regression in these five files fails the protector gate
instead of being suppressed.

## Delivery shape

- Size: small, 5 files formatted and 5 expect lines deleted
- Shape: one task
- Rationale: one mechanical formatter run plus one deletion pass over a single
  policy's entries; splitting per file costs more review loops than it saves.

## User stories

1. As a reviewer of a credential or trigger-auth layer, I want the file already
   in the shape the pinned nixfmt produces, so a formatting diff never mixes
   with a behavior change.
2. As the guardian, I want these five `nixfmt/nixfmt` entries deleted, so the
   gate reports a formatting regression in these files instead of hiding it.
3. As a maintainer, I want the remaining 39 `nixfmt/nixfmt` waivers left
   untouched, so this review stays a small, reviewable diff.

## Implementation decisions

### Item 1: git-ssh layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/git-ssh/default.nix`,
  line 27, digest
  `6250339c74f3e45495d83dccb66fc689ea9b88a2abe2eccfc1d4f7e9c7e82261`.
- Guessed consequence: minor. Formatting only, and nixfmt cannot change Nix
  evaluation. The file is ranked first because it declares the required SSH
  private key secret and the setup script that installs it; a stale digest on
  any edit makes the formatter unenforceable on the file that handles that key.
  Its body is indented four spaces.
- Proposed refactor, exact files: format `layers/git-ssh/default.nix` in place
  with the adapter's nixfmt and delete the entry for that file (line 27 of the current file) from `.protector/expect.nix`.

### Item 2: GitHub trigger provider

- Expect entry: policy `nixfmt/nixfmt`, subject
  `layers/github-triggers/default.nix`, line 30, digest
  `39dff62f1b32d24dbee0e64514726989d9b99b0a0a9b9b68a114b1336f94cb61`.
- Guessed consequence: minor. Formatting only. The file configures webhook
  ingress authentication, so a waiver that staleness blocks the formatter on
  this file leaves the auth config outside the formatting baseline. Its body
  is indented four spaces.
- Proposed refactor, exact files: format `layers/github-triggers/default.nix`
  in place with the adapter's nixfmt and delete the entry for that file (line 30 of the current file) from
  `.protector/expect.nix`.

### Item 3: GitLab trigger provider

- Expect entry: policy `nixfmt/nixfmt`, subject
  `layers/gitlab-triggers/default.nix`, line 32, digest
  `9dd61d7858c5893120d0c2e20daf37f79035671d0ca247529f72e593d2ecf011`.
- Guessed consequence: minor. Formatting only. The file configures webhook
  ingress authentication through a shared token header, so it sits next to the
  GitHub trigger provider on the same auth boundary. Its body is indented four
  spaces.
- Proposed refactor, exact files: format `layers/gitlab-triggers/default.nix`
  in place with the adapter's nixfmt and delete the entry for that file (line 32 of the current file) from
  `.protector/expect.nix`.

### Item 4: forge layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/forge/default.nix`,
  line 26, digest
  `edae3dab6c2159dba5d944960c46913b156e10458844f01d039ee3e1e2ee10ac`.
- Guessed consequence: minor. Formatting only. The file declares the forge
  tokens and the network allow-list for the forge hosts, so formatter drift
  there shares a file with credential and egress policy. Its body is indented
  four spaces.
- Proposed refactor, exact files: format `layers/forge/default.nix` in place
  with the adapter's nixfmt and delete the entry for that file (line 26 of the current file) from `.protector/expect.nix`.

### Item 5: GitLab layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/gitlab/default.nix`,
  line 33, digest
  `be8add3eab89e0716d18ed299ea8322dce24f4716060a192003a1b98d3794144`.
- Guessed consequence: minor. Formatting only. The layer declares the required
  `GITLAB_TOKEN` secret and the MCP server's secrets scope, so a formatting
  waiver there covers code that decides which secrets reach the MCP process.
  Its body is indented four spaces.
- Proposed refactor, exact files: format `layers/gitlab/default.nix` in place
  with the adapter's nixfmt and delete the entry for that file (line 33 of the current file) from `.protector/expect.nix`.

### Acceptance test

The five entries in the table above are gone from `.protector/expect.nix`;
`protector check --dir . --gate ci` (or the MR's `protector:check` job) reports
no `nixfmt/nixfmt` finding for these five files and no unexpected violation of
any other policy; each of the five files passes `nixfmt --check` with the
adapter's binary; `nix flake check` and `bun run test:nix` give the same result
as on main; the diff of each file is whitespace, line-break and comma placement
only, with no expression, default, string or comment text changed. User-visible
behavior is unchanged.

## Testing decisions

- The protector gate proves the five entries can go and that no other policy's
  waiver went stale. Nothing else can prove an expect entry was earned.
- The Nix side is covered by the existing flake checks (`bun run test:nix`) and
  the workspace evaluation. Formatting changes no evaluated value, so no new
  test is needed; comparing the flake checks with main before and after is the
  check.
- The formatter is observed through `nixfmt --check` on the five files with the
  adapter's binary, so a hand-edited file cannot pass as formatted.

## Out of scope

- The other 39 `nixfmt/nixfmt` waivers. Formatting them here would mix a sweep
  into this review; later guardian reviews take them in small groups.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or
  `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behavior change to the SSH, forge, GitLab or trigger provider layers.

## Further notes

- The protector binary in this checkout reports `0.1.0` and rejects
  `.protector/stack.nix` with `Unknown field
  backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the
  local binary; do not remove it from the stack. The MR pipeline's
  `protector:check` job is the authority for the gate.
- The formatter binary is the `nixfmt` the protector nixfmt adapter runs, from
  the protector execution shell's pinned nixpkgs, not a PATH binary. A different
  nixfmt release can lay a file out differently and pass a local check while
  the gate still reports it. If that binary cannot be reached where the task
  runs, stop and report the command tried rather than hand-formatting or editing
  the expect file without its output.
- Rejected: refreshing the five digests in place. That keeps the waivers and
  silences the findings, which is what the guardian review exists to remove.
