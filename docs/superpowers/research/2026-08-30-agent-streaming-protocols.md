# Research: streaming / attach protocols for agentic tools

Date: 2026-08-30  
Question: What existing streaming API lets CI/tools get full agentic context and lets an editor attach to a running coding agent?

## Short answer

**Yes — this exists.** The right layer for “editor ↔ coding agent” is the **Agent Client Protocol (ACP)** (Zed + JetBrains). It is the rising, coding-agent–specific standard with an official agent registry and session load/resume + streaming updates. Use **ACP** as the dedicated streaming API for CI and editor attach. Keep **`kit attach`** as a separate interactive TTY/TUI view of the harness process (Claude Code / OpenCode / Pi / …), not as a competing wire protocol.

 complementary stack:
- **MCP** — agent ↔ tools/data (already in our layers)
- **ACP** — client/editor/CI ↔ coding agent (sessions, prompts, diffs, stream)
- **A2A** — agent ↔ agent (wrong layer for editor attach)
- **AG-UI** — agent ↔ generic user UI over HTTP/SSE (great for dashboards/chat apps; weaker for IDE diffs/permissions)

---

## Protocol landscape

| Protocol | Layer | Transport | Streaming / context | Fit for us |
|---|---|---|---|---|
| **ACP (Agent Client Protocol)** | Editor/client ↔ coding agent | stdio JSON-RPC; remote HTTP/WS **RFD in progress** | `session/update` streams; `session/load` / `session/resume` (+ replay) | **Primary pick** |
| **MCP** | Agent ↔ tools | stdio / HTTP | Tools/resources, not full agent UX | Already used for layer MCP |
| **A2A (Agent2Agent)** | Agent ↔ agent | HTTP JSON-RPC, SSE, webhooks | Task delegation, Agent Cards | Future multi-agent; not editor attach |
| **AG-UI** | Agent ↔ user-facing app | HTTP POST + SSE events | Full run event stream | Secondary for web/Slack UIs |
| **IBM ACP (archived)** | Agent ↔ agent | REST | Merged into A2A | Ignore (name collision) |
| **Pi RPC** | Embedder ↔ Pi | JSONL stdio | Prompt/steer/events/session tree | Harness-specific |
| **Claude Code IDE protocol** | Agent ↔ IDE via MCP | WS/SSE + lockfiles `~/.claude/ide/` | IDE tools as MCP | Harness-specific |
| **OpenCode ACP** | OpenCode as ACP agent | `opencode acp` stdio | Full ACP | Shows ACP adoption by harnesses |

---

## Tools / ecosystems checked

### Clients (ACP)
- **Zed** — created ACP; native; ACP Registry UI
- **JetBrains IDEs** — co-develop ACP; registry install; bundled agents (Codex, Claude Agent, Junie)
- **Neovim** — CodeCompanion / agentic.nvim / avante paths
- **VS Code** — no first-party ACP (gap); adapters/plugins elsewhere

### Agents with ACP (or adapters)
- Gemini CLI, GitHub Copilot CLI, OpenCode, Goose, Cline, Mistral Vibe, Qwen Code, Auggie, …
- Claude Code / Codex — often via adapters in Zed/JetBrains ecosystem
- Registry: https://zed.dev/blog/acp-registry and JetBrains ACP registry blog (2026)

### Harness-native (not universal)
- **Pi** — interactive / print / RPC / SDK; community detachable WS servers
- **Claude Code** — IDE lockfile + MCP IDE server
- **OpenCode** — first-class `opencode acp`

### UI / product protocols
- **AG-UI** (CopilotKit) — Microsoft Agent Framework docs, LangGraph/CrewAI integrations; HTTP+SSE `RunAgentInput` → event stream. Better for product UIs than for “open this agent in JetBrains.”

---

## Recommendation

### Adopt **ACP** for the dedicated streaming API

Reasons:
1. **Problem match** — built for coding agents in editors (diffs, permissions, sessions, MCP handoff), not generic chat.
2. **Adoption trajectory** — Zed + JetBrains + official ACP Agent Registry; 20+ agents; Copilot CLI / Gemini / OpenCode in the mix.
3. **Full agentic context** — `session/load` / `session/resume` with history replay (`replayFrom: start` in v2) is exactly what CI/observability needs.
4. **Editor attach** — an ACP client (Zed/JetBrains/custom) can resume a session id exposed by the supervisor.
5. **Remote path** — Streamable HTTP + WebSocket transport is an active RFD; until stable, **our supervisor bridges** stdio ACP ↔ HTTP/WS.

### Do **not** use A2A for this
Wrong layer (agent↔agent). Keep for later org-to-org delegation.

### Treat **AG-UI** as optional later
If we build a web hub/dashboard or Slack-native UX that is not an IDE, expose AG-UI *alongside* ACP—not instead of it.

### Split UX surfaces

| Surface | Mechanism | Audience |
|---|---|---|
| `kit attach <session>` | Interactive view of the **running harness** (TUI / tmux-like / harness UI) | Humans debugging |
| Streaming API | **ACP** (`session/update` stream, load/resume) | CI jobs, editors, automation |
| Tools | **MCP** from layers | Agent runtime |

Supervisor owns session ids; CI **attaches via ACP**, it does not spawn a new agent.

---

## Implications for kit / supervisor

1. Each live worker session speaks **ACP** (harness run with ACP mode, or adapter wrapping Claude Code / Pi / …).
2. Supervisor exposes session endpoint(s) implementing ACP remote transport (or a thin bridge until the RFD lands).
3. `kit attach` connects to the harness UI/TTY; `kit acp …` / editor config points at the same session over ACP.
4. Document harness matrix: native ACP (OpenCode, Gemini, …) vs adapter-required (Claude Code, Pi→ACP shim).

## References

- https://agentclientprotocol.com/
- https://agentclientprotocol.com/rfds/streamable-http-websocket-transport
- https://docs.ag-ui.com/introduction
- https://a2a-protocol.org/ (A2A — different layer)
- OpenCode ACP docs; Pi RPC docs; Claude Code IDE-as-MCP notes
