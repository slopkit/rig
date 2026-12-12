# Janitor: one connect-editor block

Survey: 2026-11-26, on `main` at `bfd41b1`. Direct lane, `kit::refactor`.

## What was wrong

The "connect an editor" block existed twice. `web/page_agent.rs` put it inside a
`<details>` on the agent card and `web/page_detail.rs` inside a `<dialog>` on the
session page. Each copy carried the intro sentence, the mint button, the output
slot, the two notes, and a script that minted a ticket on click, built the
`rig://acp?runtime=…&agent=…&ticket=…` link, and printed
`rig acp --link '…'`.

The copies had already drifted in two places. The card guarded the pinned
`rig acp --runtime … --agent … --session …` line with `if (session)`, and the
modal pushed it unconditionally, because each page answered "is there a session"
for itself. The agent-card link was a `match` arm in one copy only. The link and
the commands are read by `rig acp --link` and `rig acp --session`, so a change
made on one page and not the other ships a command the CLI rejects, and no test
fails.

## What changed

- New `runtime-rs/crates/rig-runtime/src/web/connect_editor.rs`.
  `connect_editor(agent: &str, session: Option<&str>)` owns the block body and
  ends after its `</script>`; the caller closes the frame. It keeps the module's
  `script_<name>` idiom: one `CONNECT_EDITOR` const with `__AGENT__`,
  `__SESSION__`, and `__AGENT_CARD__` placeholders, filled through
  `html::script_json` and `encode_path_segment`, so page data still cannot close
  the script.
- `page_agent.rs` keeps the `<details>` frame in `connect_editor_block(agent)`.
  The `session` parameter went after review: the only call site passed `None`,
  so the page could not use it. `page_detail.rs` keeps the `<dialog>` frame.
- `web/mod.rs` names the new module in its layout doc comment.
- Two unit tests pin the block from its own side. Without a session it carries
  `const session = "";`, no agent-card link, a guarded pinned command, and no
  leftover placeholder. With one it carries the pinned command and the card
  link.

`connect_editor_block` is still page-local, but only the `<details>` wrapper is.
`.slopkit/plans/tasks/split-runtime-web-modules/plan.md` calls it markup that
"travels with its page", which was true of both frames before this change. The
block body now lives in `connect_editor.rs`, so that sentence covers the wrapper
only.

## Behaviour deltas

- The session modal's script now wraps the pinned command in `if (session) { … }`.
  That value is always the page's own session, so the printed lines do not
  change; the script text does.
- The block's inner elements are indented six spaces in both pages (the modal
  used four). Whitespace only.

No public API, route, config key, or stored format moves.

## Checks

Dev shell: `devenv --secretspec-provider dotenv shell`, the same commands as the
`test` job, with `CARGO_TARGET_DIR` outside the checkout.

Before the change and after it:

- `cargo fmt --all -- --check`, `rig-cli` and `runtime-rs`: clean.
- `cargo clippy --all-targets -- -D warnings`, both manifests: clean.
- `cargo test`: `rig-core` 159, `rig-nix` 89, `rig-cli` green, `rig-runtime`
  128 before and 130 after with this diff's two tests. One failure,
  `acp_transport::tests::session_new_maps_cwd_to_the_guest_workdir`, was red
  before the change too. It builds under `$HOME`, and in a rig session root
  `$HOME` is `/home/agent`, which `bwrap::guest_workdir_error` refuses by
  design. Green in CI.
- `bun test client/tests`: 13 pass.

The review follow-up drops an unused parameter, so the pipeline is the compile
evidence for it; fmt is unaffected.

Not run: `bun run test:nix`. This diff touches no Nix code.
