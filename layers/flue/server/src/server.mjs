#!/usr/bin/env node
// Warm Flue session service.
//
// One process per session: `start()` boots the Flue runtime once, then every
// prompt is a `POST /v1/prompt` on loopback. The runtime supervisor starts this
// from `services.json` and delivers work to it — there is no `flue run` per
// prompt, and the app root stays under `/lib` regardless of the session cwd.
import http from "node:http";
import { register } from "node:module";
import { pathToFileURL } from "node:url";
import { init } from "@flue/runtime";
import { start } from "@flue/runtime/node";
import { acpUpdateFromChunk, acpUpdatesFromChunks } from "./acp-updates.mjs";

const DEFAULT_LISTEN = "127.0.0.1:3583";
const DEFAULT_AGENT_MODULE_ROOTS = "/lib/node_modules";

const listen = process.env.FLUE_LISTEN ?? DEFAULT_LISTEN;
const [host, portText] = listen.split(":");
const port = Number(portText);
if (!host || !Number.isInteger(port)) {
  fail(`FLUE_LISTEN must be host:port, got ${JSON.stringify(listen)}`);
}

const agentModulePath = process.env.FLUE_AGENT_MODULE;
if (!agentModulePath) fail("FLUE_AGENT_MODULE is required");

register("./hooks.mjs", {
  parentURL: import.meta.url,
  data: {
    supportModuleUrl: new URL("./flue-modules.mjs", import.meta.url).href,
    fallbackParentUrls: (
      process.env.FLUE_AGENT_MODULE_ROOTS ?? DEFAULT_AGENT_MODULE_ROOTS
    )
      .split(":")
      .filter(Boolean)
      .map((root) => pathToFileURL(`${root}/__flue_resolve__.mjs`).href),
  },
});

const agents = collectAgents(await importModule(agentModulePath));
if (agents.length === 0) fail(`no exported agents in ${agentModulePath}`);

const db = process.env.FLUE_DB_MODULE
  ? await importAdapter(process.env.FLUE_DB_MODULE)
  : undefined;

const flue = await start({ agents, ...(db ? { db } : {}) });

const server = http.createServer((request, response) => {
  void handle(request, response).catch((error) => {
    respondError(response, error);
  });
});

server.listen(port, host, () => {
  log(
    `listening on ${host}:${port} agent=${agents[0].agentName ?? agents[0].name}`,
  );
});

for (const signal of ["SIGTERM", "SIGINT"]) {
  process.on(signal, () => {
    void shutdown();
  });
}

async function handle(request, response) {
  if (request.method === "GET" && requestPath(request) === "/healthz") {
    response.writeHead(200, { "content-type": "text/plain" });
    response.end("ok");
    return;
  }
  if (request.method !== "POST" || requestPath(request) !== "/v1/prompt") {
    response.writeHead(404, { "content-type": "application/json" });
    response.end(JSON.stringify({ ok: false, code: 404, output: "not found" }));
    return;
  }
  const body = await readJson(request);
  // Event-only work carries `data` with an empty message, so only the type is
  // checked here.
  if (typeof body.message !== "string") {
    throw new Error("message must be a string");
  }
  const agent = init(agents[0], {
    ...(body.conversationId ? { id: body.conversationId } : {}),
  });
  const chunks = [];
  const stream = requestAcceptsNdjson(request);
  try {
    const receipt = await agent.dispatch({
      message: body.message,
      ...(body.data === undefined ? {} : { initialData: body.data }),
    });
    if (stream) {
      startNdjson(response, 200);
    }
    const reply = await agent.read(receipt, {
      onEvent(chunk) {
        chunks.push(chunk);
        if (!stream) return;
        const update = acpUpdateFromChunk(chunk);
        if (update) writeNdjson(response, { update });
      },
    });
    const result = {
      ok: true,
      stopReason: "end_turn",
      output: reply.text,
      code: 0,
    };
    if (stream) {
      writeNdjson(response, result);
      response.end();
      return;
    }
    respondJson(response, 200, {
      ...result,
      updates: acpUpdatesFromChunks(chunks),
    });
  } catch (error) {
    const output = describe(error);
    log(`prompt failed: ${output}`);
    const result = {
      ok: false,
      stopReason: "error",
      output,
      code: 1,
    };
    if (stream && response.headersSent) {
      writeNdjson(response, result);
      response.end();
      return;
    }
    respondJson(response, 500, {
      ...result,
      updates: acpUpdatesFromChunks(chunks),
    });
  }
}

/** Exported agents: capitalized function exports, Flue's own agent rule. */
function collectAgents(module) {
  const agents = [];
  for (const [name, value] of Object.entries(module)) {
    if (typeof value !== "function") continue;
    if (name === "default" || /^[A-Z]/.test(name)) agents.push(value);
  }
  return agents;
}

async function importModule(modulePath) {
  try {
    return await import(pathToFileURL(modulePath).href);
  } catch (error) {
    fail(`cannot load ${modulePath}: ${describe(error)}`);
  }
}

/** A persistence adapter module (Agency's `db.ts`) default-exports the adapter. */
async function importAdapter(modulePath) {
  const module = await importModule(modulePath);
  const adapter = module.default ?? module.adapter;
  if (!adapter) fail(`${modulePath} does not export a persistence adapter`);
  return adapter;
}

function requestPath(request) {
  return (request.url ?? "/").split("?", 1)[0];
}

async function readJson(request) {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  return JSON.parse(Buffer.concat(chunks).toString("utf8"));
}

function requestAcceptsNdjson(request) {
  const accept = String(request.headers.accept ?? "");
  return accept.includes("application/x-ndjson");
}

function startNdjson(response, status) {
  response.writeHead(status, {
    "content-type": "application/x-ndjson",
    "cache-control": "no-cache",
    "x-accel-buffering": "no",
  });
}

function writeNdjson(response, record) {
  response.write(`${JSON.stringify(record)}\n`);
}

function respondJson(response, status, payload) {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify(payload));
}

function respondError(response, error) {
  const output = describe(error);
  log(`prompt failed: ${output}`);
  if (response.headersSent) {
    response.end();
    return;
  }
  respondJson(response, 500, {
    ok: false,
    stopReason: "error",
    output,
    code: 1,
    updates: [],
  });
}

async function shutdown() {
  server.close();
  try {
    await flue.stop();
  } catch (error) {
    log(`shutdown: ${describe(error)}`);
  }
  process.exit(0);
}

function describe(error) {
  return error instanceof Error ? (error.stack ?? error.message) : String(error);
}

function log(message) {
  console.error(`[flue-agent-server] ${message}`);
}

function fail(message) {
  log(message);
  process.exit(1);
}
