// The `pile` layer in a real session: rig-runtime, its sandbox, OpenCode and
// `pile-session`, with a small Pile and a scripted model beside them
// (fakes.mjs). Makes the calls the real Pile makes, with a scoped token.
//
// Run it with scripts/test-pile-layer.sh, which builds what it needs.
//
//   node tests/pile/session.mjs                 the test
//   node tests/pile/session.mjs --cost 5000     what a snapshot costs in a
//                                               repository with 5000 files
//
// Reads: RIG_BIN, RIG_RUNTIME_BIN, PILE_AGENT (the exported agent).

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { closeSync, mkdirSync, mkdtempSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { git, model, ORG, Pile, REPO, THREAD } from "./fakes.mjs";

const { RIG_BIN: RIG, RIG_RUNTIME_BIN: RUNTIME, PILE_AGENT: AGENT } = process.env;
assert(RIG && RUNTIME && AGENT, "RIG_BIN, RIG_RUNTIME_BIN and PILE_AGENT are needed");
const cost = process.argv[2] === "--cost" ? Number(process.argv[3]) : 0;
const WORKDIR = "/home/agent/workdir";
const TOKEN_PATH = "/home/agent/uploads/pile/token";

const state = mkdtempSync(join(tmpdir(), "rig-pile-"));
const say = (text) => console.log(`==> ${text}`);
const wait = (ms) => new Promise((done) => setTimeout(done, ms));
/** Every token a Turn had. None may be anywhere but in the file it is read from. */
const tokens = [];

async function until(what, check, ms = 60_000) {
  const end = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > end) throw new Error(`waited too long for ${what}`);
    await wait(50);
  }
}

// --- a repository, Pile and the model --------------------------------------

mkdirSync(join(state, "git", ORG), { recursive: true });
const seed = join(state, "seed");
mkdirSync(seed);
git(state, ["init", "-q", "-b", "main", seed]);
writeFileSync(join(seed, "shop.txt"), "one\ntwo\nthree\n");
writeFileSync(join(seed, ".gitignore"), "ignored/\n");
for (let i = 0; i < cost; i++) {
  const dir = join(seed, "src", `part${i % 100}`);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, `file${i}.txt`), `${`line of file ${i}\n`.repeat(100)}`);
}
git(seed, ["add", "-A"]);
git(seed, ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "first"]);
git(state, ["clone", "-q", "--bare", seed, join(state, "git", ORG, "shop.git")]);
git(join(state, "git", ORG, "shop.git"), ["config", "http.receivepack", "true"]);

const pile = await new Pile(join(state, "git")).start();
const THINKS = 150;
const llm = await model(THINKS);

// --- the runtime -----------------------------------------------------------

const port = await new Promise((done) => {
  const s = createServer().listen(0, "127.0.0.1", () => {
    const { port } = s.address();
    s.close(() => done(port));
  });
});
const url = `http://127.0.0.1:${port}`;
const admin = randomBytes(16).toString("hex");
const env = {
  ...process.env,
  RIG_DATA_DIR: join(state, "data"),
  XDG_CONFIG_HOME: join(state, "config"),
  RIG_RUNTIME_TOKEN: admin,
  RIG_RUNTIME_PORT: String(port),
  RIG_RUNTIME_PLAIN: "1",
  NO_COLOR: "1",
  DO_NOT_TRACK: "1",
};
execFileSync(RIG, ["agent", "import", AGENT], { env, stdio: "inherit" });
const log = join(state, "runtime.log");
const out = openSync(log, "w");
const runtime = spawn(RUNTIME, { env, stdio: ["ignore", out, out] });
closeSync(out);

let failed = true;
async function stop() {
  runtime.kill("SIGTERM");
  await Promise.race([new Promise((done) => runtime.once("exit", done)), wait(10_000)]);
  runtime.kill("SIGKILL");
  if (failed) console.error(readFileSync(log, "utf8").split("\n").slice(-60).join("\n"));
  if (process.env.PILE_KEEP) say(`kept ${state}`);
  else {
    execFileSync("chmod", ["-R", "u+rwx", state]);
    rmSync(state, { recursive: true, force: true });
  }
  process.exit(failed ? 1 : 0);
}

