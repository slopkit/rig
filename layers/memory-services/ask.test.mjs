// node --test layers/memory-services
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  NO_MEMORY,
  ask,
  config,
  generationOf,
  handle,
  isEarlierWindow,
  sessionName,
  storeSlug,
} from "./ask.mjs";

const HOUR = 3600;
const NOW = Date.parse("2026-12-19T14:37:00Z");

function cfg(over = {}) {
  return {
    ...config({
      MEM_SYSTEM: "tiered",
      MEM_REMOTE: "https://gitlab.example/slopkit/kit-memory-tiered.git",
      MEM_ASK_RUNTIME_URL: "http://runtime.example",
      MEM_ASK_TOKEN: "jwt",
      MEM_ROLE: "developer",
    }),
    ...over,
  };
}

/** A runtime with named sessions; `reply(id, text)` answers each prompt. */
function fakeRuntime({ sessions = [], reply = () => "an answer", failNew } = {}) {
  const log = [];
  let next = 1;
  const connect = async () => ({
    async call(method, params) {
      log.push([method, params]);
      if (method === "session/list") {
        return { sessions: sessions.filter((s) => !s.closed).map(({ id, title }) => ({ sessionId: id, title })) };
      }
      if (method === "session/new") {
        if (failNew) {
          const raced = failNew();
          if (raced) sessions.push(raced);
          throw new Error(`session name '${params._meta.rig.name}' already exists`);
        }
        const id = `s${next++}`;
        sessions.push({ id, title: params._meta.rig.name });
        return { sessionId: id };
      }
      if (method === "session/close") {
        sessions.find((s) => s.id === params.sessionId).closed = true;
      }
      return {};
    },
    async prompt(id, text) {
      log.push(["prompt", id, text]);
      return reply(id, text);
    },
    close() {
      log.push(["close"]);
    },
  });
  return { connect, log, sessions };
}

const deps = (runtime, dumps = ['{"system":"tiered"}']) => ({
  connect: runtime.connect,
  dump: async () => dumps.shift() ?? '{"system":"tiered"}',
  now: () => NOW,
  sleep: async () => {},
});

test("a store's sessions are named by the refresh window they start in", () => {
  const slug = storeSlug("https://gitlab.example/slopkit/kit-memory-tiered.git", "tiered");
  assert.equal(slug, "slopkit-kit-memory-tiered");
  assert.equal(sessionName(slug, NOW, HOUR), "memory-ask-slopkit-kit-memory-tiered-202612191400");
  assert.equal(sessionName(slug, NOW, 15 * 60), "memory-ask-slopkit-kit-memory-tiered-202612191430");
  assert.equal(storeSlug("", "flat-wiki"), "flat-wiki");
  const current = sessionName(slug, NOW, HOUR);
  assert.ok(isEarlierWindow("memory-ask-slopkit-kit-memory-tiered-202612191300", slug, current));
  assert.ok(!isEarlierWindow(current, slug, current));
  assert.ok(!isEarlierWindow("memory-ask-slopkit-kit-memory-tiered-x-202612191300", slug, current));
  assert.ok(!isEarlierWindow("memory-ask-other-202612191300", slug, current));
  // A replacement generation belongs to its window.
  assert.ok(isEarlierWindow("memory-ask-slopkit-kit-memory-tiered-202612191300-2", slug, current));
  assert.ok(!isEarlierWindow(`${current}-2`, slug, current));
  assert.equal(generationOf(current, current), 1);
  assert.equal(generationOf(`${current}-3`, current), 3);
  assert.equal(generationOf(`${current}-1`, current), 0);
  assert.equal(generationOf(`${current}-x`, current), 0);
  assert.equal(generationOf("memory-ask-slopkit-kit-memory-tiered-202612191300", current), 0);
});

test("a failed session is stopped and replaced by the next generation", async () => {
  const name = "memory-ask-slopkit-kit-memory-tiered-202612191400";
  // A real list still shows a stopped session, so the fake keeps it listed.
  const sessions = [{ id: "dead", title: name }];
  const runtime = fakeRuntime({
    sessions,
    reply: (id) => {
      if (id === "dead") throw new Error("ACP request cancelled");
      return "an answer";
    },
  });
  const listed = runtime.connect;
  runtime.connect = async () => {
    const acp = await listed();
    const call = acp.call.bind(acp);
    acp.call = async (method, params) => {
      if (method === "session/list") {
        return { sessions: sessions.map(({ id, title }) => ({ sessionId: id, title })) };
      }
      return call(method, params);
    };
    return acp;
  };
  const out = await ask("Why?", cfg(), deps(runtime, ["MEMORY"]));
  assert.deepEqual(out, { answer: "an answer" });
  assert.deepEqual(
    runtime.log.filter(([m]) => m === "session/close").map(([, p]) => p.sessionId),
    ["dead"],
  );
  const created = runtime.log.find(([m]) => m === "session/new")[1];
  assert.equal(created._meta.rig.name, `${name}-2`);
  const prompts = runtime.log.filter(([m]) => m === "prompt").map(([, id, text]) => [id, text.slice(0, 20)]);
  assert.equal(prompts[0][0], "dead");
  assert.equal(prompts[1][0], "s1");
  assert.match(prompts[1][1], /^You are memory-ask/);
  assert.equal(prompts[2][0], "s1");

  // The next ask goes straight to generation 2.
  runtime.log.length = 0;
  assert.deepEqual(await ask("Again?", cfg(), deps(runtime)), { answer: "an answer" });
  assert.deepEqual(runtime.log.filter(([m]) => m === "prompt").map(([, id]) => id), ["s1"]);
});

