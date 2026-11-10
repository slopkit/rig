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

**Outcome:** a reviewer changing a page template opens `rig-runtime/src/web/page_*.rs`, a reviewer changing an embedded script opens `web/script_*.rs`, and `web/mod.rs` holds the router, middleware, and handlers without a raw `<html` template, a CSS constant, or a mark in it.
**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md`, decision 6 and the third item of Migration order.

## Problem and evidence

`runtime-rs/crates/rig-runtime/src/web.rs` is 3110 lines with `#[cfg(test)]` starting at l. 2215. One file holds the router (`routes`, l. 62), HTML middleware (`no_store_html`, l. 84), the login-ticket and token routes, the page handlers, the template builders (`render_summary_page` l. 956, `render_detail_page` l. 1429, `render_agent_page` l. 263, `render_error_page` l. 930), two CSS constants (`CSS` l. 1632, `DETAIL_CSS` l. 1746), four script constants (`SUMMARY_REFRESH_SCRIPT` l. 1815, `START_AGENT_SCRIPT` l. 1847, `CHAT_SCRIPT` l. 1966, `PROCESS_SCRIPT` l. 2024), and roughly 900 lines of tests. A page change and a route change land in the same file and the same diff.

## In scope

- `web/` becomes a directory: `web/mod.rs` keeps the router, middleware, and handlers; `web/page_*.rs` holds the templates with their page CSS; `web/script_*.rs` holds the four script constants.
- No template or script text changes during the move. Visibility is whatever the move needs, and no more.

## Out of scope

- Any behaviour, route, template, CSS, or script edit. This step is a move.
- A handler fan-out under `web/handlers/`. Decision 6 caps the split at role, not at a line count.
- The card renderer and the shared chrome module.

## Risks and unknowns

- **Some tests reach a page's CSS constant.** 12 references in `web.rs::tests` use `rule_body` (l. 2369) and `media_block` (l. 2381) against `CSS` and `DETAIL_CSS`. A test that quotes a page constant has to live beside it, or the constant stays crate-visible. Pick one and apply it once; a half-moved test module is worse than either choice. The check is the test count and names before and after being identical.
- **One CSS block is shared by every page.** The head always emits that block, and error and agent pages add no CSS of their own, so it cannot live inside a single `page_*.rs`. Where it goes is this task's decision; the constraint is that the shared block stays reachable from the head builder and the emitted order (tokens, reset, page rules) is untouched.
- **`esc` and `json_for_script` are used by handlers and templates.** Both must be reachable from both without widening the public surface of the crate. Check that no `pub` appears that the module boundary did not already need.
- **A move can reorder CSS.** `session_page_height_is_viewport_true_with_a_fallback` (`web.rs:2423`) depends on rule order, so a page module must keep its rules in the order they are emitted today, not the order that reads best.

## Dependencies

Blocked by the head and header task, and by the escaper, tokens, and marks task before it: all three rewrite the same template text, and moving it first would mean moving it twice.

## Approach

Split by role, not by line count. Keep one module per page family so a page's template and its rules stay together, and one module for the scripts, since a script belongs to whoever renders it but does not need its own file. Leave the shared CSS block with the chrome it comes from rather than forcing it into a page module. Pure `git mv` moves with the text unchanged make the diff reviewable; a rename plus an edit in the same commit does not.

## Acceptance criteria

- `web/mod.rs` contains no raw `<html` template, no CSS constant, no mark, and no embedded JavaScript.
- A change to the session detail page's markup or CSS is made in one `page_*.rs` file, and a change to an embedded script in one `script_*.rs` file.
- Every runtime page renders byte-identical HTML to before the move.
- The pre-split `web.rs` file is gone and nothing references it.
- Every test that exists today still exists under the same name and passes with its assertions unchanged.

## Proof

- A before/after capture of a local runtime's `/`, `/sessions/<name>`, `/agents/<name>`, and an error page, diffed: whitespace only.
- `cargo test --manifest-path runtime-rs/Cargo.toml`, whole suite, with the pass count and the list of page/CSS test names, showing the 60 page tests still present.
- `cargo clippy --manifest-path runtime-rs/Cargo.toml --all-targets -- -D warnings` and `cargo fmt --manifest-path runtime-rs/Cargo.toml --all -- --check`.
- `wc -l` for each new module, and `rg -n "<(html|script)" runtime-rs/crates/rig-runtime/src/web/mod.rs` finding nothing.
- `git log --stat` for the move commit, showing renames with no text churn.

## Open decisions

- Whether the shared CSS block lives in `mod.rs`, with the chrome it comes from, or in a module of its own. Either satisfies the epic; pick one before the move starts rather than during it.
