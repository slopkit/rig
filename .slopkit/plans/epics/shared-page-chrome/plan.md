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

**Outcome:** The runtime's served pages and the cards `rig publish` writes take their escaper, brand tokens, style block, marks, document head, and header from `rig_core::core::html`, and both binaries decode percent-encoded input through `rig_core::core::url` on top of `percent-encoding` and `form_urlencoded`. A brand edit is one edit in one file, a malformed escape no longer crashes a page, no crate keeps its own entity table or decoding loop, and `rig-runtime/src/web.rs` stops being a single 3110-line file.

**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md` (merged, spec MR !62). Decisions, target signatures, and non-goals live there. This plan fixes the task boundaries, the library choices, and the order.

**Delivery shape:** medium, one epic, one refactor with a single acceptance list and four steps that each ship on their own.

## Libraries instead of our own tables

Parsing and escaping go to crates. The chrome itself stays ours: no crate knows our brand tokens, marks, or page skeleton, and a template engine is still out of scope.

| Job | Library | Why |
| --- | --- | --- |
| HTML escaping | `html-escape` (MIT, no dependencies), `encode_quoted_attribute` | It escapes exactly `&` `<` `>` `"` `'`, with `'` as `&#x27;`. That is the table the runtime has today, so adopting it changes no runtime byte and fixes the card side's `&#39;`. |
| Percent decoding | `percent-encoding` 2.3, `percent_decode_str(..).decode_utf8_lossy()` | Already a direct dependency of `rig-runtime` (the request query uses it) and already in both lockfiles. Works on bytes, decodes UTF-8 lossily, and leaves a malformed or truncated escape literal instead of panicking. |
| Form bodies | `form_urlencoded` 1.2, the crate behind `url` | Already in both lockfiles through `url`. `parse()` is the `application/x-www-form-urlencoded` decoder the start form posts, so the `+`-means-space rule lives in the library rather than in our code. |

Two functions in `html-escape` look right and are not. `encode_text` leaves `"` alone, and both renderers interpolate escaped values into double-quoted attributes (`data-kit-base`, `href`, `aria-label`), so `encode_text` would open attribute injection. `encode_safe` also escapes `/`, which would rewrite every URL in the output.

**Supersedes spec text:** spec decision 1 and the `esc` signature under Target structure describe one entity table that we own. The table is now the library's. The output is unchanged, so the spec's acceptance criteria stand. The spec's "no new crate" meant no new workspace crate, and this adds one dependency (`html-escape`) and no workspace member.

## Problem and evidence

Both page families carry their own copy of the same chrome, and the copies have already drifted.

- **Escaper.** `web.rs::esc` (l. 680) writes `'` as `&#x27;`; `card_html.rs::escape_html` (l. 330) writes `&#39;`. Same character, two renderings of it. The runtime calls its copy in 32 places, the card renderer in 51.
- **Brand tokens.** The `:root` block in `web.rs` (l. 1632) and in `card_html.rs` (l. 34) is byte-identical apart from `--vk-navbar-max-width`, which only the runtime sets. That is luck, not design. `#84cc16` and `#4d7c0f` appear in those two files and nowhere else, plus a public `rig_lime()`/`rig_lime_deep()` pair on the card side that no caller uses.
- **Marks, head, header.** Two artworks (`RIG_MARK` is an 80×80 line motif, `SK_MARK` a 96×96 monogram), two head builders (`document_head` l. 878 against `page` l. 349), two headers. The runtime head derives a base, a three-entry import map, and `__SLOPKIT_UI_BASE__` from `kit_base()`; the card head hardcodes `https://ui.slopkit.dev/` and a one-entry map.
- **One decoder written four times, next to a library that was already there.** `rg -n "fn percent_decode|fn decode_component" --glob '*.rs'` finds four definitions while `percent-encoding` sits in `rig-runtime`'s manifest and decodes the request query. The form copy (`web.rs` l. 352) formats each decoded byte with `byte as char`, so `%C3%A9` arrives as `Ã©` and an accented session name or env value is stored mangled. The cookie copy (`rig-runtime-core/src/web.rs` l. 37) slices `&raw[i+1..i+3]` on a `&str`, so an escape whose next bytes are not ASCII (`%aé`) panics on a char boundary instead of decoding. `rig_core::core::url` owns `encode_path_segment` (l. 21) and no decoder at all.
- **Size.** `web.rs` is 3110 lines and `#[cfg(test)]` starts at l. 2214, so the router, middleware, handlers, templates, two CSS blocks, four scripts, and 900 lines of tests share one file. `card_html.rs` is 976 lines, tests from l. 907.

Nothing in CI compares the two renderers. A brand edit that misses one side stays silent until someone opens both pages.

## What the epic delivers

