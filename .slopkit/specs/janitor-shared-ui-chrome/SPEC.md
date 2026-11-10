---
mr_iid: 62
---
# One source of truth for the pages rig renders

Status: draft (kit::spec). Scope: the two Rust HTML renderers — the runtime's
hosted pages and the artifact cards `rig publish` writes — share one chrome
module (escaper, brand tokens, mark, document head), one percent decoder, and
`rig-runtime/src/web.rs` is split into routing/handlers, page templates, and page
scripts. No redesign, no templating engine, no page changes beyond the accent fix
noted below.

## Problem

Rig renders two families of HTML page from Rust:

| Pages | Rendered by | Served from |
|---|---|---|
| session list, session detail, start form, error page, agent page | `runtime-rs/crates/rig-runtime/src/web.rs` (3109 lines, 2214 of them tests) | the runtime over TLS |
| artifact cards and the repo home page | `rig-cli/src/registry/card_html.rs` (976 lines, tests from l. 907) | `rig publish` writes them to S3 |

Each carries its own copy of the same site chrome.

**Brand tokens.** The `:root` block in `web.rs` `CSS` (l. 1631) and in
`card_html.rs` `CSS` (l. 34) is byte-identical apart from `--vk-navbar-max-width`,
which only the runtime sets. The reset that follows — `*`, `html, body`, `body` —
is byte-identical too. Everything after it diverges: `a` is
`var(--rig-primary)` on the runtime and `inherit` on cards, and the brand classes
have different names and sizes (`.brand-slot`/`.brand-slot svg` versus
`.logo-mark`/`.brand-text`/`.logo-text`/`.logo-tagline`).

**A brand mark.** `RIG_MARK` (`web.rs` l. 1616) is an 80×80 line motif;
`SK_MARK` (`card_html.rs` l. 18) is a 96×96 `SK` monogram. Different artwork,
and each hardcodes the same `#84cc16` → `#4d7c0f` gradient stops.

**An escaper.** `web.rs::esc` (l. 679) escapes `'` as `&#x27;`;
`card_html.rs::escape_html` (l. 330) escapes it as `&#39;`, and `card_html.rs`
keeps a private `esc` that only forwards to it.

**A page shell.** `document_head` (l. 878) and `site_navbar` (l. 906) in `web.rs`
versus `page` (l. 349) and `site_header` (l. 356) in `card_html.rs`. They are the
same skeleton with different wiring: the runtime head is base-parameterised
(`data-kit-base`, `meta slopkit-ui-base`, `globalThis.__SLOPKIT_UI_BASE__`, a
three-entry import map derived from `kit_base()`), while the card head hardcodes
`https://ui.slopkit.dev/` and a one-entry import map.

**Query-string plumbing.** Four percent decoders exist, not one:

| Site | Behaviour |
|---|---|
| `rig-runtime-core/src/web.rs::percent_decode` (l. 36) | byte-accurate, `from_utf8_lossy`; used for cookie header values |
| `rig-runtime/src/web.rs::percent_decode` (l. 351) | `+`→space, then `byte as char`; used for form bodies — **mojibake** |
| `rig-runtime/src/webhooks.rs::decode_component` (l. 283) | `percent_encoding` crate, no `+` handling; used for the request query |
| `rig-cli/src/cli/commands/card.rs::percent_decode` (l. 323) | a second byte-accurate copy; used for `rig card serve` request paths |

The runtime form decoder formats each decoded byte with `byte as char`, so
`%C3%A9` arrives as `Ã©`: a session name or an env value typed with an accent is
mangled. `encode_path_segment` already lives in `rig_core::core::url`; the
decoders never moved next to it.

## Why the current shape blocks change

- A brand change (colour, font, logo, nav item) is four edits in two crates, and
  nothing fails when one is missed. No test compares the two renderers, so the
  published card and the hosted page drift silently.
- Both files are past the size where a reader can hold them. `web.rs` mixes
  routing, auth-adjacent handlers, HTML templates, two CSS blocks, and 400 lines
  of embedded JavaScript constants. A page change and a route change land in the
  same file and the same diff.
- The escaped-entity mismatch means the same string can render differently in a
  card and in the UI, and a fourth decoder is the standing invitation the fourth
  one already answered.

## Target structure