let token;
async function call(method, path, body, status = [200, 201, 202, 204]) {
  const raw = typeof body === "string";
  const r = await fetch(`${url}/v1/${path}`, {
    method,
    headers: { authorization: `Bearer ${token}`, ...(body && !raw && { "content-type": "application/json" }) },
    body: raw || !body ? body : JSON.stringify(body),
  });
  const text = await r.text();
  if (![status].flat().includes(r.status)) throw new Error(`${method} ${path}: ${r.status} ${text}`);
  return text.startsWith("{") || text.startsWith("[") ? JSON.parse(text) : text;
}

/** An ACP connection, as Pile makes one. */
class Acp {
  id = 0;
  waits = new Map();
  heard = [];

  static async open(as = token) {
    const acp = new Acp();
    acp.ws = new WebSocket(`${url.replace("http", "ws")}/v1/acp`, { headers: { authorization: `Bearer ${as}` } });
    await new Promise((done, no) => {
      acp.ws.onopen = done;
      acp.ws.onerror = () => no(new Error("the ACP connection was refused"));
    });
    acp.ws.onmessage = ({ data }) => acp.hear(JSON.parse(data));
    await acp.ask("initialize", { protocolVersion: 1, clientInfo: { name: "pile", version: "0" }, clientCapabilities: {} });
    return acp;
  }

  hear(m) {
    if (m.id !== undefined && !m.method) {
      const { done, no } = this.waits.get(m.id);
      return m.error ? no(Object.assign(new Error(m.error.message), m.error)) : done(m.result);
    }
    if (m.method === "session/request_permission") {
      const { optionId } = m.params.options.find((o) => o.kind.startsWith("allow"));
      return this.ws.send(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: { outcome: { outcome: "selected", optionId } } }));
    }
    this.heard.push({ ...m, at: performance.now() });
  }

  ask(method, params) {
    const id = ++this.id;
    const answered = new Promise((done, no) => this.waits.set(id, { done, no }));
    this.ws.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    return answered;
  }

  load(sessionId, rig = {}) {
    const params = { sessionId, cwd: WORKDIR, mcpServers: [], _meta: { rig: { resume: true, ...rig } } };
    return this.ask("session/load", params);
  }

  updates() {
    return this.heard.filter((m) => m.method === "session/update");
  }
}

/** One Turn the way Pile runs it: its own token, then the prompt. */
async function turn(acp, session, calls, { author, fault = null, meanwhile } = {}) {
  const id = randomUUID();
  pile.turn = id;
  pile.token = `pile_${randomBytes(20).toString("hex")}`;
  pile.fault = fault;
  tokens.push(pile.token);
  await call("POST", `sessions/${session}/files?path=pile/token`, pile.token);
  const text = ["Do this.", ...calls.map(([name, args]) => `CALL ${name} ${JSON.stringify(args)}`)].join("\n");
  const from = performance.now();
  const asked = acp.ask("session/prompt", {
    sessionId: session,
    prompt: [{ type: "text", text }],
    _meta: { rig: { turnId: id, ...(author && { author }) } },
  });
  await meanwhile?.(id);
  const { stopReason } = await asked;
  const ended = performance.now();
  // What still comes for this Turn would be refused.
  pile.turn = null;
  const mine = acp.updates().filter((m) => (m.params._meta?.turnId ?? m.params.update._meta?.turnId) === id);
  const tools = mine.map((m) => ({ ...m.params.update, at: m.at })).filter((u) => u.sessionUpdate.startsWith("tool_call"));
  return { id, stopReason, took: ended - from, ended, mine, tools, marks: pile.marks.filter((m) => m.turn === id) };
}

/** The ids of the calls of a Turn, in order. */
const ids = (t) => [...new Set(t.tools.map((u) => u.toolCallId))];
const shell = (command) => ["shell", { command, description: "a step" }];