- Someone changing a brand colour, the font stack, or a mark edits `rig_core::core::html` and both the runtime page and the published card follow. A second copy left behind fails a test instead of drifting.
- The character `'` escapes one way, in a card and in a session page, because both call one function that delegates to `encode_quoted_attribute`.
- Someone typing `renée` into the start form, or an env value with an accent, gets `renée` back. The session record holds UTF-8.
- A malformed escape in a form body, a query, a cookie, or a card path is decoded as far as it goes and left literal where it cannot be. It does not produce a 500.
- `rig card serve` keeps its path safety while sharing the decoder, so a `%2F`-encoded, `%2e%2e%2f`-encoded, or `..` request still cannot leave the cards directory.
- A reviewer changing a page template opens `web/page_*.rs`. A reviewer changing a route opens `web/mod.rs` and does not scroll past 400 lines of embedded JavaScript.

## Out of scope

- No redesign and no new page. The rendered layout stays as it is except the `'` entity and the moved `--vk-navbar-max-width`.
- No templating engine. Pages stay Rust `format!` strings and `&'static str` CSS. One dependency for escaping and decoding is not a reason to template the pages in the same breath.
- No unification of the two marks into one artwork. That changes what readers see and needs its own decision.
- No change to the encoding half. `rig-runtime-core`'s `percent_encode` stays where it is: it keeps a different literal set than `encode_path_segment`, so folding it in would change emitted cookies and is a separate change.
- No folding of `json_for_script` into the escaper. Embedding JSON in a `<script>` escapes `<` for a different reason than HTML text does, and the library's script encoders are not a substitute for serialising JSON first.
- No change to `slopkit/ui`, to route shapes, to handler behaviour, to auth, or to which page shows what.
- No mechanism for rewriting cards that are already published.

## Tasks and order

| # | Task | Blocked by | Delivers |
| --- | --- | --- | --- |
| 1 | Both page families escape, tokenize, and mark from one module | — | editing the token block or either mark changes a runtime page and a card rendered by `rig card serve`; one delegated escaper serves both families; neither crate keeps its own entity table, `:root` block, brand hex, or mark SVG |
| 2 | Runtime and cards build their document head and header from one builder | 1 | the runtime head still carries its base, import map, and navbar slots while the card head passes `https://ui.slopkit.dev/`; a tagline or nav item change happens once |
| 3 | `web.rs` becomes routing plus page modules plus script modules | 2 | a page template change opens `web/page_*.rs`, a script change opens `web/script_*.rs`, and `web/mod.rs` holds the router, middleware, and handlers only |
| 4 | One percent decoder, and form bodies decode UTF-8 | — | an accented value submitted to the start form arrives intact, a malformed escape decodes instead of panicking, the cookie, query, form, and card-path decoders all come from `percent-encoding` and `form_urlencoded` behind one module, and `rig card serve` still refuses an escaping path |

Task 4 depends on nothing and goes first: it is the only behaviour change here and it is worth landing and proving alone before three refactors land on the same files. Tasks 2 and 3 rewrite the same template text task 1 moves, so they follow it rather than race it.

## Risks that shape the split

- **The runtime tests are the characterization suite.** 60 tests in `web.rs::tests` assert rendered entities and CSS rule order. `session_page_height_is_viewport_true_with_a_fallback` (l. 2423) fails if the detail page's `html` override lands before the base rule, so task 1 owns `style_block`'s tokens, then reset, then page-rule order. Task 3 owns keeping that order across the move.
- **The wrong library function is the trap, not the wrong entity.** `encode_quoted_attribute` produces the runtime's current bytes exactly, so its tests stay untouched and the only test edit in the epic is the card's `&#39;` literal. `encode_text` (`"` unescaped) and `encode_safe` (`/` escaped) both compile and both would silently weaken or rewrite the output, so task 1 names the function it delegates to and task 1's page diff is what catches a swap.
- **Some tests name a page's CSS constant.** 13 references from `web.rs::tests` reach `CSS` and `DETAIL_CSS` through `rule_body`/`media_block`. A test that quotes a page constant has to live beside it, or the constant stays crate-visible. Task 3 picks one and applies it once, rather than leaving a half-moved test module.
- **One runtime CSS block is shared by every page.** `document_head` always emits `CSS`; error and agent pages add no page CSS of their own. So that block cannot live inside a single `page_*.rs`. Where it goes is task 3's call, and the epic does not force it into a page module.
- **The head builder is where a name could reach CSS or raw head markup.** `<style>` content and `extra_head` are not escaped, and the title is built from session and agent names. The builder escapes the title itself and keeps CSS and head extras static, caller-supplied strings. `a_stale_pipeline_error_is_escaped` (l. 2709) and `an_agent_that_closes_the_script_tag_is_escaped` (l. 2746) are the two tests that would catch a builder that started interpolating a name into either.
- **Decoding order is what keeps `card serve` safe.** `card.rs::percent_decode` (l. 324) feeds `safe_join` (l. 310) after decoding, so an encoded separator is a separator by the time `..` is checked. The library call keeps that order; a wrapper that decodes twice, or a `safe_join` that starts receiving the raw string, reopens traversal for `%2e%2e%2f`. Task 4 keeps decode-then-split and proves it with the existing path cases plus one encoded-separator case.
- **`+` means space in exactly one place.** `form_urlencoded` is right for the start form and wrong for a query string or a card filename, where a literal `+` must stay `+`. Task 4 routes the form body through `form_urlencoded` and everything else through `percent-encoding`, and the split is visible in one module rather than in four call sites.
- **The dependency change is the lockfile diff.** No CI job audits crates, so the review surface is `Cargo.toml` plus two lockfiles. `percent-encoding` and `form_urlencoded` are already present at their current versions, so the decoder tasks add no crate to either tree. `html-escape` is new: MIT, no dependencies, and it lands with the escaper in task 1.
- **Published cards are static objects, and publish skips the rewrite.** `rig publish` leaves a tag's HTML alone when the remote `card.json` already carries the same `storePath`, so an already-published card keeps the old chrome until its artifact changes. Proof uses `rig card serve`, never S3, and the task MRs say so.
- **The token block moves one variable.** `--vk-navbar-max-width` joins the shared block and cards then carry an unused variable. Harmless, and task 1 is where it happens.

