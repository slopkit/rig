---
mr_iid: 354
---
# Format the webhook, token and registry layers and delete their nixfmt waivers

## Problem statement

`.protector/expect.nix` holds 39 waivers on current main, every one
`nixfmt/nixfmt`. The layout is current: `.protector/stack.nix` and
`.protector/expect.nix` sit in `.protector/`, no legacy root file remains, and
every `rev` pinned in `stack.nix` appears in `.protector/flake.nix` and
`.protector/flake.lock`. The local `protector` binary reports itself as `0.1.0`
and rejects `.protector/stack.nix` with `Unknown field
backends.gitlab-ci.dependsOn`, so `protector sync --check` cannot run here; the
pins were compared by hand and match, and `.gitlab-ci.yml` pins the same
protector build. The MR pipeline's `protector:check` job is the authority for
the gate.

All 39 waivers are formatting. Yesterday's review took the SSH, forge and
trigger provider files. Five of the remaining entries name files that carry
credentials, accept webhook authentication or allow network egress:

- `layers/slack-triggers/default.nix` defines the Slack webhook ingress: HMAC
  v0 verification with `SLACK_SIGNING_SECRET`, the `x-slack-signature` header,
  the `/webhooks/slack` route and the event kinds with their dedup payloads.
- `layers/github/default.nix` declares the required `GITHUB_TOKEN` secret,
  configures the GitHub MCP server with `secretsScope = "github"`, and allows
  egress to `github.com` and `api.github.com` plus writes under `/workspace`.
- `layers/slack-mention-reactions/default.nix` declares the required
  `SLACK_BOT_TOKEN` secret, allows egress to `slack.com` and `*.slack.com`, and
  runs the `eyes` handler with `qjs` on the `app_mention` kind.
- `layers/containers/default.nix` declares the `DOCKER_AUTH_CONFIG` registry
  credential, allows egress to eight container registries, and allows writes
  under `/workspace` and `/home/agent`.
- `layers/kubernetes/default.nix` declares `KUBECONFIG_CONTENT` and
  `KUBE_NAMESPACE`, ships `bin/kit-kubeconfig-setup`, and allows egress to the
  Kubernetes and Helm hosts plus writes under `/workspace` and `/home/agent`.

Each waiver pins a SHA-256 digest of the file content. Any unrelated edit to
one of these five files stales its waiver and forces a re-pin or deletion, so
the formatter stays unenforceable on webhook auth, token and egress policy, and
a formatting change can hide behind the waiver.

## Solution

The five files are formatted with the nixfmt the protector nixfmt adapter runs,
and their five `nixfmt/nixfmt` entries are deleted from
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

1. As a reviewer of a webhook-auth or credential layer, I want the file already
   in the shape the pinned nixfmt produces, so a formatting diff never mixes
   with a behavior change.
2. As the guardian, I want these five `nixfmt/nixfmt` entries deleted, so the
   gate reports a formatting regression in these files instead of hiding it.
3. As a maintainer, I want the remaining 34 `nixfmt/nixfmt` waivers left
   untouched, so this review stays a small, reviewable diff.

## Implementation decisions

### Item 1: Slack trigger provider

- Expect entry: policy `nixfmt/nixfmt`, subject
  `layers/slack-triggers/default.nix`, line 38, digest
  `3aafe64fc2a9c1146dca14f2796b444d81208cc7dc375a221d00fcdbd71db342`.
- Guessed consequence: minor. Formatting only. The file configures the
  webhook ingress HMAC verification and its secret, so a stale digest blocks
  the formatter on auth configuration that decides which inbound requests are
  trusted. Its body is indented four spaces.
- Proposed refactor, exact files: format `layers/slack-triggers/default.nix` in
  place with the adapter's nixfmt and delete that file's entry (line 38 of the
  current `.protector/expect.nix`) from `.protector/expect.nix`.

### Item 2: GitHub layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/github/default.nix`,
  line 28, digest
  `823af78a988c0e139200aec3c7c9f99f7f404e9c5a5f9d984268eeb5ce526c23`.
- Guessed consequence: minor. Formatting only. The file declares the required
  `GITHUB_TOKEN`, the MCP server's secrets scope and the forge egress
  allow-list, so formatter drift shares a file with credential and egress
  policy. Its body is indented four spaces.
- Proposed refactor, exact files: format `layers/github/default.nix` in place
  with the adapter's nixfmt and delete that file's entry (line 28 of the
  current `.protector/expect.nix`) from `.protector/expect.nix`.

### Item 3: Slack mention reactions layer

- Expect entry: policy `nixfmt/nixfmt`, subject
  `layers/slack-mention-reactions/default.nix`, line 37, digest
  `e4e2a4bd5168c10cc13f7221e277c624ba19fbb99984da629dc773527b4e0d48`.
- Guessed consequence: minor. Formatting only. The file declares the required
  `SLACK_BOT_TOKEN` and the Slack egress allow-list for a handler that runs an
  interpreted script, so a formatting waiver there covers code that decides
  which token and egress the handler gets. Its body is indented four spaces.
- Proposed refactor, exact files: format
  `layers/slack-mention-reactions/default.nix` in place with the adapter's
  nixfmt and delete that file's entry (line 37 of the current
  `.protector/expect.nix`) from `.protector/expect.nix`.

### Item 4: containers layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/containers/default.nix`,
  line 23, digest
  `732577e2df0208c55bf327df3a40be5061d8ada531c79e7758a7ce32a231bf84`.
- Guessed consequence: minor. Formatting only. The file declares the
  `DOCKER_AUTH_CONFIG` registry credential, eight registry egress hosts and a
  write allow-list that includes `/home/agent`, so it sits on the same
  credential and egress boundary. Its body is indented four spaces.
- Proposed refactor, exact files: format `layers/containers/default.nix` in
  place with the adapter's nixfmt and delete that file's entry (line 23 of the
  current `.protector/expect.nix`) from `.protector/expect.nix`.

### Item 5: kubernetes layer

- Expect entry: policy `nixfmt/nixfmt`, subject
  `layers/kubernetes/default.nix`, line 30, digest
  `db6d539c6e69f079ceec8ba5cbec7a5dcb415e2a72692ae60b8512faaf4bbd2e`.
- Guessed consequence: minor. Formatting only. The file declares
  `KUBECONFIG_CONTENT` and `KUBE_NAMESPACE`, ships the kubeconfig setup script
  and allows egress to the Kubernetes and Helm hosts, so a formatting waiver
  there covers cluster credential and egress config. Its body is indented four
  spaces.
- Proposed refactor, exact files: format `layers/kubernetes/default.nix` in
  place with the adapter's nixfmt and delete that file's entry (line 30 of the
  current `.protector/expect.nix`) from `.protector/expect.nix`.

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

- The other 34 `nixfmt/nixfmt` waivers. Formatting them here would mix a sweep
  into this review; later guardian reviews take them in small groups.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or
  `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behavior change to the webhook, GitHub, Slack, container or Kubernetes
  layers.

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
