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

`.protector/expect.nix` holds 34 waivers on main, every one `nixfmt/nixfmt`. Five name files that carry a secret declaration, a sandbox rule or the wiring that brings security layers into an agent: the DeepSeek model layer (the required `DEEPSEEK_API_KEY` secret, the DeepSeek egress allow-list and the `/workspace` write allow-list), the git layer (the shared `/workspace` write allow-list and no-egress rule every forge layer composes), the Chromium layer (its derivation rewrites the copied payload and passes the browser `sandbox` output), the wito-opencode agent flake (the `layerModules` map that wires in `secret-guard`, `git-ssh`, `secret-tools`, `forge`, `containers` and the rest of that agent's layers), and the devops agent declaration (the cross-forge agent composing `secret-guard`, `gitlab` and `github`).

Each waiver pins a digest of the file's violation. The recorded digest is protector's own violation digest, not `sha256sum` of the file (the hashes of all five files differ from the digests in the spec), so an entry is identified by its `(policy, subject)` pair and the digest text already on that line; never recompute it. Any unrelated edit to one of these files stales its waiver and forces a re-pin or deletion, leaving the formatter unenforceable exactly where credentials, sandbox policy and agent wiring live.

Verified on main: each of the five subjects appears exactly once in `.protector/expect.nix`, under `nixfmt/nixfmt`, on line 7 (`agents/devops/default.nix`), line 18 (`agents/wito-opencode/flake.nix`), line 21 (`layers/chromium/default.nix`), line 23 (`layers/deepseek/default.nix`) and line 25 (`layers/git/default.nix`), with the digests the spec lists. The layout drift is four-space body indentation in the DeepSeek, git and Chromium layers, inline `peak` and `passthru` tables, a leading-comma lambda and one-per-line `layerModules` entries in the wito-opencode flake, and the `agent` attribute opening on the function body in the devops declaration.

## In scope

- Format exactly the five spec subjects, the DeepSeek layer, the git layer, the Chromium layer, the wito-opencode agent flake and the devops agent declaration, in place with the nixfmt binary the protector nixfmt adapter runs, and commit its output unchanged.
- Delete the five matching `nixfmt/nixfmt` entries from `.protector/expect.nix`; no re-pinning, no new entries.

## Out of scope

- The other 29 `nixfmt/nixfmt` waivers. Formatting them here would mix a sweep into this review; later guardian reviews take them in small groups.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behaviour change to the DeepSeek, git, Chromium or agent declarations.

## Risks and unknowns

- **Wrong formatter binary.** The protector execution shell in `.protector/flake.nix` runs `protector` from `nix shell` over the pinned protector, adapters and `'nixpkgs#nixfmt'`, where its `nixpkgs` input resolves to `cachix/devenv-nixpkgs` rev `958ba64a6f8820ccb96a433a2e28bfd5f5e91fd7` in `.protector/flake.lock`. That binary is the contract, not the root flake's nixpkgs and not a PATH binary. A different nixfmt release can lay a file out differently and pass a local check while the gate still reports it. Check: `nixfmt --check` over the five files with that shell's binary (record the command that reached it, the binary path or version, and exit 0), plus the MR's `protector:check` job. Fallback: nix and nixfmt are not on PATH in this checkout (only nix binaries under `/nix/store`), so if the shell's nixfmt cannot be reached where the task runs, stop and report the command tried rather than hand-formatting or editing the expect file without its output.
- **Local gate unavailable.** The protector binary in the checkout reports `0.1.0` and rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the local binary, so do not remove it. The MR pipeline's `protector:check` job is the authority for the gate. Check: the job log shows the five findings gone and no new finding. Fallback: if the job reports an unrelated finding, report it; do not re-pin or edit another policy's entry.
- **Collateral stale waiver or wrong-line deletion.** Formatting one of the five would stale another policy's digest on the same subject if one existed, and near-identical subjects sit beside these five in `.protector/expect.nix`: `agents/devops/flake.nix` on line 8 next to `devops/default.nix` on line 7, `layers/android/default.nix` on line 19 next to `wito-opencode/flake.nix` on line 18, `layers/chromium/slim-gst-overlay.nix` on line 22 next to `chromium/default.nix` on line 21, `layers/echo/default.nix` on line 24 next to `deepseek/default.nix` on line 23, and `layers/github-skill/default.nix` on line 26 next to `git/default.nix` on line 25. A wrong-line deletion would silently unwaive an unformatted neighbour. Verified on main: each of the five appears exactly once, under `nixfmt/nixfmt`, with the digest the spec lists. Check: delete by subject and digest, and the gate reports no unexpected finding. Fallback: revert that file's formatting and report it; do not touch the other waiver.
- **Formatter changes more than layout.** These files carry secret names, egress hosts and write-allow paths, and the Chromium file's build script runs `cp -a`, `chmod -R u+w` and `substituteInPlace` inside a string. nixfmt reflows whitespace, line breaks and commas and can add parentheses that keep an existing grouping; it must not alter expression, default, string, attribute path or comment text. Check: ignoring whitespace, line breaks, commas and any added grouping parenthesis, each file is identical to main, the sorted string literals, attribute paths and comments are unchanged, and the expect diff is exactly five removed lines with the count dropping from 34 to 29. Fallback: if any token differs or the wrong line moved, revert and report rather than commit it.
- **Root checks do not evaluate the wito-opencode agent flake.** The root flake reads only `agents/*/default.nix` through `rig.lib.workspace`; `agents/wito-opencode/flake.nix` is evaluated by nothing in `nix flake check`. A formatter change there that drops a layer import would pass the suite. Check: the flake's `packages.x86_64-linux.default`, `opencode` and `root` derivation paths evaluated before and after are identical. Fallback: if a derivation path differs, revert and report rather than commit it.
- **Chromium is evaluated, not built.** Its layer sets `publish = false` because the browser builds from source for about an hour, and no check builds it. The catalog export still forces the Chromium derivation when it maps package paths to strings. Check: comparing the exported Chromium layer and its package store paths before and after covers the derivation expression without building it. Fallback: if the exported package path differs, revert and report rather than start a build or commit it.

## Dependencies

None.

## Approach

Run the execution shell's nixfmt over exactly the five spec subjects and commit its output unchanged, with no hand edits. Then delete the five entries from `.protector/expect.nix`, each matched by `nixfmt/nixfmt` and its exact subject and checked against the digest the spec lists, so a drifted expect file is noticed rather than silently half-edited. Formatting changes layout only, so evaluated values and derivation paths stay the same; the gate, the catalog export and the composition checks confirm it. The wito-opencode flake is compared through its own derivation paths because the root checks never evaluate it, and Chromium is compared through its exported package path instead of a build.

Rejected: refreshing the five digests in place, which keeps the waivers and silences the findings, the opposite of what the guardian review exists to do.

## Acceptance criteria

- Given the five spec subjects, the protector gate with its pinned nixfmt adapter reports no `nixfmt/nixfmt` finding for any of them, and no unexpected finding under any other policy.
- `.protector/expect.nix` holds no `nixfmt/nixfmt` entry for those five subjects; its diff is exactly five removed lines, 34 entries become 29, and every other entry is unchanged byte for byte, including the 29 remaining `nixfmt/nixfmt` waivers.
- Each of the five files is already in the pinned nixfmt's layout: running that formatter on it again produces no change.
- For each of the five files, ignoring whitespace, line breaks, commas and any added grouping parenthesis, the content is identical to main, and the sorted string literals, attribute paths and comments are unchanged. No secret name, egress domain, write-allow path, build command or layer entry differs.
- The layers and agents built on these files evaluate to the same values and derivation paths as on main: the DeepSeek, git and Chromium layer exports, the devops and wito-opencode catalog agents, and the wito-opencode agent flake's `default`, `opencode` and `root` packages.
- `.protector/stack.nix`, `.protector/flake.nix`, `.protector/flake.lock` and every file outside the five subjects and `.protector/expect.nix` are untouched.

## Proof

- **Gate:** the MR's `protector:check` job log shows the five `nixfmt/nixfmt` findings gone and no new finding. The local protector binary cannot evaluate `.protector/stack.nix`, so the job is the evidence.
- **Formatter:** `nixfmt --check` run with the execution shell's binary over the five files: record the command that reached it, the binary path or version, and exit status 0.
- **Layout-only:** for each of the five files, a diff against main after stripping whitespace and commas is empty, and the sorted string literals, attribute paths and comments are identical before and after: record both commands. If the formatter added a parenthesis, show it only groups the expression that was already there.
- **Expect file:** the `.protector/expect.nix` diff shows exactly the five deletions, each matched by the subject and digest the spec lists, the count goes 34 to 29, and no other line changed.
- **Evaluated outputs:** `nix eval --json` on `.#rig.catalog.layers.deepseek`, `.#rig.catalog.layers.git`, `.#rig.catalog.layers.chromium`, `.#rig.catalog.agents.devops` and `.#rig.catalog.agents.wito-opencode`, and `nix eval --raw` on `./agents/wito-opencode#packages.x86_64-linux.default.drvPath`, `opencode.drvPath` and `root.drvPath`, give identical values before and after: record the commands and the comparison. This evaluates the Chromium derivation without building it.
- **Composition:** `bun run test:nix` (`nix flake check -L` and the devops agent materialisation) before and after gives the same checks passing and the same output paths.
- **Scope:** the MR diff lists only the five spec subjects and `.protector/expect.nix`.

## Open decisions

None.
