// What `session.mjs` puts around a session: a small Pile and a model that does
// as the prompt says.
//
// The Pile speaks what `layers/pile` uses of the real one: git over HTTP, the
// Thread's tools, and the address for snapshots. It takes a snapshot only when
// git can put its pack into a repository and read everything that belongs to
// the tree, so a pack that misses something fails here as it does there.

import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { join } from "node:path";

export const ORG = "acme";
export const REPO = "11111111-1111-4111-8111-111111111111";
export const THREAD = "22222222-2222-4222-8222-222222222222";

export function git(dir, args, input, env = {}) {
  const r = spawnSync("git", ["-C", dir, ...args], {
    input,
    maxBuffer: 1 << 30,
    env: { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_SYSTEM: "/dev/null", ...env },
  });
  if (r.status !== 0) throw new Error(`git ${args.join(" ")}: ${r.stderr}`);
  return r.stdout.toString().trimEnd();
}

async function read(request) {
  const parts = [];
  for await (const part of request) parts.push(part);
  return Buffer.concat(parts);
}

function answer(response, status, value) {
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(value));
}

async function listen(handle) {
  const server = createServer((request, response) => {
    handle(request, response).catch((error) => {
      console.error(error);
      if (!response.headersSent) answer(response, 500, { message: String(error) });
    });
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { server, url: `http://127.0.0.1:${server.address().port}` };
}

export class Pile {
  /** The one token that is good now, and the Turn it belongs to. */
  token = null;
  turn = null;
  /** @type {{turn: string, n: number, at: number, mark: any, bytes: number}[]} */
  marks = [];
  /** Every request, with what was wrong with its token. */
  asked = [];
  called = [];
  /** `null`, "refuse" (403), "hang" (never answers) or "cut" (closes the connection). */
  fault = null;
  /** Tells anybody what its tools are, as Pile does. An older one asked for a token there too. */
  open = true;

  constructor(root) {
    this.root = root;
    this.repo = join(root, ORG, "shop.git");
    this.taken = join(root, "taken.git");
  }

  async start() {
    git(this.root, ["init", "-q", "--bare", this.taken]);
    ({ server: this.server, url: this.url } = await listen((q, a) => this.handle(q, a)));
    return this;
  }

  next(turn) {
    return this.marks.filter((m) => m.turn === turn).length + 1;
  }

  async handle(request, response) {
    const url = new URL(request.url, this.url);
    const basic = /^Basic (.*)$/.exec(request.headers.authorization ?? "");
    const token = basic
      ? Buffer.from(basic[1], "base64").toString().split(":")[1]
      : /^Bearer (.*)$/.exec(request.headers.authorization ?? "")?.[1];
    const good = this.token !== null && token === this.token;
    const asked = { method: request.method, path: url.pathname, good, turn: this.turn };
    this.asked.push(asked);
    if (url.pathname === `/mcp/${ORG}`) {
      const said = JSON.parse((await read(request)).toString());
      const nobody = this.open && request.headers.authorization === undefined;
      Object.assign(asked, { says: said.method, nobody });
      if (good || (nobody && ["initialize", "ping", "tools/list"].includes(said.method))) return this.mcp(said, response);
    }
    if (!good) {
      if (!request.readableEnded) await read(request);
      response.setHeader("www-authenticate", 'Basic realm="Pile"');
      return answer(response, 401, { error: "unauthorized", message: "no token, or an old one" });
    }
    if (url.pathname.startsWith(`/${ORG}/`)) return this.git(request, response, url);
    const thread = `/api/${ORG}/threads/${THREAD}`;
    if (url.pathname === `/api/${ORG}/repos`) return answer(response, 200, [{ id: REPO, path: "shop" }]);
    if (url.pathname === thread) return answer(response, 200, { id: THREAD, repos: [{ repo: REPO }] });
    const snapshots = new RegExp(`^${thread}/turns/([^/]+)/snapshots(?:/(\\d+))?$`).exec(url.pathname);
    if (!snapshots) return answer(response, 404, { message: "nothing here" });
    if (this.fault === "hang") return;
    if (this.fault === "cut") return request.socket.destroy();
    if (this.fault === "refuse") {
      await read(request);
      return answer(response, 403, { message: "not for you" });
    }
    const [, turn, n] = snapshots;
    if (turn !== this.turn) return answer(response, 409, { message: "this turn does not run" });
    if (n === undefined) {
      const last = this.marks.filter((m) => m.turn === turn).at(-1)?.mark.repos ?? [];
      return answer(response, 200, { next: this.next(turn), repos: last, pack_bytes: 256e6, file_bytes: 10e6 });
    }
    return this.snapshot(request, response, turn, Number(n));
  }

  async snapshot(request, response, turn, n) {
    const body = await read(request);
    const form = await new Response(body, { headers: { "content-type": request.headers["content-type"] } }).formData();
    const text = async (part) => (typeof part === "string" ? part : part.text());
    const mark = JSON.parse(await text(form.get("mark")));
    if (n !== this.next(turn)) return answer(response, 409, { message: `the next number is ${this.next(turn)}` });
    for (const { repo, tree, head } of mark.repos) {
      const pack = form.get(repo);
      if (pack && pack.size > 0) {
        git(this.taken, ["index-pack", "--stdin", "--fix-thin"], Buffer.from(await pack.arrayBuffer()), {
          GIT_ALTERNATE_OBJECT_DIRECTORIES: join(this.repo, "objects"),
        });
      }
      const alternates = { GIT_ALTERNATE_OBJECT_DIRECTORIES: join(this.repo, "objects") };
      git(this.taken, ["rev-list", "--objects", "--quiet", tree, ...(head ? [head] : [])], undefined, alternates);
    }
    this.marks.push({ turn, n, at: performance.now(), mark, bytes: body.length });
    answer(response, 201, { next: n + 1 });
  }

  /** A file as it was in a snapshot. */
  file(tree, path) {
    return git(this.taken, ["show", `${tree}:${path}`], undefined, {
      GIT_ALTERNATE_OBJECT_DIRECTORIES: join(this.repo, "objects"),
    });
  }

  mcp(said, response) {
    const say = (result) => answer(response, 200, { jsonrpc: "2.0", id: said.id, result });
    switch (said.method) {
      case "initialize":
        return say({ protocolVersion: said.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "pile", version: "1" } });
      case "ping":
        return say({});
      case "tools/list":
        return say({ tools: [{ name: "note", description: "Leave a note in the Thread", inputSchema: { type: "object", properties: { text: { type: "string" } }, required: ["text"] } }] });
      case "tools/call":
        this.called.push({ turn: this.turn, ...said.params });
        return say({ content: [{ type: "text", text: `noted: ${said.params.arguments.text}` }] });
      default:
        return response.writeHead(202).end();
    }
  }

  async git(request, response, url) {
    const body = await read(request);
    const cgi = spawn("git", ["http-backend"], {
      env: {
        PATH: process.env.PATH,
        GIT_PROJECT_ROOT: this.root,
        GIT_HTTP_EXPORT_ALL: "1",
        GIT_PROTOCOL: request.headers["git-protocol"] ?? "",
        HTTP_CONTENT_ENCODING: request.headers["content-encoding"] ?? "",
        REQUEST_METHOD: request.method,
        PATH_INFO: url.pathname,
        QUERY_STRING: url.search.slice(1),
        CONTENT_TYPE: request.headers["content-type"] ?? "",
        CONTENT_LENGTH: String(body.length),
        REMOTE_USER: "pile",
        REMOTE_ADDR: "127.0.0.1",
      },
      stdio: ["pipe", "pipe", "inherit"],
    });
    cgi.stdin.end(body);
    const out = await read(cgi.stdout);
    const end = out.indexOf("\r\n\r\n");
    const headers = Object.fromEntries(out.subarray(0, end).toString().split("\r\n").map((l) => l.split(/:\s*/, 2)));
    const status = Number.parseInt(headers.Status ?? "200", 10);
    delete headers.Status;
    response.writeHead(status, headers).end(out.subarray(end + 4));
  }
}

/**
 * An OpenAI-compatible model. The prompt holds one tool call per line,
 * `CALL <name> <arguments>`; it makes them one after the other and then says
 * "done". It thinks for `ms` before each, as a real one does for longer: with
 * no time at all between two calls no look can tell them apart.
 */
export async function model(ms) {
  const requests = [];
  const { server, url } = await listen(async (request, response) => {
    if (request.method !== "POST") return answer(response, 200, { object: "list", data: [] });
    const asked = JSON.parse((await read(request)).toString());
    requests.push(asked);
    const text = (m) => (typeof m.content === "string" ? m.content : JSON.stringify(m.content?.map((p) => p.text).join("\n")));
    const at = asked.messages.findLastIndex((m) => m.role === "user" && /^CALL /m.test(text(m) ?? ""));
    const said = asked.messages.slice(at + 1);
    const calls = at < 0 || !asked.tools?.length ? [] : [...text(asked.messages[at]).matchAll(/^CALL (\S+) (.*)$/gm)];
    const call = calls[said.filter((m) => m.role === "tool").length];
    const delta = call
      ? {
          role: "assistant",
          tool_calls: [{ index: 0, id: `call_${requests.length}`, type: "function", function: { name: call[1], arguments: call[2] } }],
        }
      : { role: "assistant", content: "done" };
    await new Promise((done) => setTimeout(done, ms));
    response.writeHead(200, { "content-type": "text/event-stream" });
    const chunk = (choice, more = {}) =>
      response.write(
        `data: ${JSON.stringify({ id: "c", object: "chat.completion.chunk", created: 0, model: "m", choices: [{ index: 0, ...choice }], ...more })}\n\n`,
      );
    chunk({ delta, finish_reason: null });
    chunk(
      { delta: {}, finish_reason: call ? "tool_calls" : "stop" },
      { usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 } },
    );
    response.end("data: [DONE]\n\n");
  });
  return { server, url, requests };
}