## Acceptance criteria

- A colour or font change made in `rig_core::core::html` shows on a session page served by a local runtime and on a card rendered by `rig card serve`, with no edit in `web/page_*.rs`, `web/mod.rs`, or `card_html.rs`.
- Neither `rig-runtime` nor `rig-cli` contains a second `:root` token block, brand mark SVG, entity table, document head skeleton, or brand hex literal. No crate keeps a hand-written percent-decoding loop.
- A string containing `'` renders as `&#x27;` in both a card and a session page.
- A start form submitted with `name=ren%C3%A9e` creates a session whose name reads `renée`, and the same holds for an env value.
- A request whose input carries a malformed escape (`%zz`, or `%aé` in a cookie) is answered with a page whose text keeps the bad escape literal. No page fails.
- `rig card serve` answers 404 for a path that resolves outside the cards directory, including one written with `%2F`, `%2e%2e%2f`, or `..`, exactly as it does before the epic.
- `web/mod.rs` contains no raw `<html` template, no CSS constant, no mark, and no embedded JavaScript. Templates live in `web/page_*.rs`, scripts in `web/script_*.rs`, and the pre-split `web.rs` is gone.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass for `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml`, and every runtime page and CSS test that exists today passes with its assertions unchanged.

## Proof

- The shared-chrome test in each family, run in both manifests. Each renders a page and asserts its chrome against the shared constant rather than restating the literal, so an edit to one renderer alone fails CI. Quote the test names and the pass counts in the task MRs.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `cargo test --manifest-path rig-cli/Cargo.toml`, whole suites, so the 60 runtime page tests are visibly still in the count.
- For the escaper: one assertion on the shared function covering all five characters, quoting the output (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#x27;`), plus the crate and function it delegates to in the task MR. The runtime's own escape tests passing unmodified is the second half of that.
- For the decoder: the module's tests on the shared helper for `%C3%A9`, `%zz`, `%aé`, and a bare `+`, quoting the returned strings, plus one live `POST /sessions` with `name=ren%C3%A9e` against a runtime that already holds the image, quoting the session record's `name` from `GET /v1/sessions/by-name/<name>`. Before, that field reads `renÃ©e`.
- For traversal: the `resolve_file` cases, quoted, including the encoded-separator input.
- A before/after capture of `.rig/cards/<name>@<tag>/index.html` from `rig card serve`, saved before task 1 and diffed after each step. The diff should be whitespace, the `&#39;` to `&#x27;` entity, and the moved `--vk-navbar-max-width`.
- A before/after capture of a local runtime's `/`, `/sessions/<name>`, and `/agents/<name>`, diffed for whitespace only after task 3, and a second diff after task 1 that is whitespace only. A literal `"` or `'` that has become literal where it used to be an entity means the wrong encoder was chosen.
- `rg -n "84cc16|4d7c0f|fn percent_decode|fn decode_component|fn escape_html" --glob '*.rs'` and `rg -n "'&' =>|b'&' =>" --glob '*.rs'` showing one owner per concern and no hand-kept table, quoted in the final task MR.
- The two lockfile diffs, showing `html-escape` added once and no other new crate.

## Open decisions

None block the split. The spec's two defaults stand: keep the two named marks as they are, and leave already-published cards to be rewritten by a later republish. A human who wants either changed says so before the affected task starts, and the mark decision would be its own task.
