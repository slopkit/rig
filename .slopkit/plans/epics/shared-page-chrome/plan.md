---
title: One chrome and one decoder for the pages rig renders
status: "status::draft"
kind: epic
spec: janitor-shared-ui-chrome
source_mr_iid: 62
split_from_mr_iid: 62
mr_iid: 63
---
# One chrome and one decoder for the pages rig renders

**Outcome:** The runtime's served pages and the cards `rig publish` writes take their escaper, brand tokens, style block, marks, document head, and header from `rig_core::core::html`. Both binaries decode percent-encoded input through `rig_core::core::url`. A brand edit is one edit in one file, and `rig-runtime/src/web.rs` stops being a single 3110-line file.

**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md` (merged, spec MR !62). Decisions, target signatures, and non-goals live there. This plan fixes the task boundaries and the order.

**Delivery shape:** medium · one epic · one refactor with a single acceptance list and four steps that each ship on their own.

## Problem and evidence

Both page families carry their own copy of the same chrome, and the copies have already drifted. The `:root` block in `rig-runtime/src/web.rs` (l. 1631) and in `rig-cli/src/registry/card_html.rs` (l. 34) is byte-identical today, which is luck rather than design. The two escapers disagree on the same character, `web.rs::esc` (l. 680) writes `&#x27;` and `card_html.rs::escape_html` (l. 330) writes `&#39;`, so one string renders two ways. Two marks, two head builders, and `web.rs` at 3110 lines (2214 of them tests) mean a page change and a route change land in the same file.

`rg -n "fn percent_decode|fn decode_component" --glob '*.rs'` finds four decoders. The one the runtime uses for form bodies (`web.rs` l. 352) formats each decoded byte with `byte as char`, so `%C3%A9` arrives as `Ã©` and an accented session name or env value is stored mangled. `rig_core::core::url` already owns `encode_path_segment` at l. 21, so the decoding half is missing from the module that should hold it.

Nothing in CI notices any of this. No test compares the two renderers, so a brand edit that misses one side ships silently.

## What the epic delivers

- Someone changing a brand colour, the font stack, or a mark edits `rig_core::core::html` and both the runtime page and the published card follow. A second copy left behind makes a test fail instead of drifting.
- The character `'` escapes the same way in a card and in a session page.
- Someone typing `renée` into the start form, or an env value with an accent, gets `renée` back. The session record holds UTF-8, not mojibake.
- `rig card serve` keeps its path safety while sharing the decoder, so a `%2F`-encoded or `..` request still cannot leave the cards directory.
- A reviewer changing one page template opens `web/page_*.rs`; a reviewer changing a route opens `web/mod.rs` and does not scroll past 400 lines of embedded JavaScript.

## Out of scope

- No redesign and no new page. The rendered layout stays as it is except the `'` entity and the moved `--vk-navbar-max-width`.
- No templating engine. Pages stay Rust `format!` strings and `&'static str` CSS.
- No unification of the two marks into one artwork. That changes what readers see and needs its own decision.
- No change to `slopkit/ui`, to route shapes, to handler behaviour, to auth, or to which page shows what.
- No mechanism for rewriting cards that are already published.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | Both page families escape, tokenize, and mark from one module | — | editing the token block or either mark changes a runtime page and a card rendered by `rig card serve`; neither crate keeps a second entity table, `:root` block, or mark SVG |
| 2 | Runtime and cards build their document head and header from one builder | 1 | the runtime head still carries its base, import map, and navbar slots while the card head passes `https://ui.slopkit.dev/`; a tagline or nav item change happens once |
| 3 | `web.rs` becomes routing plus page modules plus script modules | 2 | a page template change opens `web/page_*.rs`, a script change opens `web/script_*.rs`, and `web/mod.rs` holds the router, middleware, and handlers only |
| 4 | One percent decoder, and form bodies decode UTF-8 | — | an accented value submitted to the start form arrives intact, the cookie and query decoders come from the same place, and `rig card serve` still refuses an escaping path |

Task 4 depends on nothing and can go first if a small MR is wanted sooner. Tasks 2 and 3 rewrite the same template text task 1 moves, so they follow it rather than race it. Landing 4 before 3 keeps the decoder edit out of the file split; landing it after is still correct, just a wider diff.

## Risks that shape the split

- **The runtime tests are the characterization suite.** 60 tests in `web.rs::tests` assert rendered entities and CSS rule order. `session_page_height_is_viewport_true_with_a_fallback` (l. 2423) fails if the detail page's `html` override lands before the base rule, so task 1 owns `style_block`'s tokens → reset → page rule order. Task 3 owns keeping that order across the move.
- **One existing test is meant to change.** `card_html::tests::escape_html_matches_bun_entities` (l. 912) hardcodes `&#39;` and becomes `&#x27;` in task 1. The runtime tests stay untouched for the whole epic.
- **Published cards are static objects, and publish skips the rewrite.** `rig publish` leaves a tag's HTML alone when the remote `card.json` already carries the same `storePath`, so an already-published card keeps the old chrome until its artifact changes. Proof uses `rig card serve`, never S3, and the task MRs say so.
- **`rig card serve` decodes into `safe_join`.** `card.rs::percent_decode` (l. 324) feeds `safe_join` (l. 310), guarded today by `resolve_file_applies_ts_path_mapping` (l. 507). Task 4 adopts the shared decoder without changing what those paths resolve to.
- **The token block moves one variable.** `--vk-navbar-max-width` joins the shared block and cards then carry an unused variable. Harmless, and task 1 is where it happens.

## Acceptance criteria

- A colour or font change made in `rig_core::core::html` shows on a session page served by a local runtime and on a card rendered by `rig card serve`, with no edit in `web/page_*.rs`, `web/mod.rs`, or `card_html.rs`.
- Neither `rig-runtime` nor `rig-cli` contains a second `:root` token block, brand mark SVG, entity table, or document head skeleton.
- A string containing `'` renders as `&#x27;` in both a card and a session page.
- A start form submitted with `name=ren%C3%A9e` creates a session whose name reads `renée`, and the same holds for an env value.
- `rig card serve` answers 404 for a path that resolves outside the cards directory, including one written with `%2F` or `..`, exactly as it does before the epic.
- `web/mod.rs` contains no raw `<html` template, no CSS constant, no mark, and no embedded JavaScript. Templates live in `web/page_*.rs`, scripts in `web/script_*.rs`, and the pre-split `web.rs` is gone.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, and every runtime page and CSS test that exists today passes unmodified.

## Proof

- The shared-chrome test in each family, run in both manifests. Each renders a page and asserts its chrome against the shared constant rather than restating the literal, so an edit to one renderer alone fails CI.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `cargo test --manifest-path rig-cli/Cargo.toml`, with the test names and pass counts quoted in the task MRs.
- A before/after capture of `.rig/cards/<name>@<tag>/index.html` from `rig card serve`, saved before task 1 and diffed after each step. The diff should be whitespace, the `&#39;` → `&#x27;` entity, and the moved `--vk-navbar-max-width`.
- A before/after capture of a local runtime's `/`, `/sessions/<name>`, and `/agents/<name>`, diffed for whitespace only after task 3.
- `rg -n "84cc16|4d7c0f|fn esc\(|fn escape_html|fn percent_decode|fn decode_component" --glob '*.rs'` showing one owner per concern, quoted in the final task MR.

## Open decisions

None block the split. The spec's two defaults stand: keep the two named marks as they are, and leave already-published cards to be rewritten by a later republish. A human who wants either changed says so before the affected task starts, and the mark decision would be its own task.