`rig_core::core::html`, a new module in `runtime-rs/crates/rig-core/src/core/`.
`rig-core` is already a path dependency of both `rig-cli` and `rig-runtime`, and
`rig-cli/src/core/mod.rs` re-exports it, so both crates reach it as
`crate::core::html` / `rig_core::core::html`. No new crate.

- `esc(&str) -> String` — one entity table, `'` as `&#x27;`.
- `CHROME_CSS` — the shared `:root` tokens plus the reset, and
  `style_block(extra_css) -> String` emitting tokens, reset, then the page's own
  rules **in that order** (the detail page's `html` override must land after the
  base rule).
- `MARK_RIG` and `MARK_SLOPKIT` — the two artworks, with the gradient stops taken
  from the token hexes instead of retyped.
- `Head { title, base, extra_css, extra_head, module_map }` and
  `document_head(Head) -> String`, plus a header builder taking the tagline, the
  home href, the current nav item, and extra navbar slots (`web.rs` puts the
  session tabs and Stop in the mobile menu).
- No env reads. The runtime passes `kit_base()` in; cards pass
  `https://ui.slopkit.dev/`. `data-kit-base`, `meta slopkit-ui-base`, the
  `__SLOPKIT_UI_BASE__` script, and the `@slopkit/chat*` import-map entries stay
  runtime-only inputs, not defaults.

`rig_core::core::url` gains `percent_decode(&str) -> String` (bytes →
`from_utf8_lossy`) and `form_component(&str) -> String` (`+`→space, then
`percent_decode`), beside `encode_path_segment`.

Under `rig-runtime/src/`: `web/mod.rs` keeps the router, middleware, and
handlers; `web/page_*.rs` holds the templates (`page_summary`, `page_detail`,
`page_agent`, `page_error`) with their page CSS; `web/script_*.rs` holds
`SUMMARY_REFRESH_SCRIPT`, `START_AGENT_SCRIPT`, `CHAT_SCRIPT`, `PROCESS_SCRIPT`.

## Decisions

1. **One escaper, `&#x27;`.** The two entities are the same character; the runtime
   tests already assert `&#x27;` (l. 2684) and must stay unmodified. Exactly one
   test changes: `card_html::tests::escape_html_matches_bun_entities`, which
   hardcodes `&#39;`.
2. **Shared CSS is tokens plus reset.** The runtime-only `--vk-navbar-max-width`
   moves into the shared block (cards then carry an unused variable — harmless);
   layout and brand classes stay per family.
3. **The head takes its base and extras as arguments.** It never reads the
   environment, so the shared head cannot acquire a hard-coded root or a runtime
   global the cards do not have.
4. **Two marks, one owner.** Both artworks move as named constants sharing one
   gradient definition; unifying them into one mark is a design change, not part
   of this refactor.
5. **The decoder consolidation adopts the byte-accurate decoder.** Keeping the
   mojibake would mean writing the bug into the shared module, so this is the one
   behaviour change in the refactor: `%C3%A9` becomes `é` and gets a test. `+`
   means space only in `form_component`, which is what a form body needs; the
   query and path decoders keep `+` literal.
6. **The split is by role, not by line count.** `web/mod.rs` holds no raw `<html`
   template, no `MARK`, no CSS constant, and no JavaScript constant. A soft
   target is roughly 700 lines; the cap is not a gate and does not justify a
   `web/handlers/…` fan-out.

## Migration order (task boundaries)

Each step ships on its own and is behaviour-preserving, except the accent fix in
step 4. Steps 1–3 grow the shared module from real call sites in this order, so
step 2 does not guess at a `Head` shape before the tokens and mark are settled.

1. **Escaper, tokens, reset, marks.** `html::esc`, `CHROME_CSS`, `style_block`,
   `MARK_RIG`, `MARK_SLOPKIT`; both families call them and delete their copies.
   The card escaper test updates to `&#x27;`.
2. **Head and header.** `Head` + `document_head` + the header builder; `web.rs`'s
   `document_head`/`site_navbar` and `card_html.rs`'s `page`/`site_header` become
   thin wrappers over them.
3. **Split `web.rs`.** Move templates and page CSS into `web/page_*.rs`, the four
   scripts into `web/script_*.rs`, leaving router/handlers/middleware in
   `web/mod.rs`. No template or script text changes in this step.