async function test() {
  await until("the runtime", () => fetch(`${url}/healthz`).then((r) => r.ok, () => false));

  // Pile's token is not the administrator's.
  const mint = (...args) =>
    execFileSync(RIG, ["token", "mint", "--runtime", url, ...args], { env, encoding: "utf8" }).match(/rigjwt1\.\S+/)[0];
  const pileScopes = ["--scope", "session:create", "--scope", "acp", "--scope", "upload", "--agent", "pile-demo"];
  token = mint("--label", "pile", ...pileScopes);
  const other = mint("--label", "other", ...pileScopes);

  say("start a session, before there is a token");
  const body = (name, more) => ({
    name,
    agent: "pile-demo",
    guestWorkdir: WORKDIR,
    env: {
      OPENROUTER_API_KEY: "sk-fake",
      OPENCODE_CONFIG_CONTENT: JSON.stringify({ providers: { openrouter: { settings: { baseURL: `${llm.url}/v1` } } } }),
      ...more,
    },
  });
  const inPile = {
    PILE_URL: pile.url,
    PILE_ORG: ORG,
    PILE_THREAD: THREAD,
    PILE_MCP: `${pile.url}/mcp/${ORG}`,
    PILE_TOKEN_FILE: TOKEN_PATH,
    GIT_CONFIG_COUNT: "1",
    GIT_CONFIG_KEY_0: `http.${pile.url}/.proactiveAuth`,
    GIT_CONFIG_VALUE_0: "basic",
  };
  const start = async (name, more) => {
    const { id } = await call("POST", "sessions", body(name, more));
    await until("the session", async () => {
      const { status } = await call("GET", `sessions/${id}`);
      assert.notEqual(status, "failed");
      return status !== "creating";
    }, 180_000);
    return id;
  };
  const lists = () => pile.asked.filter((a) => a.says === "tools/list").map(({ good, nobody }) => ({ good, nobody }));
  const session = await start("pile-test", inPile);
  assert.equal((await call("GET", "sessions/by-name/pile-test")).id, session);

  const acp = await Acp.open();
  await acp.load(session, { after: 0 });

  say("a Turn that clones");
  const clone = shell(`git clone -q ${pile.url}/${ORG}/shop.git shop && ls shop`);
  const first = await turn(acp, session, [clone]);
  assert.equal(first.stopReason, "end_turn");
  assert.equal(pile.file(first.marks.at(-1).mark.repos[0].tree, "shop.txt"), "one\ntwo\nthree");
  const seen = position(acp);
  assert.deepEqual(lists(), [{ good: false, nobody: true }], "the harness had the real list at its start");

  if (cost) return measure(acp, session, start, inPile, clone);

  say("a second Turn with another token: edits, a push and the Thread's tools");
  const leaks = watchProcesses();
  const author = { id: "u-1", name: "Ada" };
  const second = await turn(
    acp,
    session,
    [
      shell("sed -i s/two/2/ shop/shop.txt"),
      ["edit", { path: "shop/shop.txt", oldString: "three", newString: "drei\nvier" }],
      shell("cd shop && git switch -q -c work && git -c user.name=a -c user.email=a@example.com commit -qam work && git push -q origin work"),
      ["execute", { code: 'return await tools["pile"].note({ text: "hello" })' }],
      shell("cd shop && printf 'last\\n' > last.txt && printf 'KEY=x\\n' > .env && mkdir ignored && echo x > ignored/x"),
    ],
    { author },
  );
  leaks();
  assert.equal(second.stopReason, "end_turn");
  const [sed, edit, push, , last] = ids(second);
  const { marks } = second;
  assert.deepEqual(marks.map((m) => m.n), marks.map((_, i) => i + 1));
  // Before the first call, and after each one that changed something.
  assert.deepEqual(marks.map((m) => m.mark.calls), [[], [sed], [edit], [push], [last]]);
  const text = marks.map((m) => pile.file(m.mark.repos[0].tree, "shop.txt").split("\n").join(" "));
  assert.deepEqual(text, ["one two three", "one 2 three", "one 2 drei vier", "one 2 drei vier", "one 2 drei vier"]);
  assert.deepEqual(marks[2].mark.edits, [{ call: edit, repo: REPO, path: "shop.txt", line: 3, text: "drei\nvier\n" }]);
  assert.equal(marks[3].mark.repos[0].head, git(pile.repo, ["rev-parse", "work"]), "the push, with this Turn's token");
  // The last call has its look before the Turn is said to be over.
  assert(marks[4].at < second.ended);
  assert.equal(pile.file(marks[4].mark.repos[0].tree, "last.txt"), "last");
  assert.deepEqual(marks[4].mark.repos[0].left_out, [{ path: ".env", why: "secret" }]);
  assert.throws(() => pile.file(marks[4].mark.repos[0].tree, ".env"));
  assert.deepEqual(pile.called.map((c) => [c.turn, c.name, c.arguments]), [[second.id, "note", { text: "hello" }]]);
  const refused = pile.asked.filter((a) => !a.good && a.turn === second.id);
  assert.deepEqual(refused, [], "no request of the second Turn had the first one's token");

  say("read on from a position, and who wrote the prompt");
  const all = acp.updates().map((m) => m.params._meta.position);
  assert(all.every((p, i) => i === 0 || p > all[i - 1]));
  const reader = await Acp.open();
  const loaded = await reader.load(session, { after: seen });
  assert.equal(loaded._meta.rig.position, position(acp));
  assert.deepEqual(strip(reader.updates()), strip(acp.updates().filter((m) => m.params._meta.position > seen)));
  const prompt = reader.updates()[0].params;
  assert.equal(prompt.update.sessionUpdate, "user_message_chunk");
  assert.deepEqual(prompt.update._meta.author, author);
  assert(reader.updates().every((m) => m.params._meta.turnId === second.id));
  reader.ws.close();

  say("a Pile that refuses, cuts the line or does not answer");
  for (const [fault, limit] of [["refuse", 1500], ["cut", 6500], ["hang", 6500]]) {
    const t = await turn(acp, session, [shell(`echo ${fault} >> shop/shop.txt`), shell("true")], { fault });
    assert.equal(t.stopReason, "end_turn");
    assert.equal(t.marks.length, 0);
    const done = t.tools.findLast((u) => u.status === "completed").at;
    const working = Math.round(done - (t.ended - t.took));
    say(`  ${fault}: the calls took ${working} ms, the end of the Turn ${Math.round(t.ended - done)} ms more`);
    // Two calls and two thoughts; nothing here waits for Pile.
    assert(working < 2000, "the agent waited for a snapshot");
    assert(t.ended - done < limit + 2 * THINKS);
  }
  // What was not sent is in the next Turn's first look.
  const after = await turn(acp, session, [shell("echo again >> shop/shop.txt")]);
  assert.deepEqual(after.marks.map((m) => m.mark.calls), [[], ids(after)]);
  assert.match(pile.file(after.marks[0].mark.repos[0].tree, "shop.txt"), /refuse\ncut\nhang$/);

  say("a Turn that is cancelled");
  const cancelled = await turn(acp, session, [shell("echo half > shop/half.txt; sleep 60; echo no > shop/no.txt")], {
    meanwhile: async (turnId) => {
      await until("the call", () => acp.updates().some((m) => m.params._meta.turnId === turnId && m.params.update.status === "in_progress"));
      await wait(300);
      const by = await Acp.open();
      await by.ask("_rig/cancel_turn", { sessionId: session, turnId });
      by.ws.close();
    },
  });
  assert.equal(cancelled.stopReason, "cancelled");
  assert(cancelled.took < 10_000);
  assert.deepEqual(cancelled.marks.at(-1).mark.calls, ids(cancelled));
  assert.equal(pile.file(cancelled.marks.at(-1).mark.repos[0].tree, "half.txt"), "half");

  say("what the scoped tokens reach");
  assert.deepEqual((await call("GET", "sessions")).map?.((s) => s.id) ?? [session], [session]);
  await call("GET", `transcripts/${session}`, undefined, [401, 403]);
  const mine = token;
  token = other;
  await call("GET", `sessions/${session}`, undefined, [401, 403, 404]);
  await call("GET", "sessions/by-name/pile-test", undefined, [401, 403, 404]);
  await call("POST", `sessions/${session}/files?path=pile/token`, "x", [401, 403, 404]);
  const stranger = await Acp.open();
  await assert.rejects(stranger.load(session, { after: 0 }));
  await assert.rejects(stranger.ask("session/prompt", { sessionId: session, prompt: [{ type: "text", text: "hi" }] }));
  await assert.rejects(stranger.ask("_rig/cancel_turn", { sessionId: session, turnId: second.id }));
  stranger.ws.close();
  token = mine;

  say("an older Pile, that tells nobody what its tools are");
  pile.open = false;
  pile.asked = [];
  const older = await start("older", inPile);
  await acp.load(older, { after: 0 });
  await turn(acp, older, [shell("true")]);
  await until("the list with a token", () => lists().some((l) => l.good));
  assert.deepEqual(lists()[0], { good: false, nobody: false });
  const note = ["execute", { code: 'return await tools["pile"].note({ text: "late" })' }];
  const late = await turn(acp, older, [note]);
  const called = pile.called.filter((c) => c.turn === late.id).map((c) => [c.name, c.arguments]);
  assert.deepEqual(called, [["note", { text: "late" }]]);
  pile.open = true;

  say("the same image without Pile");
  const alone = await start("alone", {});
  await acp.load(alone);
  const quiet = await turn(acp, alone, [shell("echo hi")]);
  assert.equal(quiet.stopReason, "end_turn");
  assert.equal(quiet.marks.length, 0);
  const said = quiet.mine.filter((m) => m.params.update.sessionUpdate === "agent_message_chunk").at(-1).at;
  assert(quiet.ended - said < 1000, "nothing holds the end of a Turn");

  say("no token is in a transcript, a log, a home or a checkout");
  const kept = files(state);
  assert(kept.some((f) => f.endsWith("/uploads/pile/token")) && kept.some((f) => f.endsWith("rigdb.sqlite")));
  for (const file of kept) {
    const bytes = readFileSync(file);
    for (const t of tokens) {
      if (!bytes.includes(t)) continue;
      assert(file.endsWith("/uploads/pile/token"), `a token is in ${file}`);
    }
  }
}

