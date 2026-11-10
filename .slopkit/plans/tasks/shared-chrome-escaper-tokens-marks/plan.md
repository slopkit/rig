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

- **Escaper.** `web::esc` in `runtime-rs/crates/rig-runtime/src/web.rs` writes `'` as `&#x27;`. `card_html::escape_html` writes `&#39;`, and a private `esc` in the same file only forwards to it. Same character, two renderings. The card copy documents itself as "Port of `Bun.escapeHTML`", which is where the `&#39;` came from and why its test is named `escape_html_matches_bun_entities`.
- **Brand tokens.** The `:root` block in the runtime `CSS` constant and in the card `CSS` constant is byte-identical apart from `--vk-navbar-max-width`, which only the runtime sets. `rg -n "84cc16|4d7c0f" --glob '*.rs'` returns those two files and nothing else. The card side also exports `rig_lime()` and `rig_lime_deep()`, and no caller in the tree uses either.
- **Marks.** `RIG_MARK` is an 80x80 line motif, `SK_MARK` a 96x96 monogram. Each hardcodes the same `#84cc16` to `#4d7c0f` gradient stops, and neither reads a shared definition.

No test compares the two renderers. A brand edit that misses one side stays silent until someone opens both pages.

## In scope

- A new `rig_core::core::html` module reachable from both crates. Both already depend on `rig-core`; `rig-cli` reaches it through the explicit name list in `crate::core`, which grows by one entry.
- One escaper with one entity table, `'` as `&#x27;`, delegating to `html-escape`'s `encode_quoted_attribute`.
- The shared token block plus the reset as one constant, and a style builder emitting tokens, then reset, then the page's own rules, in that order. `--vk-navbar-max-width` joins the shared block.
- Both marks as named constants whose gradient stops come from one place, with each artwork's emitted markup unchanged.
- Both families call these and delete their copies, including the two `rig_lime` accessors and the `Bun.escapeHTML` claim the card escaper carries.

## Out of scope

- Unifying the two marks into one artwork. That changes what readers see and needs its own decision.
- The document head and the header. They follow with their own task once tokens and marks are settled.
- Splitting `web.rs`, and any route, handler, or layout change.
- Rewriting cards that are already published. A card keeps its old chrome until its artifact changes, and its republish picks up the new one.

## Risks and unknowns

- **The wrong library function is the trap, not the wrong entity.** `encode_quoted_attribute` reproduces the runtime's current bytes exactly, so the 60 tests in `web.rs::tests` stay untouched and the only test edit in the whole epic is `card_html::tests::escape_html_matches_bun_entities`, which hardcodes `&#39;`. Two other functions in the same crate compile and are wrong here. `encode_text` leaves `"` alone, and both renderers interpolate escaped values into double-quoted attributes, so it would open attribute injection. `encode_safe` also escapes `/`, which would rewrite every URL in the output. The check is a rendered page diff with a `"` in an attribute still escaped and a `href` still carrying its slashes. Fallback is a hand-written table, which is the thing this task exists to delete.
- **The style builder has two CSS layers on one side and one on the other.** The runtime emits a shared base block and then the page's extra rules; the cards emit one block. Tests read the runtime base block as a constant (`rule_body(CSS, ...)`, `CSS.contains(".chip-failed {")`), so that block keeps its shape and only the tokens and the reset move out of it. The builder takes one argument, the rules that follow the reset. If its signature grows a second CSS argument, the families have started to diverge again.
- **CSS rule order is asserted.** `session_page_height_is_viewport_true_with_a_fallback` renders the detail page and fails if its `html` override lands before the base `html, body` rule. The builder's order is tokens, reset, page rules, and the check is that test plus the detail page's diff.
- **One owner for the gradient stops is not free in Rust.** Stable Rust cannot concatenate two constants into a `&'static str`, so the stops are either threaded through a macro that emits both the tokens and the artwork, or the artwork is rendered at call time. Either is fine. A CSS `var()` inside `stop-color` is not: it changes the emitted bytes at best and depends on browser support at worst. The mark diff is the check.
- **A shared-chrome test that cannot fail is worse than none.** A test comparing the rendered page against the constant the page was just built from passes even when a renderer keeps a private copy. It has to fail when a renderer is pointed back at a local block or a local mark, and the only way to know is to try that once.
- **The card escaper's test name and doc comment stop being true.** `escape_html_matches_bun_entities` and "Port of `Bun.escapeHTML`" describe the behaviour this task removes. Rename them with the assertion, or the next reader learns the wrong rule.
- **The dependency is new to both lockfiles.** `html-escape` (MIT, no dependencies) is in neither `runtime-rs/Cargo.lock` nor `rig-cli/Cargo.lock` today. It arrives once, through `rig-core`, and both locks record it. CI runs plain `cargo test` with no `--locked` or `--offline`, so the first build fetches it. The review surface is the manifest plus the two lockfile entries.
- **The before capture has a deadline.** Both page diffs need a capture taken before the first commit. If it is missed, take it from the merge base in a worktree rather than describing what the diff would have shown.

