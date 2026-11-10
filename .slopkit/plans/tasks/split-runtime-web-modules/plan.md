---
title: web.rs becomes routing, page modules, and script modules
status: "status::draft"
kind: task
parent: shared-page-chrome
spec: janitor-shared-ui-chrome
source_mr_iid: 63
split_from_mr_iid: 63
mr_iid: 67
---
# web.rs becomes routing, page modules, and script modules

**Outcome:** a reviewer changing a page template opens one `web/page_*.rs`, a reviewer changing an embedded script opens one `web/script_*.rs`, and `web/mod.rs` holds the router, middleware, handlers, and the view types those handlers fill, with no `<html` skeleton, no `<script>` body, and no CSS block in it. Every page the runtime serves renders the same bytes as before the move, and every test keeps its name and its body.
**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md`, decision 6 and step 3 of Migration order.

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/web.rs` is 3110 lines with `#[cfg(test)]` starting at l. 2215. One file holds the router (`routes`, l. 62), the HTML middleware (`no_store_html`, l. 84), the login-ticket and token handlers, four page handlers (l. 168 to 262), the view types and their builders (`SessionSummaryView` l. 785, `SessionDetailView` l. 842), the page bodies (`render_agent_page` l. 263, `render_error_page` l. 930, `render_summary_page` l. 956, `render_detail_page` l. 1429), two CSS blocks (`CSS` l. 1632, `DETAIL_CSS` l. 1746), four script constants (`SUMMARY_REFRESH_SCRIPT` l. 1815, `START_AGENT_SCRIPT` l. 1847, `CHAT_SCRIPT` l. 1966, `PROCESS_SCRIPT` l. 2024), and 60 tests. A page change and a route change land in the same file and the same diff.

Only one item in this file crosses the crate boundary: `main.rs` l. 316 calls `web::routes`. Nothing else in `rig-runtime` or `rig-runtime-core` names a page body, a script, a style block, or the escaper, and `tests/e2e` drives the routes over HTTP without naming a module. That is what makes a pure move cheap, and it is also the boundary that must survive the move unchanged.

**Line numbers above describe the tree before !65 and !66.** Those two tasks rewrite the same template text, so by the time this one starts the file will be shorter (the token block, reset, `RIG_MARK`, and the head and navbar bodies leave it) and every number will have shifted. The structure and the coupling below hold regardless; the numbers are here so a reader can find the regions, not as coordinates to trust.

## What the split has to absorb

Three groups of things are shared by more than one page today. Placing any of them inside one page's module is what makes the move look finished while leaving a page that cannot build.

- **Both CSS blocks are shared.** `document_head` emits `CSS` for every page (l. 900), so it reaches all four. `DETAIL_CSS` is passed by the agent page (l. 334) and by the detail page (l. 1521). Neither block belongs to one page family. Splitting `DETAIL_CSS` into a session part and an agent part would drop rules from the agent page's head and change the emitted bytes, so it stays one block.
- **The shell furniture is shared.** `settings_panel` (l. 1102) and `page_scripts` (l. 1373, the settings dialog, connect-editor dialog, stop confirm, navbar menu and avatar fallback script) are emitted by all four pages. `page_scripts` is an embedded `<script>` body that is not one of the four named constants.
- **The handler and template surface overlaps.** The view types are filled by the handlers from `SessionRecord`, including filesystem sizes and uptime, and consumed by the page bodies. Helpers such as `avatar_src`, `avatar_href`, `image_html`, `image_url`, `status_chip_class`, `status_rank`, and `listed` are called from both the view builders and the page bodies. `json_for_script` and `script_literal` are called from script bodies only.

Per-page markup is separable. `connect_editor_block` (l. 1255) is emitted only by the agent page and `connect_editor_modal` (l. 1313) only by the detail page, so each travels with its page.

**Nine of the 60 tests read a CSS constant:** ten `rule_body`/`media_block` calls plus four direct `contains` checks, 14 assertions in all, spread across `session_page_height_is_viewport_true_with_a_fallback`, `session_page_compact_chrome_below_the_phone_breakpoint`, `phone_session_actions_ride_in_the_site_bar_menu`, `session_page_status_wraps_and_controls_meet_touch_height`, `chat_pane_fills_the_stage`, `catalog_aside_gets_its_own_row_below_the_tablet_breakpoint`, `catalog_and_start_controls_meet_touch_height`, `failed_and_archived_chips_are_not_green`, and `long_session_names_wrap_instead_of_overflowing`. The test module also shares three fixtures (`session_detail_fixture`, `summary_fixture`, `start_agent_fixture`) and two CSS readers across every page family.

## In scope

- `web.rs` becomes `web/mod.rs` plus page, script, and shell modules: each page's markup in one page module, the four named page-level scripts in script modules, the pieces every page emits (the settings panel, the shared page script, both CSS blocks, and the head and navbar wrappers if !66 leaves them in this file) in one module of their own.
- Visibility is widened only as far as the move needs: `pub(super)` at most, and only for items a page, a script, or the test module has to reach.
- No template, script, or CSS text changes. No `esc(` call is added, dropped, or reordered; no `{{` becomes `{`.

## Out of scope

- Any behaviour, route, template, CSS, or script edit. This step is a move.
- A handler fan-out under `web/handlers/`. Decision 6 caps the split at role, not at a line count.
- Splitting the test module per page, or editing a test body or an assertion.
- The card renderer, the shared chrome module, and the shared head builder's own internals (!65 and !66).
- Renaming `DETAIL_CSS`, `CSS`, or any moved function. A rename here would hide the move in the diff.

