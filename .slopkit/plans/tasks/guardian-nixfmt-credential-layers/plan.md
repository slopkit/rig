---
title: Format the webhook, token and registry Nix layers and delete their nixfmt waivers
status: "status::draft"
kind: task
spec: guardian-nixfmt-credential-layers
source_mr_iid: 354
split_from_mr_iid: 354
mr_iid: 355
---
# The webhook, token and registry Nix layers are formatted and their nixfmt waivers are gone

**Outcome:** the five Nix files that declare webhook authentication, secret tokens and registry or cluster credentials are in the layout the protector's pinned nixfmt produces, and their five `nixfmt/nixfmt` entries are gone from `.protector/expect.nix`, so the protector gate reports a future formatting regression in these files instead of waiving it.
**Spec:** [.slopkit/specs/guardian-nixfmt-credential-layers/SPEC.md](../../specs/guardian-nixfmt-credential-layers/SPEC.md), items 1 through 5.

## Problem and evidence

`.protector/expect.nix` holds 39 waivers on main, every one `nixfmt/nixfmt`. Five name files on the credential and egress boundary: the Slack trigger provider (HMAC v0 verification with `SLACK_SIGNING_SECRET`, the `x-slack-signature` header and the `/webhooks/slack` route), the GitHub layer (the required `GITHUB_TOKEN`, the MCP server with `secretsScope = "github"` and egress to `github.com` and `api.github.com`), the Slack mention reactions layer (`SLACK_BOT_TOKEN`, the Slack egress allow-list and a `qjs` handler on `app_mention`), the containers layer (`DOCKER_AUTH_CONFIG`, eight registry hosts and writes under `/workspace` and `/home/agent`) and the kubernetes layer (`KUBECONFIG_CONTENT`, `KUBE_NAMESPACE`, `bin/kit-kubeconfig-setup`, the Kubernetes and Helm hosts and the same write allow-list).

Each waiver pins a digest of the file's violation, so any unrelated edit to one of them stales its waiver and forces a re-pin or deletion. The formatter then stays unenforceable on that surface and a formatting change can hide behind the waiver. The recorded digest is protector's own violation digest, not `sha256sum` of the file (the digests of untouched waivers do not equal the file hashes), so an entry is identified by its `(policy, subject)` pair and the digest text already written on that line; never recompute it.

Verified on main: each of the five subjects appears exactly once in `.protector/expect.nix`, under `nixfmt/nixfmt`, on lines 23 (`containers`), 28 (`github`), 30 (`kubernetes`), 37 (`slack-mention-reactions`) and 38 (`slack-triggers`), with the digests the spec lists. The drift is four-space body indentation; `layers/github/default.nix` and `layers/slack-mention-reactions/default.nix` also carry one two-space `compose = [ ... ];` line inside the body.

## In scope

- Format exactly the five spec subjects, `layers/slack-triggers/default.nix`, `layers/github/default.nix`, `layers/slack-mention-reactions/default.nix`, `layers/containers/default.nix` and `layers/kubernetes/default.nix`, in place with the nixfmt binary the protector nixfmt adapter runs, and commit its output unchanged.
- Delete the five matching `nixfmt/nixfmt` entries from `.protector/expect.nix`; no re-pinning and no new entries.

## Out of scope

- The other 34 `nixfmt/nixfmt` waivers on main.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or `.protector/flake.lock`.
- Re-pinning a digest instead of deleting the entry.
- Hand-formatting or editing Nix expression text, defaults, strings or comments.
- Any behaviour change to the webhook, GitHub, Slack, container or Kubernetes layers.

## Risks and unknowns

