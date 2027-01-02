---
mr_iid: 373
---
# Format the model, sandbox and agent-wiring Nix files and delete their nixfmt waivers

## Problem statement

`.protector/expect.nix` holds 34 waivers on current main, every one
`nixfmt/nixfmt`. The layout is current: `.protector/stack.nix` and
`.protector/expect.nix` sit in `.protector/`, no legacy root file remains, and
every `rev` pinned in `stack.nix` appears in `.protector/flake.nix` and
`.protector/flake.lock`. Main pipeline 26818's `protector:check` job reports
`.protector/ is current` with 34 expected, 0 unexpected and 0 missing
violations. The local `protector` binary reports itself as `0.1.0` and rejects
`.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`, so
`protector sync --check` cannot run here; the gate job is the authority.

All 34 waivers are formatting. Five of the remaining entries name files that
carry secret material, sandbox policy or the wiring that brings security layers
into an agent:

- [`layers/deepseek/default.nix`](../../../layers/deepseek/default.nix)
  declares the required `DEEPSEEK_API_KEY` secret, allows egress to
  `api.deepseek.com` and `*.deepseek.com`, allows writes under `/workspace`,
  and defines the model pricing tables. Its body is indented four spaces and
  puts `peak` tables inline.
- [`layers/git/default.nix`](../../../layers/git/default.nix) is the shared
  VCS layer every forge agent composes. It sets the git skill, allows writes
  under `/workspace` and keeps egress off. Its body is indented four spaces.
- [`layers/chromium/default.nix`](../../../layers/chromium/default.nix) builds
  the slim Chromium payload in a derivation that runs `cp -a`,
  `chmod -R u+w` and `substituteInPlace`, forwards the browser's `sandbox`
  output, and drops the Vulkan validation layer and non-en-US locales. Its body
  is indented four spaces.
- [`agents/wito-opencode/flake.nix`](../../../agents/wito-opencode/flake.nix)
  maps the personal OpenCode agent to 19 layers, including `secret-guard`,
  `git-ssh`, `secret-tools`, `forge`, `containers` and `deepseek`. Its
  `layerModules` entries break onto separate lines and the lambda starts with a
  leading comma.
- [`agents/devops/default.nix`](../../../agents/devops/default.nix) composes
  the cross-forge agent from `secret-guard`, `gitlab` and `github`. Its `agent`
  attribute opens on the same line as the function body.

Each waiver pins a SHA-256 digest of the file content. Any unrelated edit to
one of these five files stales its waiver and forces a re-pin or deletion, so
the formatter stays unenforceable on credential, sandbox and agent-wiring
files, and a future formatting change can hide behind the waiver.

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

1. As a reviewer of a file that declares a secret, a sandbox rule or an agent's
   security layers, I want the file already in the shape the pinned nixfmt
   produces, so a formatting diff never mixes with a behavior change.
2. As the guardian, I want these five `nixfmt/nixfmt` entries deleted, so the
   gate reports a formatting regression in these files instead of hiding it.
3. As a maintainer, I want the remaining 29 `nixfmt/nixfmt` waivers left
   untouched, so this review stays a small, reviewable diff.

## Implementation decisions

### Item 1: DeepSeek model layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/deepseek/default.nix`,
  line 23 of `.protector/expect.nix`, digest
  `1198aa46308fbf67bb5d19d133c72d2f487826ee2b67b6b9922df355a9361bf4`.
- Guessed consequence: minor. Formatting only, and nixfmt cannot change Nix
  evaluation. The file is ranked first because it declares the required
  `DEEPSEEK_API_KEY` secret, the DeepSeek egress allow-list and the `/workspace`
  write allow-list; a stale digest on any edit makes the formatter unenforceable
  on the file that holds that credential and egress policy.
- Proposed refactor, exact files: format `layers/deepseek/default.nix` in place
  with the adapter's nixfmt and delete line 23 from `.protector/expect.nix`.

### Item 2: git layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/git/default.nix`,
  line 25 of `.protector/expect.nix`, digest
  `654d59b8caad16ecc6fdc0b608c8509c7ca8f1c2e1ff1a68a732cada693c8df8`.
