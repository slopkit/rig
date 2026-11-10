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

**Outcome:** an accented session name, env value, or prompt typed into a page is stored and read back as the characters the human typed, a malformed escape is decoded as far as it goes and left literal where it cannot be, no request dies on an escape whose next bytes are not ASCII, and cookies, query strings, form bodies, and `rig card serve` paths all decode through one helper in `rig_core::core::url`.
**Spec:** `.slopkit/specs/janitor-shared-ui-chrome/SPEC.md`, decision 5 and the decoder paragraph under Target structure.

## Problem and evidence

Four percent decoders, and the two that serve a page corrupt or crash on their input.

**The form decoder stores mojibake.** [`web.rs` l. 352](../../../../runtime-rs/crates/rig-runtime/src/web.rs#L352) walks the body byte by byte and formats each decoded byte with `byte as char`, so `%C3%A9` becomes two characters (`Ã©`) where the sender wrote one (`é`). Three handlers share it: the start form (`create_from_form`, l. 406), the prompt route (`prompt`, l. 498), and the settings form that accepts an API token (`set_token`, l. 585). So:

- a session started as `renée` is stored, and reads back, as `renÃ©e` — the redirect target, the session page, and `GET /v1/sessions/by-name/…` all show the broken string;
- an env value with an accent is written mangled into the session record (`record_json.env` in `rigdb.sqlite`) and handed to the harness mangled;
- a prompt posted with an accent is queued and delivered to the agent mangled;
- a token that reaches the page through the settings form is decoded by the same loop, so a token carrying a non-ASCII byte would be corrupted on the way in.

This is not a rendering bug. The wrong string is what gets persisted, so it survives a restart, shows in `sqlite3 … 'select name from sessions'`, and is what every later link and lookup is built from.

**Two of the copies panic on the same class of input.** The cookie copy ([`rig-runtime-core/src/web.rs` l. 37](../../../../runtime-rs/crates/rig-runtime-core/src/web.rs#L37)) slices `&raw[i + 1..i + 3]` on a `&str`; the form copy slices `&part[..2]` and `&part[2..]` on the same kind of `&str`. An escape followed by a multibyte character (`%aé`) puts the index inside a character, so the slice panics instead of decoding. The cookie path is the reachable one: `read_cookie` runs from `token_state` ([l. 155](../../../../runtime-rs/crates/rig-runtime/src/web.rs#L155)) on every page route, before any credential is checked, so a single `Cookie: rig-runtime-token=%aé` from anyone who can reach the port kills the request. `rig` builds with `panic = "abort"` in its release profile, so in the CLI a panic on decoded bytes is a dead process rather than a failed request.

**Two more copies of the same loop.** [`webhooks.rs` l. 283](../../../../runtime-rs/crates/rig-runtime/src/webhooks.rs#L283) already calls `percent_encoding` for the request query, with no `+` handling. [`card.rs` l. 324](../../../../rig-cli/src/cli/commands/card.rs#L324) is a second byte-accurate copy with its own hex table ([l. 342](../../../../rig-cli/src/cli/commands/card.rs#L342)), and its output is what `resolve_file` hands to `safe_join`. `rig_core::core::url` owns `encode_path_segment` ([l. 21](../../../../runtime-rs/crates/rig-core/src/core/url.rs#L21)) and no decoder at all, so the fifth caller writes a fifth copy.

## In scope

- `rig_core::core::url` gains a percent decoder and a form-component decoder. Byte-accurate, UTF-8 decoded lossily, a malformed or truncated escape left as written, and no input that panics — including `%aé`, a lone trailing `%`, and `%FF`.
- The four call sites use them: cookie header values, the request query, the form bodies, `rig card serve` request paths.
- `+` means space in the form component only, and only where it arrives unescaped: `%2B` stays a literal `+` in every path. Query values and card filenames keep a literal `+`.
- The form body keeps splitting into pairs before it decodes, so a posted value holding a raw `=` (`env=DATA=a=b`) and one holding an encoded separator stay one value.
- `rig card serve` keeps decoding before it splits, so `%2F` and `%2e%2e%2f` are separators and `..` is visible by the time `safe_join` sees it.
- The two hand-written loops and the private hex table go.

## Out of scope

- The encoding half. `rig-runtime-core`'s `percent_encode` keeps its own literal set, so folding it into `encode_path_segment` would change emitted cookies.
- `json_for_script`, `esc`, and the HTML work. That is the chrome task.
- Route shapes, form field names, and which page shows what.
- Query strings read through axum's `Query` extractor (the summary page's `archived`) stay with `serde_urlencoded`, and the `login` ticket the redeem middleware reads out of the query is opaque and never escaped. Neither is a hand-written loop.
- No migration and no rename of names or env already stored mangled; a session created before this lands keeps the string it has.
- No new validation of session names. Non-ASCII and slash-bearing names are accepted today and stay accepted.

## Risks and unknowns

- **Decode order is what keeps card serving safe.** Today `%2F` is already a separator and `%2e%2e%2f` already becomes `..` before `safe_join` refuses it. A helper that decodes twice, or a `safe_join` that starts receiving the raw target, reopens traversal for `%2e%2e%2f`. The check is the existing `resolve_file_applies_ts_path_mapping` cases plus an encoded-separator input, quoted in the MR. Fallback: change only the helper's body and leave `resolve_file` where it is.
- **`+` in the wrong place fails silently.** A query value or a card filename sent through the form helper turns a literal `+` into a space; a form helper that decodes before it replaces turns `%2B` into a space. The checks are a query value and a card filename containing `+` read back intact, and a posted `a%2Bb` reading `a+b` while `a+b` reads `a b`. Fallback: two helpers, never one helper with a flag.
- **Splitting after decoding loses the rest of a value.** `env=DATA=a=b` must stay one env entry with value `DATA=a=b`, which is what the pair split gives today and what an existing `parse_env_block` test asserts. A decoder that decodes the whole body before splitting at `=` truncates it. Fallback: keep the pair split and send each side through the form component.
- **The cookie path runs on every page request.** It is hot and allocates either way. Decode once per request; a second decode to read one cookie is the regression to avoid. No test would catch it — it shows as extra `%` handling in review.
- **`rig card serve` is network-reachable and unauthenticated.** Its release build aborts on panic, so the replacement must stay byte-based rather than slice a `&str` at a byte offset. The check is the helper's own cases (`%aé`, lone `%`, `%FF`) plus every `resolve_file` case still answering.

## Dependencies

None. This is the only behaviour change in the epic and it goes first: it touches `rig-core` and four call sites, none of which the chrome tasks rewrite. Nothing has to land before it.

## Approach

Both helpers live in `rig_core::core::url` beside `encode_path_segment`, because both crates already depend on `rig-core` and neither should keep a private copy. `rig-core` gains `percent-encoding` as a direct dependency; it is already in both lockfiles through `url`, so the lock diff is one workspace package's dependency list and no version moves.

The decode works on bytes end to end — assemble a `Vec<u8>`, then decode it lossily — because the panic this task removes came from slicing a `&str` at a byte offset. The form component replaces `+` with a space first and then decodes, in that order: the reverse would turn an encoded `%2B` into a space.

One named helper per input shape, no flag parameter. The cookie, the query, and the card path call the plain decoder. The form route keeps its pair split and sends each side through the form component, which is the only place the `+` rule can apply without reaching a query or a filename.

**Supersedes one epic row:** the epic's library table names `form_urlencoded` for form bodies. The spec fixes `form_component(&str)` as the target, and once that helper exists, parsing the whole body again with `form_urlencoded` would be a second mechanism for one route — so the pair split stays and no crate beyond `percent-encoding` is added. What the epic wanted from the library, the `+` rule in one place instead of four, still holds. Confirmed with the human before implementation.

Rejected: one helper with a `plus_is_space` argument. Two names make the call sites read correctly and keep the query and filename paths from being one boolean away from breaking.

Leave `percent_encode` in `rig-runtime-core` alone; the encoding half is out of scope in the epic.

## Acceptance criteria

- A start form posted with `name=ren%C3%A9e` creates a session whose name reads `renée` — on the redirect target, on the session page, and from `GET /v1/sessions/by-name/ren%C3%A9e`.
- An env value posted with an accent is the string the session record holds and the value the harness receives.
- A prompt posted with an accent is queued with the characters typed.
- A page request whose cookie carries `%aé` is answered like any other unauthenticated visit — the page renders and the token is treated as invalid — instead of the request dying. This holds with no credential at all in the request.
- A query value or a card filename containing a literal `+` keeps the `+`. A posted form value `a+b` becomes `a b`, and `a%2Bb` stays `a+b`.
- A posted env block with a raw `=` in a value (`env=DATA=a=b`) still yields one variable whose value is `DATA=a=b`.
- `rig card serve` answers 404 for a path that resolves outside the cards directory, including one written with `..`, `%2F`, or `%2e%2e%2f`, and still resolves a path whose separators are `%2f`-encoded.
- Exactly one function in the tree decodes percent escapes and exactly one applies `+`-means-space; no crate keeps a hand-written loop or a hex table.

## Proof

- The `rig_core::core::url` module tests, quoting the returned strings: `%C3%A9` → `é`, `%zz` → `%zz` (literal), `%aé` and a lone trailing `%` and `%FF` → no panic, with the lossy output quoted, `%2B` → `+`, and the bare `+` giving `+` from the plain decoder and a space from the form component.
- A live start form against a local runtime. The page route authenticates by cookie, so mint one first: `POST /v1/login-tickets` with the administrative bearer (answers `{"token": …}`), redeem it with `curl -c jar 'http://127.0.0.1:<port>/?login=<token>'`, then `curl -b jar -X POST --data 'agent=<any>&name=ren%C3%A9e' http://127.0.0.1:<port>/sessions -i`, and read the name back with `GET /v1/sessions/by-name/ren%C3%A9e`. Quote the `name` field. No image needs pulling for this: the record is written before the create runs, so the name is readable even though the session then fails. Against the pre-change binary the same two commands give `renÃ©e`; quote both.
- The env half from the record the runtime wrote: `sqlite3 "$RIG_DATA_DIR/rigdb.sqlite" "select record_json from sessions where name='renée'" | jq .env`, quoting the accented value.
- The malformed-cookie request: `curl -i -H 'Cookie: rig-runtime-token=%aé' http://127.0.0.1:<port>/` answering a 200 page, and the same request against the pre-change binary with the panic line from the runtime log or curl's empty reply.
- The `resolve_file` cases in `card_html`/`card` tests, quoted: the existing `%40` and `../secret` ones, plus `%2f`-encoded separators resolving and `%2e%2e%2f` answering `None`.
- `cargo test --manifest-path runtime-rs/Cargo.toml` and `cargo test --manifest-path rig-cli/Cargo.toml`, whole suites, with pass counts, plus `cargo clippy --manifest-path … --all-targets -- -D warnings` for both — an orphaned `hex_value` fails there.
- The two lockfile diffs: `percent-encoding` and `form_urlencoded` stay at their current versions, no `[[package]]` block changes, and the only edit is `rig-core`'s dependency list gaining `percent-encoding`.

## Open decisions

- One question for the human: does the epic's `form_urlencoded` row survive, or does the per-component helper supersede it? Recommendation is to supersede it — only `percent-encoding` is added, the form route keeps its pair split, and the `+` rule still lives in one place. If the human prefers the library parse, the body goes through `form_urlencoded::parse` and the plan's proof for `%2B` and `DATA=a=b` is the same.
