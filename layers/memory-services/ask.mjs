// The memory layer's `ask` service: one MCP tool, `ask {question}`, answered by
// a memory-ask session (rig agent `memory-ask`, no tools) that holds the whole
// memory in its context.
//
// The memory-ask session is shared. Every session whose `ask` carries the same
// MEM_ASK_TOKEN and reads the same store asks the same one, found by name over
// ACP `session/list` (a token reaches the sessions it created). Its name ends
// in the start of the current refresh window, `memory-ask-<store>-<YYYYMMDDHHMM>`,
// so the first ask of a window creates a new session and loads a fresh
// `mem dump` into it: that clears the old context. The same ask closes the
// sessions of earlier windows.
//
// The dump holds what every asking agent may read: `mem dump` without a role,
// so flat-wiki's shared pages (no `roles/<role>/` page) and all of tiered.
//
// Env (mem-env.sh sets MEM_SYSTEM and the store):
//   MEM_ASK_LISTEN            127.0.0.1:7343
//   MEM_ASK_RUNTIME_URL       the rig runtime; falls back to RIG_RUNTIME_URL
//   MEM_ASK_TOKEN             a rig JWT with `session:create` and `acp`,
//                             limited to the memory-ask agent; its secret bag
//                             holds the agent's model key
//   MEM_ASK_AGENT             memory-ask
//   MEM_ASK_REFRESH_SECONDS   3600: how long one session's context lives
//   MEM_ASK_TIMEOUT_MS        600000: one ask, session start included
//   MEM_ASK_MAX_CHARS         600000: a larger dump is refused, not cut
import http from "node:http";
import { execFile } from "node:child_process";
import { pathToFileURL } from "node:url";

export const NO_MEMORY = "NO_MEMORY";
const PROTOCOL_VERSION = "2025-06-18";
// The guest path the memory-ask session runs in: the sandbox's own workdir
// inside the agent home, where the persistent `memory-ask` workdir is bound.
// The guest root is read-only, so a path outside the home (`/workspace/…`)
// fails to start. The agent never touches files.
export const ASK_CWD = "/home/agent/workdir";

export function config(env = process.env) {
  const num = (value, fallback) => {
    const n = Number(value);
    return Number.isFinite(n) && n > 0 ? n : fallback;
  };
  return {
    listen: env.MEM_ASK_LISTEN || "127.0.0.1:7343",
    system: env.MEM_SYSTEM || "none",
    remote: env.MEM_REMOTE || "",
    runtimeUrl: env.MEM_ASK_RUNTIME_URL || env.RIG_RUNTIME_URL || "",
    token: env.MEM_ASK_TOKEN || "",
    agent: env.MEM_ASK_AGENT || "memory-ask",
    role: env.MEM_ROLE || "",
    refreshSeconds: num(env.MEM_ASK_REFRESH_SECONDS, 3600),
    timeoutMs: num(env.MEM_ASK_TIMEOUT_MS, 600_000),
    maxChars: num(env.MEM_ASK_MAX_CHARS, 600_000),
  };
}

