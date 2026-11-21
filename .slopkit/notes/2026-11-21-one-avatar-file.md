# Janitor: one avatar-file decision, and no blind re-exports

Survey: 2026-11-21, on `main` at `15798d8` (the merge of
[!94](https://gitlab.techtailors.net/slopkit/rig/-/merge_requests/94)). Direct
lane, `kit::refactor`.

## What was wrong

**The avatar file was decided twice.** `rig publish` wrote one avatar per tag
and `rig-cli/src/registry/card_build.rs` named the file the card links, both by
testing `assets/avatars/avatar-<name>.png`. The card tested `exists()`, publish
tested `fs::read()`: a PNG that exists but cannot be read left the card pointing
at `avatar.png` while publish uploaded `avatar.svg`, and nothing failed. The
`rig card` command carried a comment-free workaround — it overwrites
`card.avatar_url` with publish's file name — so the drift was visible only to a
reader comparing the two functions.

`build_agent_card` also built an `avatar` string for the spec-avatar case that
nothing read: the URL comes from the spec, so the `unwrap_or_else` closure that
would have used it never ran.

**Two modules held nothing but a re-export.** `rig-cli/src/analytics/mod.rs` and
`rig-cli/src/session/mod.rs` each re-exported a whole `rig_core` subtree under
`#[allow(unused_imports)]`, so `crate::session::secrets` and
`crate::cli::commands::session` and `crate::runtime::session` were three
different things spelled the same way, and the doc comment on the first claimed
the CLI owned session-agent resolution that lives in `rig_core`.

**A dead parameter outlived its reason.** `agent_avatar_src(name, _image,
avatar_url)` kept `_image` only so !94 could merge conflict-free; its own commit
message said it "can be tidied once main lands".

## What changed

- New `rig-cli/src/registry/avatar.rs`: `avatar_file(root, name) -> AvatarFile`
  (bytes, content type, file name) and the `AvatarFile` struct, moved from
  `publish.rs`. `publish`, `card_build` and `rig card` all ask it, so the name a
  card promises is the name an upload writes.
- `card_build::build_agent_card` drops the dead `avatar` binding and asks
  `avatar_file(...).file` inside the no-spec-avatar arm only, as before.
- `agent_avatar_src` loses `_image`; its three call sites lose the argument
  (`runtime-rs/crates/rig-runtime-core/src/web.rs:223`, `:240`, `:273`).
- `crate::analytics::*` and `crate::session::*` imports now name
  `rig_core::analytics::*` / `rig_core::session::*`; both re-export modules are
  deleted. `crate::core` drops its now-unused `avatar` re-export.

## Deliberately left alone

- `rig-cli/src/registry/mod.rs` keeps `pub use rig_core::registry::{local_images,
  pull, s3}`. That module has real children of its own and the re-export gives
  the shared half the same address; the two deleted modules had no content at
  all.
- `rig-core`'s `PullCompleted` / `BuildCompleted` / … structs stay. They look
  like copies of `event::*Input` minus `anonymous_id`, which is the decision they
  hide — who supplies the install id.
- `publish.rs` is still 2787 lines with layer-source resolution, S3 cache sync
  and card writing in one module. The seam is not obvious enough for a one-pass
  move; a plan is the right home for it.

## Findings not shipped

- `publish` writes the repo home avatar under the fixed key `avatar.png` even
  when the payload is the generated SVG (`image/svg+xml`). The repo home page
  links that same key, so it renders; it is not a change for this lane.
- `runtime-rs/crates/rig-runtime/src/acp_transport.rs`'s
  `session_new_maps_cwd_to_the_guest_workdir` builds its project under `$HOME`
  and fails on a host whose `$HOME` is `/home/agent`, the sandbox guest home
  (`guest workdir cannot be inside the agent home`). Pre-existing on `main`, red
  in this session's dev shell, green in CI. It needs a scratch directory outside
  both `/tmp` and `/home/agent`.

## Verify

`devenv --secretspec-provider dotenv shell -- …` in the project's own shell, same
commands as the `test` job:

- `cargo fmt --all -- --check` — clean, both manifests.
- `cargo clippy --all-targets -- -D warnings` — clean, both manifests.
- `cargo test` — `rig-cli` green (166 unit tests, all integration binaries);
  `runtime-rs` green except the pre-existing `acp_transport` test above.
- `bun test client/tests` — 13 pass (no TypeScript in this diff).

## Review round 1 (2026-11-21)

`kit-reviewer` asked for one mandatory fix and four optional ones; all five landed.

- **Mandatory — the witness.** `avatar_file_falls_back_when_the_png_cannot_be_read`
  puts a *directory* at `assets/avatars/avatar-dir.png`, which `exists()` reports
  and `fs::read` always fails, and asserts the generated `avatar.svg`. That is
  the case the two old copies split on; the earlier test only covered the two
  cases they agreed on.
- **`rig card serve` keeps a spec avatar.** The preview used to overwrite
  `card.avatar_url` with the generated file name unconditionally, so an agent
  whose spec sets `avatar` previewed `avatar.svg` while `publish` wrote the spec
  URL into the published card — and the preview's `catalog.json` named a file
  `publish` never writes. The override now applies only when the card has no spec
  avatar; the catalog entry follows the card.
- **One `AvatarFile` per artifact in `publish`.** `write_card_objects` takes the
  caller's `&AvatarFile` instead of re-deciding, so the bytes written under each
  tag are the bytes the card named. The `AvatarFile` doc no longer claims a
  caller cannot take the name without the bytes — `card_build` legitimately takes
  only `.file`.
- **Record-keeping.** The call-site count is corrected above. `7e01758` cannot
  gain a body without rewriting the branch's history, so the paragraphs live
  here and in the follow-up commit.
- **CHANGELOG convention.** A refactor that changes what a user sees gets a line
  under `## [Unreleased]`; this lane's card-that-promised-an-unwritten-avatar is
  such a change, so it has one under `### Fixed`. A refactor that changes nothing
  a user can observe does not.