## Dependencies

None to start. The head and header task in the epic follows this one, because it rewrites the same template text this task moves. The epic's decoder task shares no file with this one and can land in parallel.

## Approach

Grow `rig_core::core::html` from these call sites rather than designing it up front. The escaper, the token block, the reset, the marks, and the ordered style builder are what the two families already share byte for byte, so each addition lands as a deletion somewhere else. `rig-cli` reaches the module through its existing `crate::core` re-export.

Leave `json_for_script` alone. Embedding JSON in a `<script>` escapes `<` for a different reason than HTML text does, and the library's script encoders are not a substitute for serialising JSON first.

The runtime's base CSS stays a constant of its own and travels as the page's own rules. That keeps the two existing test call sites working and makes the token block the only thing that moves out of it.

## Acceptance criteria

- A colour or font change made in the shared token block shows on a session page served by a local runtime, on a card served by `rig card serve`, and on that serve's repo home page, with no edit to either renderer.
- A string containing `'` renders as `&#x27;` in both a card and a session page, and a `"` in an attribute stays escaped in both.
- A URL rendered into a `href` keeps its slashes.
- Neither `rig-runtime` nor `rig-cli` contains a second `:root` token block, a brand hex literal outside the shared module, an entity table, or a mark SVG.
- A detail page keeps its `html` override after the base `html, body` rule, and its own rules still come after the shared reset.
- Both families' rendered pages are byte-identical to before apart from the `&#39;` to `&#x27;` entity and the moved `--vk-navbar-max-width`.
- The card escaper, the two `rig_lime` accessors, and the `Bun.escapeHTML` claim are gone from the tree.

## Proof

- The shared-chrome test in each family, run in both manifests: each renders a page and asserts its chrome against the shared constant, not a literal. Quote the test names, the pass counts, and the one mutation you tried (a renderer pointed back at a local block or mark) that made it fail.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `cargo test --manifest-path rig-cli/Cargo.toml`, whole suites, so the 60 runtime page tests show in the count and are otherwise unmodified.
- One assertion on the shared escaper covering all five characters, quoting the output: `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#x27;`, with the crate and function it delegates to named in the MR.
- A before/after capture of `.rig/cards/agents/<name>@<tag>/index.html` and `.rig/cards/index.html` from `rig card serve`, saved before the change and diffed after. The diff should be whitespace, the `&#39;` to `&#x27;` entity, and the moved variable. If a workspace eval is not to hand, render the card and repo-home fixtures at the merge base instead, since both render functions take plain data, and say in the MR which route you took.
- A before/after capture of a local runtime's `/`, `/sessions/<name>`, and `/agents/<name>`, diffed for whitespace only. A literal `"` or `'` where an entity used to be means the wrong encoder was chosen. If no runtime with a pulled image is to hand, render those pages from the fixture types at the merge base and say so.
- `rg -n "84cc16|4d7c0f|:root|fn escape_html|fn esc\(" --glob '*.rs'` and `rg -n "'&' =>|b'&' =>" --glob '*.rs'`, quoted, showing one owner per concern and no hand-kept table.
- The lockfile diff showing `html-escape` added once in each lockfile and nothing else new.

## Open decisions

None. Decision 4 keeps both marks as they are.
