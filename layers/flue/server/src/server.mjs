#!/usr/bin/env node
// Warm Flue session service.
//
// One process per session: `start()` boots the Flue runtime once, then every
// prompt is a `POST /v1/prompt` on loopback. The runtime starts this
// from `services.json` and delivers work to it — there is no `flue run` per
// prompt, and the app root stays under `/lib` regardless of the session cwd.
import http from "node:http";
import { register } from "node:module";
import { pathToFileURL } from "node:url";
import { init, observe, setProvider } from "@flue/runtime";
import { resolveModel } from "@flue/runtime/internal";
import { start } from "@flue/runtime/node";
import { createProvider, envApiKeyAuth } from "@earendil-works/pi-ai";
import { openAICompletionsApi } from "@earendil-works/pi-ai/api/openai-completions.lazy";
import { acpUpdateFromChunk, acpUpdatesFromChunks } from "./acp-updates.mjs";
import { describeError } from "./describe-error.mjs";
import { createSubmissionChunkFilter } from "./submission-chunks.mjs";
import { installPortableHooks, loadModel } from "./portable-hooks.mjs";
import { loadProviderConfigs, registerProviders } from "./providers.mjs";
import { createSubmissionScope, scopeAdapter } from "./submission-scope.mjs";
import { contextWindowResolver, createUsageRouter } from "./usage.mjs";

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

// Expose the composed default model (harness.json `model`, written from the
// agent's `models.default`) as `FLUE_MODEL` before the agent module loads, so
// agents resolve the model from config. A session's own env wins.
const configuredModel = loadModel();
if (configuredModel && !process.env.FLUE_MODEL) {
  process.env.FLUE_MODEL = configuredModel;
}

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

// Sessions share one database; recovery must only touch this session's own
// instances (see submission-scope.mjs).
const submissionScope = createSubmissionScope(
  agents.map((agent) => agent.agentName ?? agent.name),
);
const db = process.env.FLUE_DB_MODULE
  ? scopeAdapter(
      await importAdapter(process.env.FLUE_DB_MODULE),
      submissionScope,
    )
  : undefined;

// Register the composed layer providers (`models.providers`) with Flue's Pi
// registry, so a layer's model ids resolve. Must run before any agent prompts.
registerProviders(loadProviderConfigs(), {
  setProvider,
  createProvider,
  envApiKeyAuth,
  openAICompletionsApi,
});

// Portable layer hooks run off the runtime's observation stream. Subscribe
// before start() so no early event is missed.
installPortableHooks(observe);

// Context-window usage: `turn` events carry the provider-reported tokens, which
// the dispatch/read API does not. Each prompt request listens for its own
// submission's updates (see usage.mjs). `resolveModel` comes from Flue's
// `internal` entry point: the public API has no way to read a model's context
// window from the runtime's provider registry.
const usage = createUsageRouter(contextWindowResolver(resolveModel));
observe(usage.handler);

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
  // Event-only work carries `context` with an empty prompt, so only the type is
  // checked here. An attach request (`submissionId`) replays no prompt.
  if (!body.submissionId && typeof body.prompt !== "string") {
    throw new Error("prompt must be a string");
  }
  const agent = init(agents[0], {
    ...(body.conversationId ? { id: body.conversationId } : {}),
  });
  submissionScope.claim(agent.id);
  const chunks = [];
  const usageUpdates = [];
  const stream = requestAcceptsNdjson(request);
  let receipt;
  let stopUsage = () => {};
  try {
    if (stream) {
      startNdjson(response, 200);
    }
    // `submissionId` re-attaches to an already-admitted submission; otherwise
    // admit one. A stable `idempotencyKey` makes a runtime re-delivery after a
    // restart an exact replay rather than a duplicate submission, so `read`
    // attaches to the work that was already accepted.
    receipt = body.submissionId
      ? {
          submissionId: body.submissionId,
          ...(body.uid ? { uid: body.uid } : {}),
        }
      : await agent.dispatch({
          message: body.prompt,
          ...(body.context === undefined ? {} : { initialData: body.context }),
          ...(body.idempotencyKey ? { idempotencyKey: body.idempotencyKey } : {}),
        });
    // Stream the receipt before awaiting settlement so the runtime can persist
    // it and re-attach if the connection drops.
    if (stream) {
      writeNdjson(response, { receipt });
    }
    stopUsage = usage.listen(receipt.submissionId, (update) => {
      if (!stream) usageUpdates.push(update);
      else if (!response.writableEnded) writeNdjson(response, { update });
    });
    // `read()` replays the conversation from its origin: keep this
    // submission's chunks, each once, and on a re-delivery only those after
    // the runtime's `after` (see submission-chunks.mjs).
    const ownChunk = createSubmissionChunkFilter(receipt.submissionId, {
      after: body.after,
    });
    const reply = await agent.read(receipt, {
      onEvent(chunk) {
        if (!ownChunk(chunk)) return;
        chunks.push(chunk);
        if (!stream) return;
        const update = acpUpdateFromChunk(chunk);
        // `cursor` is what the runtime sends back as `after` if this
        // connection breaks before the submission settles.
        if (update) {
          writeNdjson(response, {
            update,
            ...(chunk.position ? { cursor: chunk.position } : {}),
          });
        }
      },
    });
    const result = {
      ok: true,
      stopReason: "end_turn",
      output: reply.text,
      code: 0,
      ...(receipt ? { receipt } : {}),
    };
    if (stream) {
      writeNdjson(response, result);
      response.end();
      return;
    }
    respondJson(response, 200, {
      ...result,
      updates: [...acpUpdatesFromChunks(chunks), ...usageUpdates.slice(-1)],
    });
  } catch (error) {
    const output = describeError(error);
    log(`prompt failed: ${output}`);
    const result = {
      ok: false,
      stopReason: "error",
      output,
      code: 1,
      ...(receipt ? { receipt } : {}),
    };
    if (stream && response.headersSent) {
      writeNdjson(response, result);
      response.end();
      return;
    }
    respondJson(response, 500, {
      ...result,
      updates: [...acpUpdatesFromChunks(chunks), ...usageUpdates.slice(-1)],
    });
  } finally {
    stopUsage();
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
    fail(`cannot load ${modulePath}: ${describeError(error)}`);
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
  const output = describeError(error);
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
    log(`shutdown: ${describeError(error)}`);
  }
  process.exit(0);
}

function log(message) {
  console.error(`[flue-agent-server] ${message}`);
}

function fail(message) {
  log(message);
  process.exit(1);
}