/** The highest position a connection has heard of. */
const position = (acp) => Math.max(...acp.updates().map((m) => m.params._meta.position));
const strip = (updates) => updates.map((m) => m.params);

/** Every file below `dir`, databases and git objects as they are on the disk. */
function files(dir) {
  if (dir.endsWith("/data/store") || dir.endsWith("/nix/work/work")) return []; // packages; overlayfs's own, closed
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const path = join(dir, e.name);
    return e.isDirectory() ? files(path) : e.isFile() ? [path] : [];
  });
}

/** Looks at every process until it is called; no command and no environment may hold a token. */
function watchProcesses() {
  let looks = 0;
  const found = new Set();
  const look = () => {
    looks++;
    for (const pid of readdirSync("/proc").filter((p) => /^\d+$/.test(p))) {
      for (const what of ["cmdline", "environ"]) {
        try {
          const text = readFileSync(`/proc/${pid}/${what}`, "latin1");
          if (tokens.some((t) => text.includes(t))) found.add(`${what}: ${text.replaceAll("\0", " ").slice(0, 200)}`);
        } catch {
          // It ended, or it is somebody else's.
        }
      }
    }
  };
  const timer = setInterval(look, 10);
  return () => {
    clearInterval(timer);
    assert(looks > 10, "too few looks at the processes");
    assert.deepEqual([...found], []);
  };
}