- Guessed consequence: minor. Formatting only. The file sets the sandbox write
  allow-list and no-egress rule every forge layer inherits, so a formatting
  waiver there leaves a shared sandbox rule outside the baseline.
- Proposed refactor, exact files: format `layers/git/default.nix` in place with
  the adapter's nixfmt and delete line 25 from `.protector/expect.nix`.

### Item 3: Chromium layer

- Expect entry: policy `nixfmt/nixfmt`, subject `layers/chromium/default.nix`,
  line 21 of `.protector/expect.nix`, digest
  `729b89f31f393dd5a0c56c812ee189915e6ff6fff0a16307c204dba939ca3046`.
- Guessed consequence: minor. Formatting only. The build script rewrites the
  copied browser payload and passes through the `sandbox` output, so formatter
  drift shares a file with the browser sandbox derivation and the dependency
  trimming that removes its validation layer.
- Proposed refactor, exact files: format `layers/chromium/default.nix` in place
  with the adapter's nixfmt and delete line 21 from `.protector/expect.nix`.

### Item 4: wito-opencode agent flake

- Expect entry: policy `nixfmt/nixfmt`, subject
  `agents/wito-opencode/flake.nix`, line 18 of `.protector/expect.nix`, digest
  `141d6759e44e6c9c4e55011c240f66b352cc6a3a3cadfee2cccadd9715353942`.
- Guessed consequence: minor. Formatting only. The flake hand-wires every layer
  import for the agent, including `secret-guard`, `git-ssh`, `secret-tools`,
  `forge` and `containers`; a digest-based waiver over that map leaves the
  wiring for those layers outside the formatting baseline.
- Proposed refactor, exact files: format `agents/wito-opencode/flake.nix` in
  place with the adapter's nixfmt and delete line 18 from
  `.protector/expect.nix`.

### Item 5: DevOps agent

- Expect entry: policy `nixfmt/nixfmt`, subject `agents/devops/default.nix`,
  line 7 of `.protector/expect.nix`, digest
  `9af600cd6e9ee05db75f3ccd482637889672f6612c924327fce85b7c2486eb2e`.
- Guessed consequence: minor. Formatting only. The agent declaration composes
  `secret-guard`, `gitlab` and `github`, so a waiver there keeps the formatter
  unenforceable where the credential layers enter the cross-forge agent.
- Proposed refactor, exact files: format `agents/devops/default.nix` in place
  with the adapter's nixfmt and delete line 7 from `.protector/expect.nix`.

### Acceptance test

The five entries above are gone from `.protector/expect.nix`; `protector check
--dir . --gate ci` (or the MR's `protector:check` job) reports no
`nixfmt/nixfmt` finding for these five files and no unexpected violation of any
other policy; each of the five files passes `nixfmt --check` with the adapter's
binary; `nix flake check` and `bun run test:nix` give the same result as on
main; the diff of each file is whitespace, line-break and comma placement only,
with no expression, default, string or comment text changed. User-visible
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

- The other 29 `nixfmt/nixfmt` waivers. Formatting them here would mix a sweep
  into this review; later guardian reviews take them in small groups.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or
  `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behavior change to the DeepSeek, git, Chromium or agent declarations.

## Further notes

- The protector binary in this checkout reports `0.1.0` and rejects
  `.protector/stack.nix` with `Unknown field
  backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the
  local binary; do not remove it from the stack. Main pipeline 26818's
  `protector:check` job is the authority for the gate.
- The formatter binary is the `nixfmt` the protector nixfmt adapter runs, from
  the protector execution shell's pinned nixpkgs, not a PATH binary. A different
  nixfmt release can lay a file out differently and pass a local check while
  the gate still reports it. If that binary cannot be reached where the task
  runs, stop and report the command tried rather than hand-formatting or
  editing the expect file without its output.
- Rejected: refreshing the five digests in place. That keeps the waivers and
  silences the findings, which is what the guardian review exists to remove.
