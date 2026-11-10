---
title: Both page families escape, tokenize, and mark from one module
status: "status::draft"
kind: task
parent: shared-page-chrome
spec: janitor-shared-ui-chrome
source_mr_iid: 63
split_from_mr_iid: 63
mr_iid: 65
---
# Both page families escape, tokenize, and mark from one module

**Outcome:** editing the token block or either mark in `rig_core::core::html` changes a runtime session page and a card rendered by `rig card serve`, and the character `'` escapes one way in both because one delegated escaper serves both families.
**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md`, decisions 1, 2, and 4, and the first item of Migration order.

## Problem and evidence

Both families carry their own copy of the same chrome, and the copies have drifted.

- **Escaper.** `runtime-rs/crates/rig-runtime/src/web.rs:680` writes `'` as `&#x27;`. `rig-cli/src/registry/card_html.rs:330` writes `&#39;`, and a private `esc` at l. 345 only forwards to it. Same character, two renderings.
- **Brand tokens.** The `:root` block at `web.rs:1632` and `card_html.rs:34` is byte-identical except `--vk-navbar-max-width`, which only the runtime sets. `#84cc16` and `#4d7c0f` appear in those two files and nowhere else, plus a public `rig_lime()`/`rig_lime_deep()` pair at `card_html.rs:897` and 902 that nothing calls.
- **Marks.** `RIG_MARK` (`web.rs:1617`) is an 80×80 line motif, `SK_MARK` (`card_html.rs:18`) a 96×96 monogram. Each hardcodes the same `#84cc16` → `#4d7c0f` gradient stops.

No test compares the two renderers, so a brand edit that misses one side stays silent until someone opens both pages.

## In scope

- A new `rig_core::core::html` module in `runtime-rs/crates/rig-core/src/core/`, reachable from both crates (both already depend on `rig-core`, and `rig-cli/src/core/mod.rs` re-exports `rig_core::core`).
- One escaper with one entity table, `'` as `&#x27;`, delegating to `html-escape`'s `encode_quoted_attribute`.
- The shared token block plus the reset as one constant, and a style-block builder emitting tokens, then reset, then the page's own rules in that order. `--vk-navbar-max-width` joins the shared block.
- Both marks as named constants sharing one gradient definition, each artwork unchanged.
- Both families call these and delete their copies, including the two `rig_lime` accessors no caller uses.

## Out of scope

- Unifying the two marks into one artwork. That changes what readers see and needs its own decision.
- The document head and the header. They follow with their own task once tokens and marks are settled.
- Splitting `web.rs`, and any route, handler, or layout change.
- Rewriting cards that are already published. A card keeps its old chrome until its artifact changes, and its republish picks up the new one.

## Risks and unknowns

- **The wrong library function is the trap, not the wrong entity.** `encode_quoted_attribute` reproduces the runtime's current bytes exactly, so the 60 tests in `web.rs::tests` stay untouched and the only test edit in the whole epic is `card_html::tests::escape_html_matches_bun_entities` (`card_html.rs:912`), which hardcodes `&#39;`. Two other functions in the same crate compile and are wrong here: `encode_text` leaves `"` alone (attribute injection, since both families interpolate into double-quoted attributes) and `encode_safe` escapes `/` (every URL in the output). The check is a rendered page diff showing `"` still escaped; fallback is a hand-written table, which is the thing this task exists to delete.
- **CSS rule order is asserted.** `session_page_height_is_viewport_true_with_a_fallback` (`web.rs:2423`) fails if the detail page's `html` override lands before the base rule. The builder's order is tokens, reset, page rules, and the check is that test plus the detail page's diff.
- **Which renderer the epic's shared-chrome test lives in.** Each family needs a test that asserts its chrome against the shared constant rather than restating the literal, or an edit to one side still drifts. Pick the natural home in each crate.
- **The card lockfile gains one crate.** `html-escape` is new to `rig-cli/Cargo.lock` (and to `rig-core`'s manifest). MIT, no dependencies. The review surface is `Cargo.toml` plus that lockfile entry; no CI job audits crates.

## Dependencies

None to start. The head and header task follows this one, because it rewrites the same template text this task moves.

## Approach

Grow `rig_core::core::html` from these call sites rather than designing it up front: the escaper, the token block, the marks, and the ordered style builder are what the two families already share byte for byte. `rig-cli` reaches the module through its existing `crate::core` re-export. Leave `json_for_script` alone: embedding JSON in a `<script>` escapes `<` for a different reason than HTML text does.

## Acceptance criteria

- A colour or font change made in the shared token block shows on a session page served by a local runtime and on a card served by `rig card serve`, with no edit to either renderer.
- A string containing `'` renders as `&#x27;` in both a card and a session page, and a `"` in an attribute stays escaped in both.
- Neither `rig-runtime` nor `rig-cli` contains a second `:root` token block, a brand hex literal outside the shared module, an entity table, or a mark SVG.
- A detail page keeps its `html` override after the base `html, body` rule.
- Both families' rendered pages are byte-identical to before apart from the `&#39;` to `&#x27;` entity and the moved `--vk-navbar-max-width`.

## Proof

- The shared-chrome test in each family, run in both manifests: each renders a page and asserts its chrome against the shared constant, not a literal. Quote the test names and pass counts.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `cargo test --manifest-path rig-cli/Cargo.toml`, whole suites, so the 60 runtime page tests show in the count and are otherwise unmodified.
- One assertion on the shared escaper covering all five characters, quoting the output: `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#x27;`, with the crate and function it delegates to named in the MR.
- A before/after capture of `.rig/cards/<name>@<tag>/index.html` from `rig card serve`, saved before the change and diffed after. The diff should be whitespace, the `&#39;` to `&#x27;` entity, and the moved variable.
- A before/after capture of a local runtime's `/`, `/sessions/<name>`, and `/agents/<name>`, diffed for whitespace only. A literal `"` or `'` that used to be an entity means the wrong encoder was chosen.
- `rg -n "84cc16|4d7c0f|fn escape_html|fn esc\(" --glob '*.rs'` and `rg -n "'&' =>|b'&' =>" --glob '*.rs'`, quoted, showing one owner per concern and no hand-kept table.
- The lockfile diff showing `html-escape` added once and nothing else new.

## Open decisions

None. Decision 4 keeps both marks as they are.
