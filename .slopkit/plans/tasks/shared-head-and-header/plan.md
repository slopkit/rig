---
title: Runtime and cards build their document head and header from one builder
status: "status::draft"
kind: task
parent: shared-page-chrome
spec: janitor-shared-ui-chrome
source_mr_iid: 63
split_from_mr_iid: 63
mr_iid: 66
---
# Runtime and cards build their document head and header from one builder

**Outcome:** a change to the head skeleton, the fonts, or a nav item happens once in `rig_core::core::html`, while the runtime head still carries its base, import map, and navbar slots and the card head still points at `https://ui.slopkit.dev/`.
**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md`, decision 3 and the second item of Migration order.

## Problem and evidence

Two head builders and two headers, same skeleton, different wiring.

`runtime-rs/crates/rig-runtime/src/web.rs:879` (`document_head`) reads `kit_base()` and emits `data-kit-base`, a `slopkit-ui-base` meta, a `globalThis.__SLOPKIT_UI_BASE__` script, a stylesheet href built from the base, and a three-entry `@slopkit/*` import map. `rig-cli/src/registry/card_html.rs:349` (`page`) hardcodes `https://ui.slopkit.dev/` and a one-entry map, with no base attribute and no global. Both then emit the same font preconnects and stylesheet links, in the same order.

`rg -n "<!DOCTYPE html>" --include=*.rs` finds exactly those two sites. The `/transcript` page is a prebuilt asset served from disk, so there is no third owner and no third caller to design for.

The base is not only wired differently, it is encoded three ways in the runtime head: HTML-escaped for the attribute and the meta, JSON-encoded for the script, and pasted raw into the import map:

```
<script type="importmap">{"imports":{"@slopkit/":"{base}", …
```

`kit_base_from` (l. 47) accepts any string that starts with `https://`, so a value such as `https://ui.example/"><meta …>` reaches that third slot unescaped. The two families' heads are also the only place where the escaped-vs-raw decision is made per call site rather than by the template.

The headers differ the same way: `site_navbar` (`web.rs:907`) is a `<vk-navbar sticky brand-href="/">` with a `brand-slot` span, a Sessions link, a Settings button, and a mobile-menu slot the session page fills with its tabs and Stop. `site_header` (`card_html.rs:356`) is a plain `<header class="site-header">` with `logo-mark`, `brand-text`, `logo-text`, `logo-tagline`, and an optional home link. Same content, two markups.

## In scope

- A `Head` value in the shared module holding title, base, page CSS, and import-map entries, plus one head builder. It reads no environment: the runtime passes `kit_base()`, cards pass `https://ui.slopkit.dev/`.
- The runtime's three kit hooks (`data-kit-base`, the `slopkit-ui-base` meta, the `__SLOPKIT_UI_BASE__` script) are a separate input from the base, so a card head can carry a base without them and the runtime head keeps all three.
- Import-map entry values are encoded by the builder rather than pasted, so a base containing a quote cannot close the JSON string.
- One header builder taking the brand text, tagline, mark, home href, current nav item, and the extra slots after the brand.
- The runtime's `document_head`/`site_navbar` and the cards' `page`/`site_header` become thin callers over them.
- The title is escaped inside the builder, so callers pass the raw name.

## Out of scope

- Any change to the rendered markup, element type, class names, or page layout. Both families must come out byte-identical to today, apart from whitespace.
- The base's escaping fix beyond the import map: the attribute and the script already encode correctly and stay as they are.
- `slopkit/ui` and its `vk-*` elements.
- The `web.rs` split, which comes next.
- `extra_head`. The spec lists it on `Head`, but no page in either family injects head markup today: the only head input is page CSS. A field nothing sets is a guess at task 3's needs, so it waits for its first caller.

## Risks and unknowns

- **A name could reach CSS or raw head markup.** `<style>` content and extra slots are not escaped, the title is built from session and agent names, and the base is interpolated into an attribute, a JS literal, and JSON. The builder escapes the title itself and keeps CSS and the slots as caller-built strings from our own templates. `a_stale_pipeline_error_is_escaped` (`web.rs:2709`) and `an_agent_that_closes_the_script_tag_is_escaped` (`web.rs:2746`) are the two tests that catch a builder that starts interpolating a name into either.
- **The escaping boundary can be crossed twice.** Both callers escape the title today (`document_head` and `page`), and after the move they must stop. A caller that keeps its own `esc` renders `&amp;#x27;` and the page still "works", so only a rendered-header check catches it: a session named with `'` and `<` must show one entity, not two.
- **The card head must not gain the runtime's three hooks.** `data-kit-base`, the meta, and the script come as a group from one value; emitting them wherever a base exists adds all three to every published card and breaks the byte-identical promise. The check is a card render asserting their absence. Fallback: the developer keeps the hooks behind one optional input rather than a flag beside the base.
- **The two headers are not the same markup.** If the builder normalises them, one family's markup changes and the epic's "layout unchanged" promise breaks. The builder carries per-family inputs (element, classes, brand text, mark, whether a tagline renders, whether the mark precedes a wrapper) rather than picking one shape. The check is the byte diff of a card and a session page; fallback is leaving the header builder with exactly the parameters the two call sites need, even if that reads less tidy.
- **`current` matches one page today, not a family.** `site_navbar("sessions", …)` emits `aria-current="page"` on the Sessions link; the session detail page passes `"session"`, which matches nothing and marks nothing. A builder that treats "any current item" as a marker adds an attribute to the session page. The check is the detail page's diff having no `aria-current`.
- **The import map's order is visible.** The three runtime entries are nested prefixes and the markup keeps them in that order. A `HashMap`, or a builder that sorts, reorders the head. The check is the head diff; take the entries as an ordered sequence.
- **The base reaches a JS string in two shapes.** HTML-escaping it in the attribute and JSON-encoding it in the script and the map is the only combination that survives a quote, and encoding the map entries must leave a normal base byte-identical (a JSON string of a plain URL is the same characters). The check is `document_head_carries_the_base` (`web.rs:2359`) plus a base containing a `"`.
- **The shared block is emitted by every page.** Error and agent pages add no page CSS of their own, so the builder keeps the token block and reset outside the per-page input, at the position task 1's `style_block` puts them.
- **The head ends at `</head>`.** The two bodies differ (`web.rs` puts `class="session-page"` on it; cards wrap the body in `page-shell` and add a module script). A builder that also emits `<body>` changes both.

## Dependencies

Blocked by the escaper, tokens, and marks task (MR !65). It lands `rig_core::core::html` with `esc`, `CHROME_CSS`, `style_block`, `MARK_RIG`, and `MARK_SLOPKIT`; none of that exists in this branch yet. This task then only adds the head and header builders to that module and rewires the callers.

Two things to read off !65 before starting: the mark constant names, and whether `html` is re-exported from `rig-cli/src/core/mod.rs`, which lists `rig_core::core` modules one by one, so cards cannot reach a module that is not on that list. This task uses the names it finds; it does not rename them.

Order flipped in the event: the `web.rs` split (!67) merged first, so `document_head` and `site_navbar` now live in `web/shell.rs` and this task maps the callers there instead of in `web.rs`. The split itself moved template text without changing it, so the head and header this task replaces are the same bytes as when the plan was written.

## Approach

A `Head` struct with named fields beats a positional builder: the runtime's four pages and the cards' two pages differ in exactly which fields they set, and the head has five inputs. The base is an argument, never a default and never an environment read, so the shared head cannot acquire a hardcoded root or a global the cards do not have.

The kit hooks are the one place the spec's `Head` field list is short: it names `base` alone, which would put `data-kit-base`, the meta, and the script on every card. Model the hooks as their own input — the value that also carries the runtime's decision to emit them — so the card's head passes a base and no hooks, and there is no state where a card claims to be a runtime page. Rejected: a plain boolean beside the base, which lets the two disagree; and leaving the hooks in the runtime caller, which puts the escaping of that value back at a call site.

Import-map entries come in as an ordered list of pairs, since the runtime's three entries and the cards' one are the same shape and the order is part of the markup. The builder JSON-encodes each key and value.

The header builder takes the shape from its caller rather than choosing one: element and classes, the mark, the brand text and an optional tagline, an optional home href that wraps the brand (cards link home, the runtime's navbar offers `brand-href`), the current nav item for `aria-current`, and the slots that follow the brand. The runtime's Sessions link and Settings button are slots, not builder knowledge, because cards have no nav. Rejected: one normalised header (changes one family's markup), and leaving both headers in place (a nav or tagline change still happens twice, which fails acceptance).

Escaping splits by origin: title, brand text, tagline, and home href are escaped inside the builder; page CSS, extra head markup nothing supplies yet, and the slots are inserted raw because they are built from our own templates, never from a request. The navbar slots are multi-line fragments (`nav_actions` in `web.rs:1466`), so the builder neither escapes nor re-indents them.

After the move, `document_head`, `site_navbar`, `page`, and `site_header` retain their signatures and become argument mapping. No page text moves: that is the next task.

## Acceptance criteria

- A change to the head skeleton — a font link, a preconnect, a meta tag, the stylesheet href pattern — shows on a runtime page and on a card rendered by `rig card serve`, with no edit in `web.rs` or `card_html.rs`.
- A change to the header — the Sessions link, the Settings button, the brand markup — shows wherever that element renders today in both families.
- A runtime page, error and agent pages included, still carries `data-kit-base`, the `slopkit-ui-base` meta, the `__SLOPKIT_UI_BASE__` script, and all three `@slopkit/*` import-map entries, derived from `kit_base()`; with `SLOPKIT_UI_BASE` unset that is the public default.
- A card and the repo home still carry the `https://ui.slopkit.dev/` base and their one-entry import map, and carry no `data-kit-base`, no `slopkit-ui-base` meta, and no `__SLOPKIT_UI_BASE__` script.
- A session or agent name containing `'`, `"`, `<`, or `</script>` appears escaped once in the title, and the page still loads.
- A `SLOPKIT_UI_BASE` containing `"` still yields an import map the browser parses, on a page that loads.
- The session page's tabs and Stop still render inside the navbar's mobile-menu slot, and the session detail page still marks no nav item as current.
- Rendered markup for both families is byte-identical to today apart from whitespace.

## Proof

- The shared-chrome test in each family now also asserts the head output against the shared builder, and a header assertion against the shared builder — quoting no literal of its own. Name the two tests and the pass counts in the execution block.
- A card render test asserting the absence of `data-kit-base`, the `slopkit-ui-base` meta, and the `__SLOPKIT_UI_BASE__` script, covering the fourth criterion in one place.
- A before/after diff of a card's `index.html` from `rig card serve` and of a local runtime's `/`, `/sessions/<name>`, `/agents/<name>`, and an error page: whitespace only.
- The two escaping tests named above, passing unmodified, plus a render with a name containing `'` and `<` showing one entity and a base containing a quote whose map still parses.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `--manifest-path rig-cli/Cargo.toml`, whole suites, with pass counts; `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` for both manifests.
- `rg -n "<!DOCTYPE html>|data-kit-base|__SLOPKIT_UI_BASE__" --glob '*.rs'` showing one emitting site each, the shared builder.

## Open decisions

None. Decision 3 fixes the base-as-argument shape; this plan adds the two readings the code forced — the runtime's three kit hooks travel as their own input, and `extra_head` waits for a caller — because a `Head` that emits the hooks on every base changes every published card.