- **Wrong formatter binary.** `.protector/flake.nix` is the execution shell: its `protector` script runs `nix shell` over the pinned protector, adapters and `'nixpkgs#nixfmt'`, using the flake's own `nixpkgs` input locked in `.protector/flake.lock`, and that shell's `devShells.x86_64-linux.default` carries the same `nixfmt`. That binary is the contract, not the root flake's nixpkgs and not a PATH binary, and a different nixfmt release can lay a file out differently and pass locally while the gate still reports it. Check: `nixfmt --check` with that shell's binary (record the command that entered the shell, the binary's path or version, and exit 0), plus the MR's `protector:check` job. Fallback: if that binary cannot be reached where the task runs (nixfmt is not on PATH here and its package is not in the local store), stop and report the command tried rather than hand-formatting or editing the expect file without its output.
- **Local gate unavailable.** The protector binary in this checkout reports `0.1.0` and rejects `.protector/stack.nix` with `Unknown field backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the local binary, so do not remove it. The MR pipeline's `protector:check` job is the authority for the gate. Check: the job log shows the five findings gone and no new finding. Fallback: if the job reports an unrelated finding, report it; do not re-pin or edit another policy's entry.
- **Collateral stale waiver.** Formatting one of the five would stale another policy's digest on the same subject if one existed. Verified on main: each of the five subjects appears exactly once in `.protector/expect.nix`, under `nixfmt/nixfmt`, with the digests the spec lists. Check: the same gate run reports no unexpected finding. Fallback: revert that file's formatting and report it; do not touch the other waiver.
- **Formatter changes more than layout, or the deletion hits the wrong line.** The files carry secret names, egress hosts and write-allow paths, so a token that moves in a "formatting" diff could change which secret or host a layer accepts. nixfmt reflows whitespace, line breaks and commas and can add parentheses that keep an existing grouping; it must not alter expression, default, string or comment text. Near-identical subjects sit beside the five in the expect file (`layers/github-skill/default.nix` next to `layers/github/default.nix`; `layers/slack-chat/default.nix` beside the two Slack layers), and a wrong-line deletion would silently unwaive an unformatted file. Check: ignoring whitespace, commas and any added grouping parenthesis, each file is identical to main, the set of string literals, attribute paths and comments in each file is unchanged, and the expect diff is exactly five removed lines with the count dropping from 39 to 34. Fallback: if any token differs or a wrong line moved, revert and report rather than commit it.

## Dependencies

None.

## Approach

Format exactly the five spec subjects with the execution shell's nixfmt and commit its output unchanged, with no hand edits. Then delete the five entries from `.protector/expect.nix`, each matched by `nixfmt/nixfmt` and its exact subject and checked against the digest the spec lists, so a drifted expect file is noticed rather than silently half-edited. Formatting and deletion change layout only, so evaluated outputs stay the same; the gate and the composition checks confirm it.

Rejected: refreshing the five digests in place, which keeps the waivers and silences the findings, the opposite of what the guardian review exists to do.

## Acceptance criteria

- Given the five spec subjects, the protector gate with its pinned nixfmt adapter reports no `nixfmt/nixfmt` finding for any of them, and no unexpected finding under any other policy.
- `.protector/expect.nix` holds no `nixfmt/nixfmt` entry for those five subjects; its diff is exactly five removed lines, 39 entries become 34, and every other entry is unchanged byte for byte, including the 34 remaining `nixfmt/nixfmt` waivers.
- Each of the five files is already in the pinned nixfmt's layout: running that formatter on it again produces no change.
- For each of the five files, ignoring whitespace, line breaks and commas, the content is identical to main, and any parenthesis the formatter adds only wraps an expression that was already there. No expression, default, string, attribute path or comment text changed, so no secret name, egress domain, write-allow path or command differs.
- Agents and layers that compose these five layers evaluate and materialize exactly as on main: `devops` composes `github`, `slack-agent` composes `slack-triggers` and `slack-mention-reactions`, and `wito-opencode` composes `kubernetes` and `containers`; the composition checks report the same results and output paths as on main.
- `.protector/stack.nix`, `.protector/flake.nix` and `.protector/flake.lock` are unchanged.

## Proof

- **Gate:** the MR's `protector:check` job log shows the five `nixfmt/nixfmt` findings gone and no new finding. The local protector binary cannot evaluate `.protector/stack.nix`, so the job is the evidence.
- **Formatter:** `nixfmt --check` run with the execution shell's binary over the five files: record the command that entered the shell, the binary's path or version, and exit status 0.
- **Layout-only:** for each of the five files, a diff against main after stripping whitespace and commas is empty, and the sorted string literals and attribute paths are identical before and after: record both commands. If the formatter added a parenthesis, show it only groups the expression that was already there.
- **Expect file:** the `.protector/expect.nix` diff shows exactly the five deletions, each with the subject and digest the spec lists, the count goes 39 to 34, and no other line changed.
- **Composition:** `bun run test:nix` (which runs `nix flake check -L` and builds `agents/devops#default`) and `nix flake check` before and after: same checks pass, same output paths. The five layers are reached through the `bundled-agent-compose` check (`devops` → `github`), `bundled-opencode-layer` (`slack-agent` → `slack-triggers`, `slack-mention-reactions`) and the catalog composition that includes `wito-opencode` (`kubernetes`, `containers`).
- **Scope:** the MR diff lists only the five spec subjects and `.protector/expect.nix`.

## Open decisions

None.
