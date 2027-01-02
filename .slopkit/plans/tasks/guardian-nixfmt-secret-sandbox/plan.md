---
title: Format the model, sandbox and agent-wiring Nix files and delete their nixfmt waivers
status: "status::draft"
kind: task
spec: guardian-nixfmt-secret-sandbox
source_mr_iid: 373
split_from_mr_iid: 373
mr_iid: 374
---
# The five model, sandbox and agent-wiring Nix files are formatted and their nixfmt waivers are gone

**Outcome:** the five Nix files that declare the DeepSeek secret and egress rules, the shared git sandbox rule, the Chromium payload and its sandbox, and the layer wiring for two agents are in the layout the protector's pinned nixfmt produces, and their five `nixfmt/nixfmt` waivers are gone from `.protector/expect.nix`, so the protector gate reports a future formatting regression in these files instead of waiving it.
**Spec:** [.slopkit/specs/guardian-nixfmt-secret-sandbox/SPEC.md](../../specs/guardian-nixfmt-secret-sandbox/SPEC.md), items 1 through 5.

## Problem and evidence

`.protector/expect.nix` holds 34 `nixfmt/nixfmt` waivers on main. Five name files that carry a secret declaration, a sandbox rule or the wiring that brings security layers into an agent: the DeepSeek model layer (the required `DEEPSEEK_API_KEY` secret, the DeepSeek egress allow-list and the `/workspace` write allow-list), the git layer (the shared `/workspace` write allow-list and no-egress rule every forge layer composes), the Chromium layer (its derivation rewrites the copied payload and passes the browser `sandbox` output), the wito-opencode agent flake (the `layerModules` map that wires in `secret-guard`, `git-ssh`, `secret-tools`, `forge` and `containers` among 19 layers), and the devops agent declaration (the cross-forge agent composing `secret-guard`, `gitlab` and `github`). Each waiver pins a SHA-256 digest of the file's content, so any unrelated edit to one of them stales its waiver and forces a re-pin or deletion, leaving the formatter unenforceable exactly where credentials and sandbox policy live.

## In scope

- Format exactly the five spec subjects — the DeepSeek layer, the git layer, the Chromium layer, the wito-opencode agent flake and the devops agent declaration — in place, with the nixfmt binary the protector nixfmt adapter runs, and commit its output unchanged.
- Delete the five matching `nixfmt/nixfmt` entries from `.protector/expect.nix`; no re-pinning, no new entries.

## Out of scope

- The other 29 `nixfmt/nixfmt` waivers.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behaviour change to the DeepSeek, git, Chromium or agent declarations.

## Risks and unknowns

- **Wrong formatter binary.** The adapter resolves `nixfmt` from the protector execution shell's own nixpkgs — the `nixpkgs` input in `.protector/flake.nix`, pinned in `.protector/flake.lock` — not from the root flake and not from PATH. A different nixfmt release can lay a file out differently and pass a local check while the gate still reports it. Check: `nixfmt --check` with that shell's binary, plus the MR's `protector:check` job. Fallback: if that binary cannot be reached where the task runs, stop and report the command tried rather than hand-formatting or editing the expect file without its output.
- **Local gate unavailable.** The protector binary in the checkout reports `0.1.0` and rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`; the MR pipeline's `protector:check` job is the authority for the gate. Check: the job log shows the five findings gone and no new finding. Fallback: if the job reports an unrelated finding, report it; do not re-pin or edit another policy's entry.
- **Collateral stale waiver.** Formatting one of the five would stale another policy's digest on the same subject if one existed. Verified on main: each of the five subjects appears exactly once in `.protector/expect.nix`, under `nixfmt/nixfmt`, with the digest the spec lists. Check: the same gate run reports no unexpected finding. Fallback: revert that file's formatting and report it; do not touch the other waiver.
- **Formatter changes more than layout.** nixfmt reflows whitespace, line breaks and commas; it must not alter expression, default, string or comment text. Check: ignoring whitespace and commas, each file is byte-identical to main. Fallback: if any token differs, revert and report rather than commit it.

## Dependencies

None.

## Approach

Run the adapter's nixfmt over exactly the five spec subjects and commit its output unchanged with no hand edits. Then delete the five entries from `.protector/expect.nix`, matched by policy and subject and confirmed against the digests the spec lists, so a drifted expect file is noticed rather than silently half-edited. Formatting changes layout only, so evaluated outputs stay the same.

Rejected: refreshing the five digests in place — keeps the waivers and silences the findings, which is what the guardian review exists to remove.

## Acceptance criteria

- Given the five spec subjects, the protector gate with its pinned nixfmt adapter reports no `nixfmt/nixfmt` finding for any of them, and no unexpected finding under any other policy.
- `.protector/expect.nix` holds no `nixfmt/nixfmt` entry for those five subjects; every other entry is unchanged byte for byte (no re-pin, no addition).
- Each of the five files is already in the pinned nixfmt's layout: running that formatter on it again produces no change.
- For each of the five files, ignoring whitespace, line breaks and commas, the content is identical to main — no expression, default, string or comment text changed.
- Layers and agents evaluate and materialise exactly as on main: the composition checks report the same results.
- Every file outside the five subjects and `.protector/expect.nix` is untouched, and `.protector/stack.nix`, `.protector/flake.nix` and `.protector/flake.lock` are unchanged.

## Proof

- **Gate:** the MR's `protector:check` job log shows the five `nixfmt/nixfmt` findings gone and no new finding. (The local protector binary cannot evaluate `.protector/stack.nix`, so the job is the evidence.)
- **Formatter:** `nixfmt --check` run with the adapter's binary over the five files — record the command, binary source, and exit status 0.
- **Layout-only:** a diff of each of the five files against main after stripping whitespace and commas is empty — record the command.
- **Expect file:** the `.protector/expect.nix` diff shows exactly the five deletions and no other line changed.
- **Composition:** `bun run test:nix` (and `nix flake check`) before and after — same checks pass, same output paths.
- **Scope:** the MR diff lists only the five spec subjects and `.protector/expect.nix`.

## Open decisions

None.