## Risks and unknowns

- **A retyped template loses an `esc(` or a `{{`.** The moved page bodies interpolate session names, agent names, error text, and JSON. Two tests exist for exactly that: `a_stale_pipeline_error_is_escaped` (l. 2709) and `an_agent_that_closes_the_script_tag_is_escaped` (l. 2746). The check is that both still pass plus `git show --stat -M` on the move commit showing moved lines and no rewritten ones. Fallback is to move again as a pure cut and paste rather than to patch the retyped text.
- **A page module cannot reach what it renders.** If the view types, the avatar helpers, or `json_for_script` move to the wrong side of the boundary, the module builds only after someone widens them to `pub(crate)` or duplicates them. The check is the diff: every added visibility is `pub(super)`, and `rg -n "pub\(crate\)|pub fn" runtime-rs/crates/rig-runtime/src/web/` gains nothing.
- **A CSS block loses its order.** `session_page_height_is_viewport_true_with_a_fallback` fails if the detail page's `html` override lands before the base `html, body` rule, and `chat_pane_fills_the_stage` reads the detail block's stage rules. Rule order inside a block and the order blocks are emitted in (`CSS` before the page's extra CSS) stay byte for byte. The check is those two tests plus the page diff.
- **The capture diff will not be empty for the wrong reason.** `format_uptime_now` writes the session uptime into both pages and the process tab tail follows the log. Those fields differ between two captures of the same build. Name the masked fields in the MR before diffing, rather than reporting a non-empty diff as a failure or as expected.
- **The test list can drift while modules move.** `cargo test -- --list` before and after is the only check that catches a test dropped in the shuffle; the count alone does not, because a dropped test and a new one cancel out.
- **The branch goes stale.** This task sits behind two merges that rewrite the same text. Rebase on the branch that carries !66 before starting, and use that tree's numbers.

## Dependencies

Blocked by !65 (escaper, tokens, marks) and !66 (head and header) in that order. Both rewrite template text this task moves, so moving first would mean moving it twice and then rewriting it under the new layout. !65 and !66 leave `esc` coming from `rig_core::core::html` and the head and navbar reduced to a call into the shared builder, which removes the escaper and the mark from what this task has to place.

## Approach

Split by role, once. The four roles are the ones a reviewer arrives with: routing and handlers, a page's markup, a script body, and the pieces every page emits. The view types and their builders stay with the handlers that fill them, because they read filesystem sizes and uptime from a `SessionRecord`; the page bodies consume them. The `render_*` functions are the only seam between the two sides.

The pieces every page emits go to one module rather than into a page module or back into `mod.rs`, because both CSS blocks and both shared shell pieces are emitted by more than one page (see above). This is the answer to the open decision the draft carried, and it is what makes `web/mod.rs` able to satisfy its acceptance: no CSS, no `<html`, no `<script>`.

There is one test module, and it stays one. Its fully qualified names (`web::tests::…`), its three fixtures, and its two CSS readers survive; the parser constants it reads become `pub(super)`. Moving the test bodies beside their constants would rename every test in the suite and split the fixtures across page families. Whether the single test module physically moves to its own file is the developer's call, because it changes no name and no assertion.

Rejected: a `web/handlers/` fan-out (the spec caps the split at role), splitting `DETAIL_CSS` (changes emitted bytes), and a `pub(crate)` re-export facade in `mod.rs` (it would put every name back in one place and undo the split).

## Acceptance criteria

- A reviewer changing the session detail page's markup edits one page module, and changing the summary refresh script edits one script module. Neither diff touches the router, a handler, another page, or a style block.
- A review of `web/mod.rs` finds the router, the middleware, the handlers, and the view types. It finds no HTML document skeleton, no `<script>` body, and no CSS block.
- Every page the runtime serves renders the same markup and styles as before the move, except fields that depend on the clock or on a live log.
- Every test that exists before the move still runs and passes under the same fully qualified name, with an unchanged body.
- The crate's outward surface is unchanged: `main.rs` reaches `web::routes` and nothing else outside the module names a page, script, or style item.
- No item in the module gains visibility wider than the move needs.

## Proof

- `cargo test --manifest-path runtime-rs/Cargo.toml --lib -- --list | sort` captured before the first extraction and after the last, diffed. The diff is empty; quote the listing's line count and the 60 page-test names it contains.
- The full `cargo test --manifest-path runtime-rs/Cargo.toml` run: quote the `test result:` line with the pass count.
- `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings` and `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check`, both clean.
- `git show --stat -M` for the move commits: `web.rs` becomes `web/mod.rs`, each extraction shows high similarity with no rewritten lines, and the only additions are module declarations and `use` lines.
- `rg -n "<html|<body|<script" runtime-rs/crates/rig-runtime/src/web/mod.rs` returns nothing, and `wc -l` for each new module is quoted.
- A capture of `/`, `/sessions/<name>`, `/agents/<name>`, and a 404 page from a local runtime before the move and after it, diffed with the uptime text and the live log tail masked. The diff is empty; the masked fields are named in the MR.
- `git ls-files runtime-rs/crates/rig-runtime/src/web.rs` prints nothing, and `rg -n "src/web\.rs"` finds no reference.

## Open decisions

None. The two the draft carried are settled above (where the shared CSS lives, and that the tests stay in one module), and the epic left no decision that constrains this task.
