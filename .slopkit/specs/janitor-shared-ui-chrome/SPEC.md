---
mr_iid: 62
---
# One source of truth for the pages rig renders

Status: proposed (janitor survey, 2026-11-10)

## Problem

Rig renders two families of HTML page from Rust:

| Pages | Rendered by | Served from |
|---|---|---|
| session list, session detail, start form, error page, agent page | `runtime-rs/crates/rig-runtime/src/web.rs` (~3100 lines) | the runtime over TLS |
| artifact cards and the repo home page | `rig-cli/src/registry/card_html.rs` (976 lines) | `rig publish` writes them to S3 |

Each family carries its own copy of the same site chrome:

- **Brand tokens.** Both hardcode `#84cc16` / `#4d7c0f`, `#0a0c10`, `--surface`, the Bricolage/Geist font stack, and a dark `color-scheme`. The runtime's page `<style>` block is `CSS` (113 lines) plus `DETAIL_CSS`; the card pages have their own `CSS` (293 lines).
- **A brand mark.** `RIG_MARK` in `web.rs` and `SK_MARK` in `card_html.rs`: different SVGs, same palette, both hand-maintained.
- **An escaper.** `web.rs::esc` escapes `'` as `&#x27;`; `card_html.rs::escape_html` escapes it as `&#39;`, and `card_html.rs` keeps a private `esc` that only forwards to `escape_html`.
- **A page shell.** `document_head`/`site_navbar` in `web.rs` versus `page`/`site_header` in `card_html.rs`, both assembling the head, the Google Fonts links, the `slopkit-ui.css` link, and the import map.

The same drift already happened to the query-string plumbing. Three percent-decoding implementations exist: `rig-runtime-core/src/web.rs::percent_decode` (strict), `rig-runtime/src/web.rs::percent_decode` (turns `+` into a space, then formats each decoded byte with `byte as char`), and `rig-runtime/src/webhooks.rs`, which uses the `percent_encoding` crate. The hand-rolled form decoder is also wrong for non-ASCII input: `%C3%A9` decodes to `Ã©`, so a session name or env value typed with an accent arrives mangled.

## Target structure

One crate-owned module for the chrome both families share, and one decoder:

1. `rig_core::core::html` (name and crate to be decided by the planner):
   - `esc(&str) -> String`, with one documented entity table.
   - The brand token block as a single `&'static str`, and the type scale and surface variables next to it.
   - The brand mark SVG, so a logo change is one edit.
   - `document_head(title, extra_css) -> String` and a navbar/header builder with the parameters each family actually varies (`base` URL for the runtime, a relative home link for published pages).
2. One `percent_decode` (or the `percent_encoding` crate directly) used by every form body, with `+`-as-space only where a form body is parsed.
3. `web.rs` shrinks to routing plus page-specific rendering; the page scripts (`SUMMARY_REFRESH_SCRIPT`, `START_AGENT_SCRIPT`, `CHAT_SCRIPT`, `PROCESS_SCRIPT`, ~470 lines of embedded JS) move into their own module beside the pages that use them.

## Why the current shape blocks change

- A brand change (colour, font, logo, nav item) is four edits in two crates, and nothing fails when one is missed: the published card and the hosted session page drift silently, because no test compares them.
- Both files are past the size where a reader can hold them: `web.rs` mixes routing, auth-adjacent handlers, HTML templates, CSS, and embedded JavaScript. A page change and a route change land in the same file and the same diff.
- The escaped-entity mismatch means a string can render differently in a card and in the UI, and the third percent decoder is a standing invitation to write a fourth.

## Migration order

Each step is shippable on its own and behavior-preserving; do them in this order so the shared module grows from real call sites rather than a guess.

1. Move `esc`/`escape_html` into the shared module with one entity table (keep `&#x27;`; `&#39;` and `&#x27;` are the same character) and point both crates at it.
2. Move the brand token block and the mark SVG out, with the two families keeping their own page-specific rules. Diff the rendered CSS before and after: the published card CSS is a superset with layout rules, so only the `:root` block and brand classes move.
3. Move `document_head` and the navbar/header builder, parameterising the `<base>`/absolute-URL difference.
4. Split `web.rs`: `web/page_*.rs` for the templates, `web/script_*.rs` for the embedded JS, `web/mod.rs` for the router and handlers.
5. Replace the three decoders with one; then, in a separate behavior MR, fix the non-ASCII case and add a test for it.

## Risks

- `web.rs` has a large test module (CSS assertions such as `session_page_height_is_viewport_true_with_a_fallback`, served-page tests). Moving templates must keep those tests green; they are the characterization suite for this refactor.
- Published cards are static files: a change to the shared CSS changes bytes on the next publish but not on existing objects, so cards published before the refactor keep the old CSS. That is acceptable (republish overwrites) but must be stated in the MR.
- The runtime page's `data-kit-base`/import-map URLs depend on `kit_base()`; the shared head must not acquire a hard-coded root.

## Non-goals

- No redesign, no new page, no CSS cleanup beyond moving the token block.
- No fix for the non-ASCII percent decoding in this refactor; it needs its own behavior change with a test.
- No templating engine. The pages stay Rust `format!` strings; the point is one owner, not a new dependency.

## Acceptance criteria

- One definition each of the brand tokens, the mark, and the escaper, used by both page families.
- `runtime-rs/crates/rig-runtime/src/web.rs` under 500 lines for the router plus handlers, with templates and scripts in named modules.
- One percent decoder in the tree.
- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --all -- --check`, and `cargo test` pass for both workspaces; the existing `web.rs` CSS/page tests still pass unmodified.
- `rig publish` of a sample agent and layer produces a card page whose rendered `:root` tokens and brand markup match the runtime's.

## Proof

- Before/after HTML captured from a running local runtime (`/`, `/sessions/<name>`, `/agents/<name>`) and from `rig publish --dry-run`-style generation, diffed for whitespace only.
- The `web.rs` test module passes without edits (it asserts the served page's chrome hooks).
- `rg -c "civil|percent_decode|84cc16"` in the tree shows one owner per concern.
