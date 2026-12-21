---
mr_iid: 168
---
# Format the 20 Nix files whose only waiver is nixfmt

## Problem statement

`.protector/expect.nix` holds 192 waivers on current main. Today's layout check
found `.protector/stack.nix`, `.protector/expect.nix`, `.protector/flake.nix`
and `.protector/flake.lock` already in the current layout, with every pin in
`stack.nix` present in the generated flake and lock. No layout work is due.

Of the 192 waivers, 106 are `deadnix/unused-lambda-*` entries carried by the
open epic !157, and 3 more (two `gitlab-ci/*` and one `deadnix/unused-let-binding`)
are carried by the open task !145. Those reviews leave them alone.

The remaining 83 are `nixfmt/nixfmt` waivers: files the pinned nixfmt would
reformat. 63 of those files also carry a deadnix waiver, and every waiver pins
a content digest, so formatting one of the 63 today would stale its deadnix
entry and make the gate report an unexpected finding. That leaves 20 files
whose only protector waiver is `nixfmt/nixfmt`. Examples of what nixfmt
changes: the classic leading-comma lambda patterns in
`layers/claude-code/default.nix` and `modules/harness/default.nix`, and the
older formatting in `devenv.nix` and `deploy.nix`.

The cost today is small but steady. Each waiver pins a content digest of the
file, so any unrelated edit to one of these 20 files stales its waiver and
forces a re-pin or deletion. A reviewer also cannot run the pinned formatter
on the tree without producing a diff in files the gate is suppressing, so the
formatter stays silently unenforceable for the whole tree.

## Solution

The 20 Nix files that have no protector waiver other than `nixfmt/nixfmt` are
formatted with the nixfmt the protector nixfmt adapter runs, and all 20
`nixfmt/nixfmt` entries are deleted from `.protector/expect.nix`. Those files
evaluate and build to the same outputs as before, because nixfmt changes
whitespace and layout only. With their waivers gone, a future formatting
regression in these files fails the protector gate instead of being waived.

The other 63 `nixfmt/nixfmt` waivers wait for the dead-lambda epic !157 to
remove the deadnix waivers on the same files; formatting those files before
that would stale the deadnix digests.

## Delivery shape

- Size: small, 20 files formatted and 20 expect lines deleted
- Shape: one task
- Rationale: one mechanical formatter run plus one deletion pass over a single
  policy's entries; splitting it per file costs more review loops than it saves.

## User stories

1. As a reviewer of these Nix files, I want each file already in the shape the
   pinned nixfmt produces, so a formatting diff never mixes with a behavior
   change.
2. As the guardian, I want the 20 `nixfmt/nixfmt` entries deleted and their
   files left with no protector waiver, so the gate reports a formatting
   regression in these files instead of hiding it.
3. As a maintainer, I want the remaining 63 nixfmt waivers to stay untouched
   until their deadnix waivers are gone, so the gate stays green while !157
   lands.

## Implementation decisions

### Item 1: the 20 `nixfmt/nixfmt` entries with no other waiver

Expect entries: policy `nixfmt/nixfmt`, subject and digest as follows, at
`.protector/expect.nix` lines on current main (line numbers drift; match by
policy and subject):

| Line | Subject | Digest |
| --- | --- | --- |
| 120 | `agents/github-skill-demo/default.nix` | `9906977094233fbcba4ee0b0a10eb5883c9d8f6e6cddfd7d2b825d7d67538f15` |
| 133 | `deploy.nix` | `6302983b7fd070329b4be8f6f638fda04dc13389a3a01b68b2a8d1c0184ab49f` |
| 134 | `devenv.nix` | `847af81eb502dbeac504b80a46462bf5409c2cd3a77b2e0ae3b716d920b64a94` |
| 136 | `layers/agent-browser/default.nix` | `088e49e924bef9c483abd4723d7a4c876b6bca391f0077c08661ddab1e851d92` |
| 142 | `layers/claude-code/default.nix` | `35f6dea2d2ad78df7c7d6f7133eba6ffebccbdd5ad922b01d1478f69d3a2a0a7` |
| 143 | `layers/codex/default.nix` | `446c12e5133f183242ce133acf2a120c0a013924a70029a9c63253a0d1007ab0` |
| 148 | `layers/flue/default.nix` | `bc81e17a65879eca78e67bf4665791177d9a2d7508491d4a4e801474799b0973` |
| 163 | `layers/opencode/files.nix` | `cac8b5e6a86ac2d87bf01ec2d7facb6c62c6258a9417ff1dd5f4215391d9087c` |
| 176 | `modules/agent/collect.nix` | `828e0f0501c97c97dbc6322aa3864863c9e5169ad335b982f655ea4eade907d2` |
| 177 | `modules/agent/default.nix` | `071811d0045744d318b37ea423d1d8c23c374905ccc4e240f1a405d512145ada` |
| 181 | `modules/agent/materialize.nix` | `b5b3c9e80b4bbfa54da5881a0e359f6694a535bc05c85983d26fe779420b8519` |
| 182 | `modules/agent/model.nix` | `e75a8c0f55734dc964ce89fd480e6680212e7cef39d6d382c585f9810ed1822e` |
| 183 | `modules/agent/service.nix` | `2dbaa310f78fa8d97b82acafbd921b59b6767c12fee165aa48989a2ffc35cf28` |
| 184 | `modules/agent/session-root.nix` | `d4176e897d0c20236208949bf4ea12f77282a73842542b2c37bed704f4b653f8` |
| 185 | `modules/agent/skill-src.nix` | `b172f90e8b7a6d3d75c0c6d451be8f667988d93b005a1a6201decf707e97bb38` |
| 187 | `modules/agent/trigger-provider.nix` | `e249ad193c5184111ad9da08b90e985bf1a020c0c7586c7df5e3c19b9d02774d` |
| 188 | `modules/agent/trigger.nix` | `f1aa192577ad04a961687e24addce864f84f11f99046b703b68026f4c47da036` |
| 191 | `modules/harness/default.nix` | `6a6d6a66d882d1b1bb7066c1f5282d21c133748d7d38fa4bd62a48ffc9cc6e60` |
| 193 | `nix/rig-box/module.nix` | `9cf7dfe1954f72b228910c8f0c95e36047f3c4f8e34f4ef7fae137ce50309fba` |
| 194 | `nix/rig-box/test.nix` | `295036ec6a62591ce3e88ef609ab729db38e7206276c632e6af415d5bfd860f0` |