/** The same Turns with and without snapshots, in a repository with `cost` files. */
async function measure(acp, session, start, inPile, clone) {
  const { PILE_THREAD: _, ...noThread } = inPile;
  const without = await start("without", noThread);
  await acp.load(without);
  await turn(acp, without, [clone]);
  const CALLS = 20;
  const middle = (all) => all.toSorted((a, b) => a - b)[Math.floor(all.length / 2)];
  const print = (what, all) =>
    say(`${what}: ${Math.round(middle(all))} ms (${Math.round(Math.min(...all))} to ${Math.round(Math.max(...all))}, ${all.length} times)`);
  const calls = (round) => Array.from({ length: CALLS }, (_, i) => shell(`echo ${round} >> shop/src/part${i}/file${i}.txt`));
  const took = { with: [], without: [] };
  const [arrives, ends, sizes] = [[], [], []];
  for (let round = 0; round < 5; round++) {
    const off = await turn(acp, without, calls(round));
    const on = await turn(acp, session, calls(round));
    assert.equal(off.marks.length, 0);
    const lastSaid = (t) => t.mine.filter((m) => m.params.update.sessionUpdate === "agent_message_chunk").at(-1).at;
    const begins = (t) => t.ended - t.took;
    took.with.push(lastSaid(on) - begins(on));
    took.without.push(lastSaid(off) - begins(off));
    ends.push(on.ended - lastSaid(on) - (off.ended - lastSaid(off)));
    for (const m of on.marks.slice(1)) {
      const done = on.tools.findLast((u) => u.status === "completed" && u.toolCallId === m.mark.calls.at(-1));
      if (done) arrives.push(m.at - done.at);
      sizes.push(m.bytes);
    }
    say(`round ${round + 1}: ${on.marks.length} snapshots, calls in each: ${on.marks.map((m) => m.mark.calls.length).join(" ")}`);
  }
  say(`${cost} files, ${CALLS} calls in a Turn, ${THINKS} ms between two calls`);
  print("a Turn's calls without snapshots", took.without);
  print("a Turn's calls with snapshots", took.with);
  print("from the end of a call until its snapshot is stored", arrives);
  print("the end of a Turn waits longer by", ends);
  say(`bytes of a snapshot: ${middle(sizes)}`);
}

try {
  await test();
  failed = false;
  say("ok");
} catch (error) {
  console.error(error);
}
await stop();
