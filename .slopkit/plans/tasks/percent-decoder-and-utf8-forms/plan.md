---
title: One percent decoder, and form bodies decode UTF-8
status: "status::draft"
kind: task
parent: shared-page-chrome
spec: janitor-shared-ui-chrome
source_mr_iid: 63
split_from_mr_iid: 63
mr_iid: 64
---
# One percent decoder, and form bodies decode UTF-8

**Outcome:** an accented session name or env value typed into the start form is stored as the characters the human typed, a malformed escape is decoded as far as it goes and left literal where it cannot be, and cookies, query strings, form bodies, and `rig card serve` paths all decode through one helper in `rig_core::core::url`.
**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md`, decision 5 and the decoder paragraph under Target structure.

## Problem and evidence

Four decoders, and the one that answers the start form corrupts UTF-8.

`runtime-rs/crates/rig-runtime/src/web.rs:352` decodes each byte with `byte as char`, so `%C3%A9` arrives as `Ã©`: two bytes become two characters instead of one `é`. `create_from_form` (l. 406) feeds it the posted body, so a session named `renée` is stored as `renÃ©e` and reads that way on every page and through `GET /v1/sessions/by-name/…`. Env values travel the same path, so an accented value is stored mangled too.

The cookie copy at `runtime-rs/crates/rig-runtime-core/src/web.rs:37` slices `&raw[i + 1..i + 3]` on a `&str`. An escape whose next bytes are not ASCII (`%aé`) lands on a non-char-boundary and panics instead of decoding.

The other two are the same loop again: `runtime-rs/crates/rig-runtime/src/webhooks.rs:283` for the request query (via `percent_encoding`, with no `+` handling) and `rig-cli/src/cli/commands/card.rs:324` for card paths, with its own hex table. `rig_core::core::url` owns `encode_path_segment` (`runtime-rs/crates/rig-core/src/core/url.rs:21`) and no decoder at all.

Both libraries are already in both lockfiles (`percent-encoding` 2.3.2, `form_urlencoded` 1.2.2), so consolidating adds no crate to either tree.

## In scope

- `rig_core::core::url` gains a percent decoder and a form-component decoder. Byte-accurate, UTF-8 decoded lossily, a malformed or truncated escape left as written.
- The four call sites use them: cookie header values, the request query, the start form body, `rig card serve` request paths.
- `+` means space for the form body only. Query values and card filenames keep a literal `+`.
- `rig card serve` keeps decoding before it splits, so `%2F` and `%2e%2e%2f` are separators and `..` is visible by the time `safe_join` sees it.

## Out of scope

- The encoding half. `rig-runtime-core`'s `percent_encode` keeps its own literal set, so folding it into `encode_path_segment` would change emitted cookies.
- `json_for_script`, `esc`, and the HTML work. That is the chrome task.
- Route shapes, form field names, and which page shows what.

## Risks and unknowns

- **Decode order is what keeps card serving safe.** `resolve_file` (`rig-cli/src/cli/commands/card.rs:297`) decodes, then calls `safe_join` (l. 310). A helper that decodes twice, or a `safe_join` that starts receiving the raw request path, reopens traversal for `%2e%2e%2f`. The existing `resolve_file` cases plus one encoded-separator input are the check. Fallback: change only the helper's body and leave the call site where it is.
- **`+` in the wrong place fails silently.** A query value passed through the form helper turns a literal `+` into a space. The check is a query value and a card filename each containing `+`, read back with the `+` intact. Fallback: two helpers rather than one with a flag.
- **`form_params` splits on `&` and `=` before decoding.** A posted value containing an encoded `=` or `&` is currently a literal and would become a separator under a library parser. The check is a value containing `%3D` staying one value. Fallback: keep the pair split and decode each side through the form helper.
- **The cookie path runs on every request.** It is hot and allocates either way. Do not add a second decode to read one cookie.

## Dependencies

None. This ships first: it is the only behaviour change in the epic and it touches none of the files the chrome tasks rewrite.

## Approach

Put both helpers in `rig_core::core::url` beside `encode_path_segment`, since both crates already depend on `rig-core` and neither should grow a fourth copy. `percent-encoding` for the byte decode, `form_urlencoded` for the form body where `+` means space. Leave the decode-before-split order in the card path alone.

## Acceptance criteria

- A start form posted with `name=ren%C3%A9e` creates a session whose name reads `renée`, on the redirect target, on the session page, and in `GET /v1/sessions/by-name/renée`.
- An env value submitted with an accent reaches the session env as the characters typed.
- A cookie header value carrying `%aé` yields a page instead of a panic.
- A query value or card filename containing a literal `+` keeps the `+`. A form value containing `+` becomes a space.
- `rig card serve` still answers 404 for `..`, `%2F`-encoded, and `%2e%2e%2f`-encoded paths that resolve outside the cards directory.
- One percent decoder and one form-component helper exist in the tree, and no crate keeps a hand-written hex loop.

## Proof

- The module's tests for `%C3%A9` (`é`), `%zz` (literal `%zz`), `%aé` (no panic), and a bare `+` (literal in the plain helper, space in the form helper), quoting the returned strings.
- One live `POST /sessions` with `name=ren%C3%A9e` against a local runtime, quoting the `name` field from `GET /v1/sessions/by-name/…`. Before the change that field reads `renÃ©e`.
- The `resolve_file` cases quoted, including the encoded-separator input.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `cargo test --manifest-path rig-cli/Cargo.toml`, whole suites, with pass counts.
- The two lockfile diffs: `percent-encoding` and `form_urlencoded` stay at their current versions and no other crate moves.

## Open decisions

None. Decision 5 fixes byte-accurate decoding and `+`-means-space only in forms.
