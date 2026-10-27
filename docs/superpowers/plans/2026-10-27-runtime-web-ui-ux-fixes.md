# Runtime Web UI Fixes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop the runtime web UI from losing user input, make failed and stuck sessions actionable, fix the broken avatars and light chat, and close the script-injection hole.

**Architecture:** All page markup, CSS, handlers, and inline scripts live in `runtime-rs/crates/rig-runtime/src/web.rs`. The plan changes that file and its tests plus `runtime-rs/crates/rig-runtime/src/main.rs` integration tests. No HTTP or ACP contract changes, so no version bump is needed; CI does one for any default-branch code push.

**Tech Stack:** Rust, axum, server-rendered HTML/CSS/JS, `cargo test`, `agent-browser` for manual checks.

**Spec:** `docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md`

## Global Constraints

- Commit each task directly to `main` (the repo's default branch). No feature branch, no PR.
- Do not change the `/v1` HTTP routes, request bodies, or ACP wire format.
- Keep the pages dependency-free: no bundler, no new npm package, no framework.
- All new helper functions and CSS rules need a test in `web.rs` unless the rule is a pure color tweak.
- Commands run from the repo root:
  - Test: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`
  - Build: `SECRETSPEC_REASON="build runtime for UI check" devenv shell -- cargo build --manifest-path runtime-rs/Cargo.toml -p rig-runtime`
- Manual checks use Chromium at 1280x900 and 390x844, and a second pass at 320x568.
- TDD: write the failing test, watch it fail, implement, watch it pass, commit.

---

## File Structure

- `runtime-rs/crates/rig-runtime/src/web.rs`: render functions, handlers, CSS, inline scripts, unit tests.
- `runtime-rs/crates/rig-runtime/src/main.rs`: integration tests for form posts and page status codes.
- `docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md`: the issue inventory this plan implements.
- `docs/superpowers/plans/2026-10-27-runtime-web-ui-ux-fixes.md`: this file.

No new modules. `web.rs` is 2k lines today; splitting it is a separate refactor and would make this diff hard to review.

---

## Batch 1: data loss and injection

Fixes UI-1, UI-2, and UI-6. These land first because they either destroy work or run code.

### Task 1: replace the auto-reload with a scoped poll

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`document_head`, `render_summary_page`, `render_detail_page`, `page_scripts`, `PROCESS_SCRIPT`, `SUMMARY_REFRESH_SCRIPT`, tests)

**Interfaces:**
- Produces: `document_head(title: &str, extra_css: &str) -> String` (the `refresh: bool` parameter is gone).
- Produces: `const SUMMARY_REFRESH_SCRIPT: &str` with `refreshSessions()` and a 5 s interval.
- Produces: `#session-list` and `#stats-row` ids on the summary page.
- Produces: `PROCESS_SCRIPT` replacement key `__STATUS__`.

- [ ] **Step 1: Write the failing tests**

Add to `mod tests` in `web.rs`:

```rust
#[test]
fn the_summary_page_does_not_reload_itself() {
    let page = render_summary_page(&[], "valid", &[], false);
    assert!(
        !page.contains("http-equiv=\"refresh\""),
        "a full reload wipes the start form"
    );
    assert!(page.contains("id=\"session-list\""));
    assert!(page.contains("id=\"stats-row\""));
    assert!(page.contains("refreshSessions"));
    assert!(page.contains("REFRESH_MS = 5000"));
}

#[test]
fn a_creating_session_page_does_not_reload_itself() {
    let mut view = session_detail_fixture();
    view.status = "creating".to_string();
    let page = render_detail_page(&view, "valid");
    assert!(!page.contains("http-equiv=\"refresh\""));
    assert!(page.contains("location.reload"));
    assert!(page.contains("initialStatus"));
}
```

Update the existing `document_head_carries_the_base` test call from
`document_head("t", false, "")` to `document_head("t", "")`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime the_summary_page_does_not_reload_itself a_creating_session_page_does_not_reload_itself`

Expected: FAIL, `http-equiv="refresh"` is present and the ids and script are absent.

- [ ] **Step 3: Remove the refresh meta**

Change `document_head`:

```rust
fn document_head(title: &str, extra_css: &str) -> String {
    let base = kit_base();
    let base_attr = esc(&base);
    let base_js = serde_json::to_string(&base).unwrap_or_else(|_| "\"/\"".to_string());
    format!(
        r##"<!DOCTYPE html>
<html lang="en" data-vk-theme="dark" data-kit-base="{base_attr}">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="slopkit-ui-base" content="{base_attr}" />
  <title>{title}</title>
  ...
```
Delete the `refresh_meta` variable, the `{refresh_meta}` line, and the `refresh` parameter. Update both callers:

```rust
head = document_head("SlopKit Rig runtime", ""),
...
head = document_head(&format!("{} — SlopKit Rig", view.name), DETAIL_CSS),
```

- [ ] **Step 4: Add the ids and the poll script**

In `render_summary_page`, wrap the list and add the stats id:

```rust
let list = format!(r#"<div id="session-list">{body}</div>"#);
...
<div class="stats-row" id="stats-row">
  <vk-stat title="Agents" value="{count}" variant="outlined"></vk-stat>
  <vk-stat title="Version" value="{version}" variant="outlined"></vk-stat>
</div>
...
{list}
```

Keep the `Agents` label in this task; Batch 3 renames it.

Add the script next to the other constants:

```rust
const SUMMARY_REFRESH_SCRIPT: &str = r##"
    const REFRESH_MS = 5000;
    let refreshing = false;
    async function refreshSessions() {
      if (refreshing || document.hidden) return;
      refreshing = true;
      try {
        const res = await fetch(location.href, {
          headers: { Accept: "text/html" },
          cache: "no-store",
        });
        if (!res.ok) return;
        const next = new DOMParser().parseFromString(await res.text(), "text/html");
        for (const id of ["stats-row", "session-list"]) {
          const incoming = next.getElementById(id);
          const current = document.getElementById(id);
          if (incoming && current && incoming.innerHTML !== current.innerHTML) {
            current.innerHTML = incoming.innerHTML;
          }
        }
      } catch {} finally {
        refreshing = false;
      }
    }
    setInterval(refreshSessions, REFRESH_MS);
"##;
```

Use it in `render_summary_page`:

```rust
scripts = page_scripts(&format!("{}{}", start_agent_script(), SUMMARY_REFRESH_SCRIPT)),
```

- [ ] **Step 5: Reload once when a creating session fails**

In `PROCESS_SCRIPT`, replace the status poll block:

```js
    const statusChip = document.getElementById("session-status-chip");
    const sessionId = __SESSION_ID__;
    const initialStatus = __STATUS__;
    let lastStatus = initialStatus;
    if (__VALID__ && statusChip && sessionId) {
      const paintStatus = (status) => {
        if (!status) return;
        statusChip.textContent = status;
        if (lastStatus === "creating" && status === "failed") {
          location.reload();
          return;
        }
        lastStatus = status;
      };
      const pollStatus = async () => {
        try {
          const res = await fetch("/v1/sessions/" + encodeURIComponent(sessionId), { headers: { Accept: "application/json" } });
          if (!res.ok) return;
          const data = await res.json();
          paintStatus(data && data.status);
        } catch {}
      };
      pollStatus();
      setInterval(pollStatus, 5000);
    }
    connect();
```

Add the `__STATUS__` replacement in `process_script`:

```rust
PROCESS_SCRIPT
    .replace("__CATEGORIES__", &categories)
    .replace("__LOGS_WS__", &ws)
    .replace("__SESSION_ID__", &session_id)
    .replace("__STATUS__", &serde_json::to_string(&view.status).unwrap_or_else(|_| "\"\"".into()))
    ...
```

- [ ] **Step 6: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md docs/superpowers/plans/2026-10-27-runtime-web-ui-ux-fixes.md
git commit -m "fix(runtime-ui): poll the session list instead of reloading the page"
```

### Task 2: escape inline script data

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`chat_script`, `process_script`, tests)

**Interfaces:**
- Produces: `json_for_script(value: &str) -> String`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn an_agent_that_closes_the_script_tag_is_escaped() {
    let mut view = session_detail_fixture();
    view.agent = "echo</script><script>window.__pwned=1</script>".to_string();
    let page = render_detail_page(&view, "valid");
    assert!(
        !page.contains("</script><script>window.__pwned"),
        "the agent string closed the chat script block"
    );
    assert!(page.contains("\\u003c/script"));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime an_agent_that_closes_the_script_tag_is_escaped`

Expected: FAIL, the injected script is in the page.

- [ ] **Step 3: Add the helper and use it**

```rust
/// JSON for an inline `<script>` body. `serde_json` escapes quotes but not
/// `<`, so an agent ending in `</script>` would close the block.
fn json_for_script(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c")
}
```

In `chat_script`:

```rust
let session_id = json_for_script(&view.id);
let agent = json_for_script(&view.agent);
```

In `process_script`:

```rust
let ws = json_for_script(&view.logs_ws_path);
let session_id = json_for_script(&view.id);
```

- [ ] **Step 4: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): escape agent data embedded in inline scripts"
```

---

## Batch 2: start form

Fixes UI-3, UI-9, UI-11, and UI-16. After this batch the start form cannot submit an empty agent, explains the missing token, and the picked agent is readable.

### Task 3: keep a typed agent ref and block an empty submit

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`start_form`, `START_AGENT_SCRIPT`, `CSS`, tests)

**Interfaces:**
- Consumes: `paintAgent(image)`, `commitTyped(raw)` from `START_AGENT_SCRIPT`.
- Produces: `#start-agent-error` with `role="alert"` and `hidden` toggled by `showAgentError(message)`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_start_form_commits_a_typed_agent_on_submit() {
    let page = start_form("valid", &[start_agent_fixture("echo", "latest", true)]);
    assert!(page.contains("id=\"start-agent-error\""));
    assert!(page.contains("Pick an agent before starting."));
    assert!(
        !page.contains("typed && agentCombo?.hasAttribute(\"open\")"),
        "the old guard ignores a value typed before the click closed the list"
    );
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime the_start_form_commits_a_typed_agent_on_submit`

Expected: FAIL.

- [ ] **Step 3: Add the error element and CSS**

Inside `.agent-field`, after `.agent-picker`:

```html
<p class="start-error" id="start-agent-error" role="alert" hidden></p>
```

Add CSS:

```css
.start-error { margin: 0.15rem 0 0; font-size: 0.8rem; color: #fca5a5; }
.start-error[hidden] { display: none; }
```

- [ ] **Step 4: Rewrite the submit handler**

In `START_AGENT_SCRIPT`, add near the top:

```js
    const agentError = document.getElementById("start-agent-error");
    function showAgentError(message) {
      if (!agentError) return;
      agentError.textContent = message || "";
      agentError.hidden = !message;
    }
```

Clear the error when an agent lands:

```js
    function paintAgent(image) {
      if (!agentField) return;
      agentField.value = image || "";
      paintEnv(image);
      if (image) showAgentError("");
      ...
```

Replace the submit listener:

```js
    document.querySelector(".start-form")?.addEventListener("submit", (event) => {
      if (!agentField?.value) {
        const typed = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim();
        if (typed) commitTyped(typed);
      }
      if (!agentField?.value) {
        event.preventDefault();
        showAgentError("Pick an agent before starting.");
        agentCombo?.focus();
      }
    });
```

- [ ] **Step 5: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): keep a typed agent ref when the start form submits"
```

### Task 4: explain a missing token in the start form

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`start_form`, `CSS`, tests)

**Interfaces:**
- Produces: a `data-open-settings` button inside the form. The existing `page_scripts` listener binds it.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_start_form_points_to_settings_without_a_token() {
    let missing = start_form("missing", &[]);
    assert!(missing.contains("Set an API token in"));
    assert!(missing.contains("data-open-settings"));
    let valid = start_form("valid", &[]);
    assert!(!valid.contains("Set an API token in"));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime the_start_form_points_to_settings_without_a_token`

Expected: FAIL.

- [ ] **Step 3: Render the hint**

In `start_form`, build the hint and insert it after the `<h2>`:

```rust
let hint = if token_state == "valid" {
    String::new()
} else {
    r#"<p class="start-hint">Set an API token in <button type="button" class="link-btn" data-open-settings>Settings</button> to start a session.</p>"#.to_string()
};
```

```html
<form class="start-form" method="post" action="/sessions">
  <h2>Start a session</h2>
  {hint}
  <div class="start-fields">
```

Add `hint = hint,` to the argument list at the end of the `format!` call.

Add CSS:

```css
.start-hint { margin: 0; font-size: 0.85rem; color: var(--text-muted); }
.link-btn { appearance: none; background: none; border: 0; padding: 0; font: inherit; color: var(--rig-primary); text-decoration: underline; cursor: pointer; }
```

- [ ] **Step 4: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): explain how to set the token when the form is disabled"
```

### Task 5: label the combobox and stop the double text

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`start_form`, `CSS`, tests)

**Interfaces:**
- Consumes: `vk-combobox` `label` attribute.
- Produces: a `::part(input)` rule keyed on the visible face.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_agent_combobox_is_labelled_and_the_face_hides_input_text() {
    let page = start_form("valid", &[start_agent_fixture("echo", "latest", true)]);
    assert!(page.contains("label=\"Agent\""));
    assert!(!page.contains("for=\"start-agent-combo\""));
    assert!(page.contains(
        ".agent-picker:has(.agent-picker-face:not(.is-empty)) vk-combobox:not([open])::part(input)"
    ));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime the_agent_combobox_is_labelled_and_the_face_hides_input_text`

Expected: FAIL.

- [ ] **Step 3: Move the label into the component**

Delete `<label for="start-agent-combo">Agent</label>` and add the attribute:

```html
<div class="agent-picker">
  <input type="hidden" id="start-agent" name="agent" required{disabled} />
  <vk-combobox
    id="start-agent-combo"
    label="Agent"
    placeholder="Filter or paste an image"
    options='{options}'
    {disabled_trim}
  ></vk-combobox>
```

Add CSS:

```css
.agent-picker:has(.agent-picker-face:not(.is-empty)) vk-combobox:not([open])::part(input) {
  color: transparent;
  caret-color: transparent;
}
```

The face already hides itself while the dropdown is open
(`vk-combobox[open] ~ .agent-picker-face`), so the search text stays visible.

- [ ] **Step 4: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): label the agent picker and hide the duplicated face text"
```

---

## Batch 3: session list, actions, and errors

Fixes UI-4, UI-5, UI-12, UI-13, UI-14, and UI-17.

### Task 6: list failed sessions with their error

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`summary`, `listed`, `SessionSummaryView`, `summary_view`, `session_row`, `CSS`, tests)

**Interfaces:**
- Produces: `fn listed(status: SessionStatus, show_archived: bool) -> bool`.
- Produces: `SessionSummaryView.error: Option<String>`.

- [ ] **Step 1: Write the failing tests**

Add a shared fixture helper in `mod tests` so later tasks reuse it:

```rust
fn summary_fixture(name: &str, status: &str) -> SessionSummaryView {
    SessionSummaryView {
        name: name.to_string(),
        status: status.to_string(),
        progress: None,
        error: None,
        avatar_src: "/avatars/echo.svg".to_string(),
        image_html: "echo".to_string(),
        uptime: "1m".to_string(),
        home: "0 B".to_string(),
        root: "0 B".to_string(),
        memory: "—".to_string(),
        can_stop: matches!(status, "running" | "idle" | "creating"),
        stop_enabled: true,
    }
}

#[test]
fn failed_sessions_are_listed_and_carry_their_error() {
    let mut view = summary_fixture("echo-broken", "failed");
    view.error = Some("could not pull operator@latest: GET 404".to_string());
    let page = render_summary_page(&[view], "valid", &[], false);
    assert!(page.contains("echo-broken"));
    assert!(page.contains("could not pull operator@latest"));
}

#[test]
fn stopped_sessions_stay_hidden() {
    assert!(!listed(SessionStatus::Stopped, true));
    assert!(!listed(SessionStatus::Recycled, true));
    assert!(listed(SessionStatus::Failed, false));
    assert!(!listed(SessionStatus::Archived, false));
    assert!(listed(SessionStatus::Archived, true));
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime failed_sessions_are_listed_and_carry_their_error stopped_sessions_stay_hidden`

Expected: FAIL.

- [ ] **Step 3: Add the filter and the error field**

```rust
fn listed(status: SessionStatus, show_archived: bool) -> bool {
    match status {
        SessionStatus::Running
        | SessionStatus::Idle
        | SessionStatus::Creating
        | SessionStatus::Failed => true,
        SessionStatus::Archived => show_archived,
        _ => false,
    }
}
```

Use it in `summary`:

```rust
.filter(|s| listed(s.status, show_archived))
```

Add `error: Option<String>` to `SessionSummaryView`, set it in `summary_view`
from `session.error.clone()`, and render it after `.catalog-meta`:

```rust
let error = session
    .error
    .as_ref()
    .filter(|error| !error.trim().is_empty())
    .map(|error| {
        format!(
            "<p class=\"session-error-inline\" title=\"{}\">{}</p>",
            esc(error),
            esc(error)
        )
    })
    .unwrap_or_default();
```

```html
<p class="catalog-meta">…</p>
{error}
```

CSS:

```css
.session-error-inline { margin: 0.45rem 0 0; font-size: 0.8rem; color: #fca5a5; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; word-break: break-word; }
```

The fixture keeps the default chip class. Task 12 adds the failed and archived
variants, and its test asserts the class on this same page.

- [ ] **Step 4: Rename the stat and update the lede**

```html
<vk-stat title="Sessions" value="{count}" variant="outlined"></vk-stat>
```

```html
<p class="hero-lede">Creating, running, idle, and failed sessions on this runtime.</p>
```

- [ ] **Step 5: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): list failed sessions and show why they failed"
```

### Task 7: stop creating sessions and add Stop to the session page

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`summary_view`, `SessionDetailView`, `detail_view`, `render_detail_page`, `stop_form`, `page_scripts`, tests)

**Interfaces:**
- Produces: `fn stop_form(name: &str) -> String` (no `SessionSummaryView` argument).
- Produces: `SessionDetailView.can_stop: bool`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_creating_session_can_be_stopped() {
    let mut view = summary_fixture("echo-stuck", "creating");
    view.progress = Some("pulling image".to_string());
    let page = render_summary_page(&[view], "valid", &[], false);
    assert!(page.contains("action=\"/sessions/echo-stuck/stop\""));
    assert!(page.contains("Stop this session?"));
}

#[test]
fn the_session_page_has_a_stop_action() {
    let mut view = session_detail_fixture();
    view.can_stop = true;
    let page = render_detail_page(&view, "valid");
    assert!(page.contains("class=\"stop-form\""));
    assert!(page.contains("Stop this session?"));
}

#[test]
fn a_failed_session_has_no_stop_action() {
    let mut view = session_detail_fixture();
    view.status = "failed".to_string();
    view.can_stop = false;
    let page = render_detail_page(&view, "valid");
    assert!(!page.contains("class=\"stop-form\""));
}
```

Add `can_stop` to `session_detail_fixture` as `false`, and set `can_stop` in
`detail_view`:

```rust
can_stop: matches!(
    session.status,
    SessionStatus::Running | SessionStatus::Idle | SessionStatus::Creating
),
```

and in `summary_view`:

```rust
can_stop: matches!(
    session.status,
    SessionStatus::Running | SessionStatus::Idle | SessionStatus::Creating
),
```

`stop_enabled` was always `true`. Remove it from `SessionSummaryView`,
`summary_view`, `summary_fixture`, and the stop form while you are here.

- [ ] **Step 2: Run them to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime a_creating_session_can_be_stopped the_session_page_has_a_stop_action a_failed_session_has_no_stop_action`

Expected: FAIL.

- [ ] **Step 3: Refactor `stop_form` and render it on the detail page**

```rust
fn stop_form(name: &str) -> String {
    format!(
        r##"<form class="stop-form" method="post" action="/sessions/{name}/stop">
      <button type="submit" class="stop-btn">Stop</button>
    </form>"##,
        name = rig_core::core::url::encode_path_segment(name),
    )
}
```

Update `session_row` to call `stop_form(&session.name)`.

In `render_detail_page`, after the tabs:

```rust
let stop = if view.can_stop {
    stop_form(&view.name)
} else {
    String::new()
};
```

```html
<div class="tabs" role="tablist">
  ...
</div>
{stop}
<a class="plain-transcript" ...>
```

- [ ] **Step 4: Add the confirm**

In `page_scripts`, before `{extra}`:

```js
    document.querySelectorAll("form.stop-form").forEach((form) => {
      form.addEventListener("submit", (event) => {
        if (!window.confirm("Stop this session?")) event.preventDefault();
      });
    });
```

- [ ] **Step 5: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): stop creating sessions from the list and the session page"
```

### Task 8: make the whole row open the session

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`session_row`, tests)

**Interfaces:**
- Produces: an `<a class="row-link">` around the session name.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn the_session_name_links_to_the_session_page() {
    let view = summary_fixture("echo-one", "idle");
    let page = render_summary_page(&[view], "valid", &[], false);
    assert!(page.contains("<a class=\"row-link\" href=\"/sessions/echo-one\">echo-one</a>"));
    assert!(page.contains(">Open</a>"));
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime the_session_name_links_to_the_session_page`

Expected: FAIL.

- [ ] **Step 3: Render the link and rename the action**

```html
<h3><a class="row-link" href="/sessions/{name_url}">{name}</a></h3>
```

```html
<a class="logs-btn" href="/sessions/{name_url}" aria-label="Open session {name}">Open</a>
```

Add CSS:

```css
.catalog-row-body h3 a { color: inherit; }
.catalog-row-body h3 a:hover { text-decoration: underline; }
```

- [ ] **Step 4: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): open a session from its name and label the action Open"
```

### Task 9: render form errors as pages

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`detail`, `create_from_form`, `prompt`, `stop`, `render_error_page`, tests)
- Modify: `runtime-rs/crates/rig-runtime/src/main.rs` (integration tests)

**Interfaces:**
- Produces: `fn render_error_page(title: &str, message: &str) -> String`.

- [ ] **Step 1: Write the failing unit test**

```rust
#[test]
fn an_error_page_keeps_the_navigation() {
    let page = render_error_page("Cannot start the session", "environment line 2 is not KEY=value");
    assert!(page.contains("<h1 class=\"hero-title\">Cannot start the session</h1>"));
    assert!(page.contains("environment line 2 is not KEY=value"));
    assert!(page.contains("href=\"/\""));
}
```

Add an integration test in `main.rs`:

```rust
#[tokio::test]
async fn a_bad_environment_line_renders_an_html_page() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let (status, body) = call_raw(
        state,
        form_request("/sessions", "agent=echo&env=BROKEN+line", Some("global-token")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Back to sessions"), "{body}");
    assert!(body.contains("environment line 1"), "{body}");
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime an_error_page_keeps_the_navigation a_bad_environment_line_renders_an_html_page`

Expected: FAIL.

- [ ] **Step 3: Add the renderer**

```rust
fn render_error_page(title: &str, message: &str) -> String {
    format!(
        r##"{head}
<body>
  {navbar}
  <div class="page-shell">
    <div class="hero">
      <h1 class="hero-title">{title}</h1>
      <p class="hero-lede">{message}</p>
      <p><a class="chip" href="/">Back to sessions</a></p>
    </div>
  </div>
</body>
</html>
"##,
        head = document_head(title, ""),
        navbar = site_navbar("sessions"),
        title = esc(title),
        message = esc(message),
    )
}
```

- [ ] **Step 4: Use it in the handlers**

Replace each text error with `Html(render_error_page(...)).into_response()` while
keeping the status code:

```rust
// create_from_form
Err(message) => {
    return (
        StatusCode::BAD_REQUEST,
        Html(render_error_page("Cannot start the session", &message)),
    )
        .into_response();
}
```

Do the same for `begin_create` (400), `prompt` (400 empty, 404 missing, 409 not
promptable), `stop` (404), and `detail` (404). For the 404 title use
`Session not found` and the message `No session named "<name>".`

- [ ] **Step 5: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs runtime-rs/crates/rig-runtime/src/main.rs
git commit -m "fix(runtime-ui): render form errors as pages with a way back"
```

---

## Batch 4: avatars, theme, chips, and dead composers

Fixes UI-7, UI-8, UI-10, and UI-15.

### Task 10: one avatar helper for both pages

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`avatar_src`, `avatar_href`, `avatar_seed`, `SessionDetailView`, `detail_view`, `render_detail_page`, delete `avatar_from`, tests)

**Interfaces:**
- Produces: `fn avatar_href(agent: &str, avatar_url: Option<&str>) -> String`.
- Produces: `SessionDetailView.avatar_src: String`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn an_image_ref_uses_the_agent_name_for_its_avatar() {
    let href = avatar_href("https://repo.slopkit.dev/agents/agency-developer@b0355d96", None);
    assert_eq!(href, "/avatars/agency-developer.svg");
}

#[test]
fn a_custom_avatar_wins_on_every_page() {
    let href = avatar_href("echo", Some("https://cdn.example/face.png"));
    assert_eq!(href, "https://cdn.example/face.png");
}

#[test]
fn the_session_page_uses_the_list_avatar() {
    let view = session_detail_fixture();
    let page = render_detail_page(&view, "valid");
    assert!(page.contains(&format!("src=\"{}\"", view.avatar_src)));
}
```

Set `avatar_src` in `session_detail_fixture` to `"/avatars/deepwriter.svg"`.

- [ ] **Step 2: Run them to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime an_image_ref_uses_the_agent_name_for_its_avatar a_custom_avatar_wins_on_every_page the_session_page_uses_the_list_avatar`

Expected: FAIL.

- [ ] **Step 3: Implement the helper**

```rust
fn avatar_seed(agent: &str) -> String {
    let fallback = rig_core::registry::pull::load_user_repositories()
        .into_iter()
        .next();
    if let Ok(parsed) = parse_image_ref(agent, fallback.as_deref(), ImageKind::Agent) {
        return parsed.name;
    }
    agent
        .rsplit('/')
        .next()
        .unwrap_or(agent)
        .split('@')
        .next()
        .unwrap_or(agent)
        .to_string()
}

fn avatar_href(agent: &str, avatar_url: Option<&str>) -> String {
    let spec = avatar_url.unwrap_or("").trim();
    if spec.starts_with("http://") || spec.starts_with("https://") || spec.starts_with('/') {
        return esc(spec);
    }
    format!(
        "/avatars/{}.svg",
        rig_core::core::url::encode_path_segment(&avatar_seed(agent))
    )
}

fn avatar_src(session: &SessionRecord) -> String {
    avatar_href(&session.agent, session.avatar_url.as_deref())
}
```

Add `avatar_src` to `SessionDetailView` and set it in `detail_view`. Use
`view.avatar_src` in `render_detail_page` and delete `avatar_from`.

- [ ] **Step 4: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): derive one avatar from the agent on every page"
```

### Task 11: dark chat and readonly dead sessions

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`render_detail_page`, tests)

**Interfaces:**
- Produces: `theme="dark"` on `<slopkit-chat>`.
- Produces: `readonly` when the status is not `creating`, `running`, or `idle`.

- [ ] **Step 1: Write the failing tests**

```rust
fn chat_tag(page: &str) -> &str {
    page.split("id=\"pane-session\"")
        .nth(1)
        .and_then(|rest| rest.split('>').next())
        .expect("chat tag")
}

#[test]
fn the_chat_matches_the_dark_page() {
    let page = render_detail_page(&session_detail_fixture(), "valid");
    assert!(page.contains("<slopkit-chat"));
    assert!(chat_tag(&page).contains("theme=\"dark\""));
}

#[test]
fn a_dead_session_has_a_readonly_chat() {
    let mut failed = session_detail_fixture();
    failed.status = "failed".to_string();
    let page = render_detail_page(&failed, "valid");
    assert!(chat_tag(&page).contains("readonly"));

    let live = render_detail_page(&session_detail_fixture(), "valid");
    assert!(!chat_tag(&live).contains("readonly"));
}
```

- [ ] **Step 2: Run them to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime the_chat_matches_the_dark_page a_dead_session_has_a_readonly_chat`

Expected: FAIL.

- [ ] **Step 3: Render the attributes**

```rust
let live = matches!(
    view.status.as_str(),
    "creating" | "running" | "idle"
);
let readonly = if live { "" } else { " readonly" };
```

```html
<slopkit-chat
  id="pane-session"
  class="log-pane active"
  theme="dark"
  role="tabpanel"
  data-stream="session"
  {readonly}
></slopkit-chat>
```

- [ ] **Step 4: Say what the status line tracks**

The line currently reads `Streaming live.` even on a failed session, which reads
as if the session works. It is the process-log socket, so name it:

```rust
let auth_hint = if valid {
    "Process log streaming."
} else {
    "Set an API token in Settings to stream logs."
};
```

In `PROCESS_SCRIPT`, change the three status strings:

```js
        if (statusEl) statusEl.textContent = "Process log streaming.";
...
        if (statusEl) statusEl.textContent = "Process log disconnected — retrying…";
...
        if (statusEl) statusEl.textContent = "Process log error — check API token in Settings.";
```

Update the existing `served_session_page_has_the_compact_chrome_hooks` assertion
from `<p class="stream-status" id="stream-status">Streaming live.</p>` to
`<p class="stream-status" id="stream-status">Process log streaming.</p>`.

- [ ] **Step 5: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): make the chat dark and readonly when the session is dead"
```

### Task 12: status chip variants

**Files:**
- Modify: `runtime-rs/crates/rig-runtime/src/web.rs` (`status_chip_class`, `session_row`, `render_detail_page`, `CSS`, `DETAIL_CSS`, `PROCESS_SCRIPT`, tests)

**Interfaces:**
- Produces: `fn status_chip_class(status: &str) -> &'static str`.
- Produces: `.chip-failed` and `.chip-muted`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn failed_and_archived_chips_are_not_green() {
    assert_eq!(status_chip_class("failed"), "chip chip-failed");
    assert_eq!(status_chip_class("archived"), "chip chip-muted");
    assert_eq!(status_chip_class("idle"), "chip");
    assert!(CSS.contains(".chip-failed {"));
    assert!(CSS.contains(".chip-muted {"));
}
```

Add to the existing served-page test:

```rust
let mut failed = session_detail_fixture();
failed.status = "failed".to_string();
let page = render_detail_page(&failed, "valid");
assert!(page.contains("chip chip-failed"));
```

- [ ] **Step 2: Run them to verify they fail**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime failed_and_archived_chips_are_not_green`

Expected: FAIL.

- [ ] **Step 3: Add the helper and the CSS**

```rust
fn status_chip_class(status: &str) -> &'static str {
    match status {
        "creating" => "chip chip-creating",
        "failed" => "chip chip-failed",
        "archived" | "stopped" | "recycled" => "chip chip-muted",
        _ => "chip",
    }
}
```

Use it in `session_row` and `render_detail_page`:

```rust
let chip = status_chip_class(&session.status);
let chip = status_chip_class(&view.status);
```

CSS (add to `CSS`; `DETAIL_CSS` inherits the page stylesheet):

```css
.chip-failed { border-color: color-mix(in srgb, #f87171 35%, var(--surface-border)); background: color-mix(in srgb, #f87171 10%, transparent); color: #fca5a5; }
.chip-muted { border-color: var(--surface-border); background: transparent; color: var(--text-muted); }
```

Update `paintStatus` in `PROCESS_SCRIPT` to repaint the class:

```js
      const paintStatus = (status) => {
        if (!status) return;
        statusChip.textContent = status;
        statusChip.className =
          "chip" +
          (status === "creating" ? " chip-creating" : "") +
          (status === "failed" ? " chip-failed" : "") +
          (status === "archived" || status === "stopped" || status === "recycled" ? " chip-muted" : "");
        if (lastStatus === "creating" && status === "failed") {
          location.reload();
          return;
        }
        lastStatus = status;
      };
```

- [ ] **Step 4: Run the tests**

Run: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml -p rig-runtime`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add runtime-rs/crates/rig-runtime/src/web.rs
git commit -m "fix(runtime-ui): color failed and archived status chips"
```

---

## Final verification

- [ ] Run the full Rust test suite: `SECRETSPEC_REASON="run runtime tests" devenv shell -- cargo test --manifest-path runtime-rs/Cargo.toml`
- [ ] Build and run the runtime against a scratch data dir with `RIG_BWRAP` pointing at the nixpkgs bubblewrap that supports `--overlay-src`.
- [ ] Browser pass at 1280x900, 390x844, 320x568:
  - [ ] Type a prompt, wait 30 s, the value survives.
  - [ ] Type `echo@latest` and press Start; the session starts or an inline error appears.
  - [ ] Failed session visible with error and red chip.
  - [ ] Creating session shows Stop, and Stop asks first.
  - [ ] Image-ref agent avatar renders and matches on both pages.
  - [ ] Chat is dark on first load; failed session composer is readonly.
  - [ ] No horizontal scroll at 320 px.
- [ ] `git status` is clean on `main`, and each batch has its own commit.

---

## Implementation notes (added after execution)

These came up while running the plan. The committed code follows them.

- The Start button moved from the end of the field grid to a `.start-head` row
  beside the heading. The agent dropdown is a top-layer popover that covered the
  old button position at 1280x900 and on phones, so clicking Start hit the list.
- The combobox clears its input when the list closes. `typedAgent` keeps the
  last typed value, and submit falls back to it. A bare filter such as `agency`
  is rejected; a known option, `name@tag`, or a value with `/` or `@` is
  accepted.
- Unit tests that need the inline scripts or page CSS render
  `render_summary_page`, not `start_form` alone.
- The avatar helper returns the generated `/avatars/<name>.svg` for image refs.
  A session record only carries `avatarUrl` when the creator supplied one; the
  catalog card's portrait is not on the record.
- `window.confirm` on Stop was verified by code and the page assertion. The
  headless browser auto-accepts dialogs, so the prompt was not observed in a
  screenshot.