- Guessed consequence: minor. Formatting only. nixfmt reflows whitespace, line
  breaks and lambda-pattern commas and cannot change Nix evaluation. What it
  costs is reader friction and a stale digest on every unrelated edit to these
  files. They are taken now because they are the one nixfmt group no open MR
  collides with.
- Proposed refactor, exact files: the 20 files in the table, and
  `.protector/expect.nix`. Run the `nixfmt` binary the protector nixfmt
  adapter runs (the `nixfmt` from the protector tool shell's nixpkgs, whose
  output matches files already clean in the tree such as
  `layers/base/flake.nix`) over exactly these 20 paths, in place. Commit the
  formatter output with no hand edits: no expression, default, string or
  comment text changes, and no file outside the table is formatted. Then
  delete the 20 matching entries from `.protector/expect.nix`; do not re-pin
  any digest and do not add any new entry. If nixfmt is not reachable where
  the task runs, the task stops and reports the command it tried rather than
  hand-formatting or editing the expect file without the formatter's output.
- Acceptance test: the 20 entries in the table are gone from
  `.protector/expect.nix`; `protector check --dir . --gate ci` (or the MR's
  `protector check` job) reports no `nixfmt/nixfmt` finding for these 20
  files and no unexpected violation of any other policy; each of the 20 files
  passes `nixfmt --check` with the same binary; `nix flake check` and
  `bun run test:nix` give the same result as on main; the diff of each Nix
  file is whitespace, line-break and comma placement only.

### Verification

The protector gate is the proof: the 20 `nixfmt/nixfmt` findings disappear with
their entries deleted, and no other finding appears. Deleting an entry without
running the formatter, or re-pinning a digest to new content, is not a fix.

## Testing decisions

- The protector gate proves the entries can go and that no other policy's
  waiver on another file went stale. Nothing else can prove an expect entry was
  earned.
- The Nix side is covered by the existing flake checks (`bun run test:nix`) and
  the workspace evaluation. Formatting changes no evaluated value, so no new
  test is needed; comparing the flake checks with main before and after is the
  check.
- The formatter is observed through `nixfmt --check` on the 20 files with the
  adapter's binary, so a hand-edited file cannot pass as formatted.

## Out of scope

- The other 63 `nixfmt/nixfmt` waivers. Their files also carry a
  `deadnix/unused-lambda-*` waiver, and touching a file stales that waiver's
  content digest. They follow once !157 removes the deadnix waivers and their
  tasks land.
- The entries carried by !145: two `gitlab-ci/*` on `.gitlab-ci.yml` and one
  `deadnix/unused-let-binding` on `modules/agent/options.nix`.
- The 106 `deadnix/unused-lambda-*` entries and the files they name, which
  belong to !157.
- Formatting any file that is not in the table above, even if nixfmt would
  change it.
- Any change to `.protector/stack.nix`, `.protector/flake.nix` or
  `.protector/flake.lock`.

## Further notes

- The protector binary available in this checkout reports itself as `0.1.0`
  and rejects `.protector/stack.nix` with `Unknown field
  backends.gitlab-ci.dependsOn`. That field is legitimate and newer than the
  local binary; do not remove it from the stack. The layout was checked by
  hand: the legacy root files are gone, and every `rev` pinned in `stack.nix`
  appears in `.protector/flake.nix` and `.protector/flake.lock`. The MR
  pipeline's `protector:check` job is the authority for the gate.
- Rejected: merging the 63 overlapping nixfmt files into this sweep by also
  fixing their deadnix findings. That duplicates !157, conflicts with its
  branch, and mixes two policies in one review.
- Rejected: refreshing the 20 digests in place instead of formatting. That
  keeps the waivers and silences the findings, which is what the guardian
  review exists to remove.