test("the first ask of a window loads the memory, then closes earlier windows", async () => {
  const runtime = fakeRuntime({
    sessions: [
      { id: "old", title: "memory-ask-slopkit-kit-memory-tiered-202612191300" },
      { id: "other", title: "memory-ask-somewhere-else-202612191300" },
    ],
  });
  const out = await ask("Which port does the relay use?", cfg(), deps(runtime, ["---\nkind: note\nid: relay-port\n---\n\nport 8787\n"]));
  assert.deepEqual(out, { answer: "an answer" });
  const prompts = runtime.log.filter(([m]) => m === "prompt");
  assert.equal(prompts.length, 2);
  assert.match(prompts[0][2], /<memory>\n---\nkind: note\nid: relay-port\n---\n\nport 8787\n\n<\/memory>/);
  assert.match(prompts[1][2], /^Question from the developer agent:\nWhich port does the relay use\?/);
  const created = runtime.log.find(([m]) => m === "session/new")[1];
  assert.equal(created._meta.rig.agent, "memory-ask");
  // The guest root is read-only: only the agent home's workdir can be created.
  assert.equal(created.cwd, "/home/agent/workdir");
  assert.deepEqual(created._meta.rig.workdir, { kind: "persistent", name: "memory-ask" });
  assert.equal(created._meta.rig.name, "memory-ask-slopkit-kit-memory-tiered-202612191400");
  assert.deepEqual(
    runtime.log.filter(([m]) => m === "session/close").map(([, p]) => p.sessionId),
    ["old"],
  );
  assert.deepEqual(runtime.log.at(-1), ["close"]);
});

test("a later ask in the window reuses the session and sends only the question", async () => {
  const runtime = fakeRuntime({
    sessions: [{ id: "live", title: "memory-ask-slopkit-kit-memory-tiered-202612191400" }],
  });
  let dumped = 0;
  const out = await ask("Why?", cfg(), { ...deps(runtime), dump: async () => (dumped++, "{}") });
  assert.deepEqual(out, { answer: "an answer" });
  assert.equal(dumped, 0);
  assert.deepEqual(
    runtime.log.filter(([m]) => m === "prompt").map(([, id]) => id),
    ["live"],
  );
  assert.ok(!runtime.log.some(([m]) => m === "session/new"));
});

test("losing the race to create the session asks the winner's", async () => {
  const runtime = fakeRuntime({
    failNew: () => ({ id: "winner", title: "memory-ask-slopkit-kit-memory-tiered-202612191400" }),
  });
  const out = await ask("Why?", cfg(), deps(runtime));
  assert.deepEqual(out, { answer: "an answer" });
  assert.deepEqual(
    runtime.log.filter(([m]) => m === "prompt").map(([, id, text]) => [id, text.startsWith("Question")]),
    [["winner", true]],
  );
});

test("a session that still has no memory is loaded by the asker", async () => {
  let loaded = false;
  const runtime = fakeRuntime({
    sessions: [{ id: "empty", title: "memory-ask-slopkit-kit-memory-tiered-202612191400" }],
    reply: (_id, text) => {
      if (text.includes("<memory>")) {
        loaded = true;
        return "READY";
      }
      return loaded ? "from memory" : NO_MEMORY;
    },
  });
  const out = await ask("Why?", cfg(), deps(runtime));
  assert.deepEqual(out, { answer: "from memory" });
  assert.equal(runtime.log.filter(([m]) => m === "prompt").length, 4);
});

test("ask refuses what it cannot do without touching the runtime", async () => {
  const runtime = fakeRuntime();
  assert.deepEqual(await ask("Why?", cfg({ system: "none" }), deps(runtime)), {
    error: "this session has no memory to ask",
  });
  assert.match((await ask("Why?", cfg({ token: "" }), deps(runtime))).error, /not configured/);
  assert.deepEqual(await ask("  ", cfg(), deps(runtime)), { error: "ask needs a question" });
  assert.equal(runtime.log.length, 0);
});

test("a failure is the tool's error text, not a thrown exception", async () => {
  const out = await ask("Why?", cfg(), {
    ...deps(fakeRuntime()),
    dump: async () => {
      throw new Error("the memory is 900000 characters");
    },
  });
  assert.deepEqual(out, { error: "ask failed: the memory is 900000 characters" });
});

test("MCP: initialize, tools/list, tools/call, notifications", async () => {
  const c = cfg();
  const init = await handle({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-03-26" } }, c);
  assert.equal(init.result.protocolVersion, "2025-03-26");
  assert.deepEqual(init.result.capabilities, { tools: {} });
  const list = await handle({ jsonrpc: "2.0", id: 2, method: "tools/list" }, c);
  assert.deepEqual(list.result.tools.map((t) => t.name), ["ask"]);
  assert.equal(await handle({ jsonrpc: "2.0", method: "notifications/initialized" }, c), null);
  const call = await handle(
    { jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "ask", arguments: { question: "Why?" } } },
    c,
    deps(fakeRuntime()),
  );
  assert.deepEqual(call.result, { content: [{ type: "text", text: "an answer" }], isError: false });
  const unknown = await handle({ jsonrpc: "2.0", id: 4, method: "tools/call", params: { name: "grep" } }, c);
  assert.equal(unknown.error.code, -32602);
});