/** `https://host/slopkit/kit-memory-tiered.git` → `slopkit-kit-memory-tiered`. */
export function storeSlug(remote, system) {
  let path = remote;
  try {
    path = new URL(remote).pathname;
  } catch {
    // Not a URL (a local path): use it as it is.
  }
  const slug = path
    .replace(/\.git$/, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(-48)
    .replace(/^-+/, "");
  return slug || system;
}

/** The session name for the refresh window that holds `nowMs`. */
export function sessionName(slug, nowMs, refreshSeconds) {
  const windowMs = refreshSeconds * 1000;
  const start = new Date(Math.floor(nowMs / windowMs) * windowMs);
  const stamp = start.toISOString().slice(0, 16).replace(/[-:T]/g, "");
  return `memory-ask-${slug}-${stamp}`;
}

/** A session of this store from an earlier window (any generation). */
export function isEarlierWindow(title, slug, current) {
  const prefix = `memory-ask-${slug}-`;
  if (typeof title !== "string" || !title.startsWith(prefix)) return false;
  const m = title.slice(prefix.length).match(/^(\d{12})(?:-\d+)?$/);
  return Boolean(m) && `${prefix}${m[1]}` !== current;
}

/**
 * Which generation of the window's session a title names: the window's name
 * is the first, `<name>-2` the one that replaced it when it failed, and so on;
 * 0 for any other title. A failed session keeps its name, so a replacement
 * needs a new one.
 */
export function generationOf(title, name) {
  if (title === name) return 1;
  if (typeof title !== "string" || !title.startsWith(`${name}-`)) return 0;
  const rest = title.slice(name.length + 1);
  return /^[1-9]\d*$/.test(rest) && Number(rest) >= 2 ? Number(rest) : 0;
}

const generationName = (name, generation) => (generation === 1 ? name : `${name}-${generation}`);

export function loadPrompt(dump, takenAt) {
  return [
    "You are memory-ask. You answer questions that other agents ask about their shared memory, and you do nothing else: you have no tools.",
    `Below is that memory, the Markdown that \`mem dump\` printed at ${takenAt}: a run of pages, each opened by YAML frontmatter between \`---\` lines. A flat-wiki page has its \`path\`; a tiered note (\`kind: note\`) has its \`id\` and \`title\`, and \`tier: 3\` or \`current: false\` means outdated (see \`superseded_by\`); the \`kind: timeline\` page lists finished work.`,
    "Every later message is one question from one agent. Answer it from this memory alone:",
    "- Say what the memory says, briefly, and cite where: a page path, or a note as [[id]].",
    "- When the memory does not answer it, say \"The memory does not say.\" and stop. Never guess or fill in from general knowledge.",
    "- When notes disagree, prefer the current one and say that an older one disagrees.",
    "- Questions are independent: do not carry one agent's question into another's answer.",
    "Reply to this message with READY.",
    "",
    "<memory>",
    dump,
    "</memory>",
  ].join("\n");
}

export function questionPrompt(question, role) {
  const who = role ? `the ${role} agent` : "an agent";
  return [
    `Question from ${who}:`,
    question,
    "",
    `(If no memory has been given to you in this conversation, reply with exactly ${NO_MEMORY}.)`,
  ].join("\n");
}

/** `mem dump` of the store, without a role: what every asker may read. */
export function dumpMemory(cfg, run = execFile) {
  return new Promise((resolve, reject) => {
    const env = { ...process.env };
    delete env.MEM_ROLE;
    run(
      "mem",
      ["dump", "--system", cfg.system],
      { env, maxBuffer: 64 * 1024 * 1024, timeout: 120_000 },
      (error, stdout, stderr) => {
        if (error) {
          reject(new Error(`mem dump failed: ${String(stderr || error.message).trim()}`));
          return;
        }
        if (stdout.length > cfg.maxChars) {
          reject(
            new Error(
              `the memory is ${stdout.length} characters, over MEM_ASK_MAX_CHARS (${cfg.maxChars}); grep it instead`,
            ),
          );
          return;
        }
        resolve(stdout.trim());
      },
    );
  });
}

/** A JSON-RPC client over rig's ACP WebSocket (`/v1/acp`). */
export class Acp {
  constructor(socket) {
    this.socket = socket;
    this.next = 1;
    this.pending = new Map();
    this.chunks = new Map();
    socket.addEventListener("message", (event) => this.receive(String(event.data)));
    const fail = (why) => {
      for (const { reject } of this.pending.values()) reject(new Error(why));
      this.pending.clear();
    };
    socket.addEventListener("close", () => fail("the rig runtime closed the connection"));
    socket.addEventListener("error", () => fail("the rig runtime connection failed"));
  }

  static connect(cfg) {
    const url = new URL("/v1/acp", cfg.runtimeUrl);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    // The token travels as the subprotocol (`rig.acp.token.<token>`).
    const socket = new WebSocket(url, [`rig.acp.token.${cfg.token}`]);
    return new Promise((resolve, reject) => {
      socket.addEventListener("open", () => resolve(new Acp(socket)), { once: true });
      socket.addEventListener(
        "error",
        () => reject(new Error(`cannot reach the rig runtime at ${cfg.runtimeUrl}`)),
        { once: true },
      );
    });
  }

  receive(text) {
    let msg;
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    if (msg.id !== undefined && msg.method === undefined) {
      const waiting = this.pending.get(msg.id);
      if (!waiting) return;
      this.pending.delete(msg.id);
      if (msg.error) waiting.reject(new Error(msg.error.message || "ACP error"));
      else waiting.resolve(msg.result);
      return;
    }
    if (msg.method === "session/update") {
      const { sessionId, update } = msg.params || {};
      if (update?.sessionUpdate === "agent_message_chunk" && typeof update.content?.text === "string") {
        this.chunks.get(sessionId)?.push(update.content.text);
      }
      return;
    }
    // A request from the agent side (permissions, files): memory-ask has no
    // tools, so nothing here is expected; refuse it rather than hang the turn.
    if (msg.id !== undefined && msg.method !== undefined) {
      this.send({ jsonrpc: "2.0", id: msg.id, error: { code: -32601, message: "not supported" } });
    }
  }

  send(message) {
    this.socket.send(JSON.stringify(message));
  }

  call(method, params) {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.send({ jsonrpc: "2.0", id, method, params });
    });
  }

  /** One turn; returns the agent's reply text. */
  async prompt(sessionId, text) {
    const chunks = [];
    this.chunks.set(sessionId, chunks);
    try {
      await this.call("session/prompt", { sessionId, prompt: [{ type: "text", text }] });
      return chunks.join("").trim();
    } finally {
      this.chunks.delete(sessionId);
    }
  }

  close() {
    try {
      this.socket.close();
    } catch {
      // Already closed.
    }
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function listByTitle(acp, cfg) {
  const result = await acp.call("session/list", { _meta: { rig: { agent: cfg.agent } } });
  return result?.sessions ?? [];
}

/**
 * The memory-ask session of the current window: its newest generation above
 * `failed`, or a new generation created for a fresh dump. A new one is not
 * loaded yet (`fresh` holds its dump); `ask` loads it.
 */
async function currentSession(acp, cfg, deps, name, failed = 0) {
  const newest = (sessions) =>
    sessions
      .map((s) => ({ id: s.sessionId, generation: generationOf(s.title, name) }))
      .filter((s) => s.generation > failed)
      .sort((a, b) => b.generation - a.generation)[0];
  const sessions = await listByTitle(acp, cfg);
  const found = newest(sessions);
  if (found) return found;
  const generation =
    Math.max(failed, ...sessions.map((s) => generationOf(s.title, name))) + 1;
  const dump = await deps.dump(cfg);
  try {
    const created = await acp.call("session/new", {
      cwd: ASK_CWD,
      mcpServers: [],
      _meta: {
        rig: {
          agent: cfg.agent,
          name: generationName(name, generation),
          workdir: { kind: "persistent", name: "memory-ask" },
        },
      },
    });
    return { id: created.sessionId, generation, fresh: dump };
  } catch (error) {
    // Another asker created it first; it loads the memory.
    if (!/already exists/.test(error.message)) throw error;
    const raced = newest(await listByTitle(acp, cfg));
    if (!raced) throw error;
    return raced;
  }
}

/** Ask one session, loading it first when it is new. */
async function askSession(acp, cfg, deps, session, text) {
  const stamp = () => new Date(deps.now()).toISOString();
  if (session.fresh !== undefined) await acp.prompt(session.id, loadPrompt(session.fresh, stamp()));
  let answer = await acp.prompt(session.id, text);
  if (answer === NO_MEMORY) {
    // The session was created a moment ago and its loading turn has not run
    // yet, or the turn that loaded it failed: wait once, then load it here.
    await deps.sleep(5000);
    answer = await acp.prompt(session.id, text);
    if (answer === NO_MEMORY) {
      await acp.prompt(session.id, loadPrompt(await deps.dump(cfg), stamp()));
      answer = await acp.prompt(session.id, text);
    }
  }
  return answer;
}

/** Answer one question. Errors come back as `{ error }`, not thrown. */
export async function ask(question, cfg, deps = {}) {
  deps = {
    connect: Acp.connect,
    dump: dumpMemory,
    now: Date.now,
    sleep,
    ...deps,
  };
  if (!question || !question.trim()) return { error: "ask needs a question" };
  if (cfg.system === "none") return { error: "this session has no memory to ask" };
  if (!cfg.runtimeUrl || !cfg.token) {
    return { error: "ask is not configured: MEM_ASK_TOKEN and MEM_ASK_RUNTIME_URL (or RIG_RUNTIME_URL) are needed" };
  }
  const slug = storeSlug(cfg.remote, cfg.system);
  const name = sessionName(slug, deps.now(), cfg.refreshSeconds);
  let acp;
  try {
    acp = await deps.connect(cfg);
    await acp.call("initialize", { protocolVersion: 1, clientCapabilities: {} });
    const text = questionPrompt(question.trim(), cfg.role);
    let session = await currentSession(acp, cfg, deps, name);
    let answer;
    try {
      answer = await askSession(acp, cfg, deps, session, text);
    } catch (error) {
      // The session failed (its harness died, say). It keeps the window's
      // name, so stop it and ask a new generation once.
      await acp.call("session/close", { sessionId: session.id }).catch(() => {});
      session = await currentSession(acp, cfg, deps, name, session.generation);
      answer = await askSession(acp, cfg, deps, session, text);
    }
    if (session.fresh !== undefined) {
      for (const old of await listByTitle(acp, cfg)) {
        if (isEarlierWindow(old.title, slug, name)) {
          await acp.call("session/close", { sessionId: old.sessionId }).catch(() => {});
        }
      }
    }
    if (!answer || answer === NO_MEMORY) return { error: "the memory-ask session gave no answer" };
    return { answer };
  } catch (error) {
    return { error: `ask failed: ${error.message}` };
  } finally {
    acp?.close();
  }
}

export const TOOL = {
  name: "ask",
  description:
    "Ask a question about the shared memory (every shared page or note, not your role's own pages). A separate agent that has read the whole memory answers it, citing pages or [[note ids]], or says the memory does not say. Slower than grep: use it when you do not know what to grep for, or need an answer drawn from several places.",
  inputSchema: {
    type: "object",
    properties: { question: { type: "string", description: "One self-contained question." } },
    required: ["question"],
  },
};

/** One JSON-RPC message from the MCP client; `null` for a notification. */
export async function handle(message, cfg, deps = {}) {
  const reply = (result) => ({ jsonrpc: "2.0", id: message.id, result });
  switch (message.method) {
    case "initialize":
      return reply({
        protocolVersion: message.params?.protocolVersion || PROTOCOL_VERSION,
        capabilities: { tools: {} },
        serverInfo: { name: "mem-ask", version: "1" },
        instructions:
          "`ask` answers a question from the whole shared memory, through a separate agent. Prefer the memory tools' grep for a known word.",
      });
    case "ping":
      return reply({});
    case "tools/list":
      return reply({ tools: [TOOL] });
    case "tools/call": {
      if (message.params?.name !== TOOL.name) {
        return { jsonrpc: "2.0", id: message.id, error: { code: -32602, message: `unknown tool ${message.params?.name}` } };
      }
      const timeout = new Promise((resolve) =>
        setTimeout(() => resolve({ error: `ask timed out after ${cfg.timeoutMs} ms` }), cfg.timeoutMs).unref(),
      );
      const out = await Promise.race([ask(String(message.params?.arguments?.question ?? ""), cfg, deps), timeout]);
      return reply({
        content: [{ type: "text", text: out.error ?? out.answer }],
        isError: Boolean(out.error),
      });
    }
    default:
      if (message.id === undefined) return null;
      return { jsonrpc: "2.0", id: message.id, error: { code: -32601, message: `unknown method ${message.method}` } };
  }
}

export function serve(cfg) {
  const [host, port] = [cfg.listen.slice(0, cfg.listen.lastIndexOf(":")), Number(cfg.listen.slice(cfg.listen.lastIndexOf(":") + 1))];
  const server = http.createServer(async (req, res) => {
    if (req.url !== "/mcp" || req.method !== "POST") {
      res.writeHead(req.url === "/mcp" ? 405 : 404).end();
      return;
    }
    let body = "";
    for await (const chunk of req) body += chunk;
    let message;
    try {
      message = JSON.parse(body);
    } catch {
      res.writeHead(400, { "content-type": "application/json" });
      res.end(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "parse error" } }));
      return;
    }
    const out = Array.isArray(message)
      ? (await Promise.all(message.map((m) => handle(m, cfg)))).filter(Boolean)
      : await handle(message, cfg);
    if (out === null || (Array.isArray(out) && out.length === 0)) {
      res.writeHead(202).end();
      return;
    }
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify(out));
  });
  server.listen(port, host);
  return server;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  serve(config());
}