4. **One decoder.** `url::percent_decode` + `form_component`; the four call sites
   move onto them; add the `%C3%A9` → `é` test. Independent of steps 1–3 and can
   go first if the reviewer prefers a small MR.

## Risks

- **The runtime tests are the characterization suite.** 60 tests in
  `web.rs::tests`; several assert CSS rule order
  (`session_page_height_is_viewport_true_with_a_fallback` requires the base
  `html, body` rule before the detail page's `html` override) and rendered
  entities (`&#x27;`). `style_block` must keep tokens → reset → page rules, and
  moving a template must not reorder its CSS.
- **Published cards are static objects, and publish skips the card rewrite.**
  `rig publish` leaves a tag's `card.json` and HTML alone when the remote
  `card.json` already carries the same `storePath`, so an already-published card
  keeps the old chrome until that artifact's store path changes. A brand edit is
  now one edit in the repo plus a republish of each artifact that must change
  appearance — say so in the task MRs, and do not let it look like the shared
  module failed.
- **`rig card serve` paths.** Its `percent_decode` feeds `safe_join`; the shared
  decoder must keep `%2F`-encoded and `..`-guarded paths behaving exactly as
  today (`resolve_file` tests).
- **The mark choice is visible.** Two named constants change no rendered bytes;
  unifying them does, and needs a human decision instead.
- **Token block placement.** The card CSS currently has no
  `--vk-navbar-max-width`; the runtime detail page's CSS depends on the token
  block arriving before `DETAIL_CSS`.

## Non-goals

- No redesign, no new page, no CSS cleanup or deduplication beyond the token
  block and the reset.
- No templating engine. The pages stay Rust `format!` strings and `&'static str`
  CSS; the point is one owner, not a dependency.
- Not `slopkit/ui` (a separate project): the runtime pages link to it, and its
  `vk-*` elements are unchanged here.
- No change to route shapes, handler behaviour, auth, or which page shows what.

## Acceptance criteria

- `rig_core::core::html::esc`, `CHROME_CSS`, `style_block`, the marks, and
  `document_head` are the only definitions; neither page family carries its own
  entity table, token block, mark SVG, or head skeleton.
- A test in each family renders a page and asserts that its chrome comes from the
  shared constants (the card test compares against `CHROME_CSS`, the runtime test
  against the same constant and the `Head` output), so an edit to one side
  without the other fails CI instead of drifting. Neither test restates the
  literal.
- `web/mod.rs` contains the router, middleware, and handlers only: no raw `<html`
  template string, no CSS constant, no mark, no embedded JavaScript. Templates
  live in `web/page_*.rs`, scripts in `web/script_*.rs`, and the old `web.rs` is
  gone.
- One percent decoder and one form-component helper exist in the tree; `rg "fn
  percent_decode|fn decode_component"` finds one definition of each concern, and
  a `%C3%A9` form value arrives as `é` with a test proving it.
- `cargo clippy --manifest-path … --all-targets -- -D warnings`, `cargo fmt
  --manifest-path … -- --check`, and `cargo test --manifest-path …` pass for both
  `rig-cli/Cargo.toml` and `runtime-rs/Cargo.toml` (the `test` job's loop), and
  the existing `web.rs` page/CSS tests pass unmodified.

## Proof

- The shared-chrome tests above, run in both manifests: they are the guard that
  survives the refactor, where a manual diff does not.
- Before/after capture: `rig card serve` writes `.rig/cards/<name>@<tag>/index.html`
  for a workspace; save the rendered files before step 1 and diff them after each
  step. Byte-identical apart from the documented `'` entity and the moved
  `--vk-navbar-max-width`.
- A local runtime's `/`, `/sessions/<name>`, `/agents/<name>` captured before and
  after step 3, diffed for whitespace only.
- `rg -n "84cc16|4d7c0f|fn esc\(|fn percent_decode|fn decode_component"
  --include=*.rs` shows one owner per concern.

## Open questions

- **Marks:** keep the two named marks (default, no visual change), or unify the
  runtime navbar and the card header on one artwork? Unification is a separate
  design change and would be its own task.
- **The `web.rs` split:** included here (default) or deferred to its own spec so
  this one is a pure chrome-sharing refactor?
- **Refresh for existing cards:** out of scope by default — is that acceptable,
  or does the epic need a way to rewrite published cards without rebuilding the
  artifact?
