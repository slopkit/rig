---
name: runtime-web-ui
description: "Use when changing the runtime's built-in web pages (`runtime-rs/crates/rig-runtime/src/web/`): the session list and start form, the session detail page and its tabs, the agent card, device approval, login links, avatars, or the session files endpoints a viewer calls."
---

# Runtime web UI conventions

Pages are server-rendered by `runtime-rs/crates/rig-runtime/src/web/` with small inline
scripts. The chat (and its Files tab) is the `@slopkit/chat` element from `slopkit/ui`: change
chat UI there, not here. The Hunt end-to-end suite in `e2e/` drives these pages
([ADR](../../../docs/adr/2026-12-05-hunt-e2e-runtime-ui-adr.md), `docs/e2e.md`).
Earlier fixes and their reasons:
[`docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md`](../../../docs/superpowers/specs/2026-10-27-runtime-web-ui-ux-fixes-design.md).

## Rules

- **Keep page state; never reload.** `/` polls every 5 s and replaces only `#session-list`
  and `#stats-row`, so a half-written prompt, an open modal, focus and scroll survive. The
  detail page polls `GET /v1/sessions/:id` every 5 s for its status chip.
- **Access.** `GET /` stays public, with no SSO in front of the runtime. A link never carries
  the administrative token: the CLI's session link carries a one-time ticket that the page
  redeems into the `rig-runtime-token` cookie, redirecting with the ticket stripped (replay,
  unknown or expired answers 401). `POST /v1/login-tickets` is deprecated in favour of session tokens.
  "Connect an editor" mints its connect ticket on click, never at render, so a cached page
  carries no credential.
- **Start form.** The Agent field is a combobox of pulled images (avatar, name, `:tag`; lists
  `latest` only; any pasted ref is accepted). It keeps the last typed value in `typedAgent`
  and submit falls back to it, accepting a known option, `name:tag`, or a value with `/` or
  `:`, and rejecting a bare filter word. Start sits beside the form heading, never under the
  combobox popover.
- **Sessions.** Failed sessions stay listed with their reason; `failed` and `archived` chips
  are not green; Stop is offered for failed sessions too and asks `window.confirm` on both
  pages; a dead session's composer is `readonly`. The header centres avatar and name, keeps the
  Session/Process tabs and Stop on the right, and puts raw id, uptime and image ref under
  Context → Session.
- **Avatars** derive from the agent name (`/avatars/<name>.svg` for image refs); a record
  carries `avatarUrl` only when its creator supplied one. A broken catalog avatar falls back
  once to the generated mark, through a capture-phase error listener that also covers rows the
  poll replaces.
- **Errors** render as pages with a way back.
- **Escape agent data** embedded in inline scripts.
- **Only a trusted image brings scripts.** `chat_modules.rs` is the one gate for JavaScript
  from an image: installed by a pull from `RIG_TRUSTED_REGISTRIES`, read from the store.
- **`session-data.js` owns the session routes for a chat element.** It turns them and the
  `_rig/*` updates into `setSession` calls, and pages elsewhere import it from
  `/assets/session-data.js`. Change it together with a route it reads.
- **Session files stay lazy.** The page never loads the file listing up front, since a large
  repo must not slow every session load. The endpoints (`GET /v1/sessions/:id/files`,
  `?root=1`, `GET /v1/sessions/:id/file?path=…`) cap the listing at `MAX_SESSION_PATHS` and a
  preview at `MAX_PREVIEW_BYTES` (`session_files.rs`), and refuse `..`, symlink escapes and
  credential files (`.git`, `.ssh`, `.gnupg`, `.aws`, `.netrc`, `.git-credentials`,
  `copies.json`, sockets). Add a new sensitive name there, in the one gate.
- **Logs WebSocket.** Keep the application ping/pong: Cloudflare drops a socket that carries
  no message for about 100 s.
