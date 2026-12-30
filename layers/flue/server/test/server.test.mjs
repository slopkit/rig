// Smoke tests for the warm Flue session service.
//
// Run against a built session root (the flake check) or the checkout:
//   FLUE_AGENT_SERVER_BIN=$root/bin/flue-agent-server \
//   FLUE_AGENT_SERVER_SRC=$root/lib/layers/flue/server/src \
//   FLUE_AGENT_SERVER_MODULES=$root/lib/node_modules node --test test/
//
// `FLUE_AGENT_SERVER_MODULES` is the `node_modules` an agent package resolves
// `@flue/*` from — the fixture stands in for `@slopkit/agency` in a separate
// Nix store path, which is the case the resolve fallback exists for.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const serverRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const srcDir = process.env.FLUE_AGENT_SERVER_SRC ?? join(serverRoot, "src");
const agentModules =
  process.env.FLUE_AGENT_SERVER_MODULES ?? join(serverRoot, "node_modules");
const serverBin = process.env.FLUE_AGENT_SERVER_BIN;
const listen = `127.0.0.1:${process.env.FLUE_TEST_PORT ?? "3584"}`;

const agentModulePath = writeFixture();

const { createHooks } = await import(
  pathToFileURL(join(srcDir, "hooks.mjs")).href
);
registerHooks(
  createHooks({
    supportModuleUrl: pathToFileURL(join(srcDir, "flue-modules.mjs")).href,
    fallbackParentUrls: [
      pathToFileURL(join(agentModules, "__flue_resolve__.mjs")).href,
    ],
  }),
);

test("loads a TypeScript agent module under node_modules", async () => {
  const module = await import(pathToFileURL(agentModulePath).href);
  assert.equal(typeof module.DemoAgent, "function");
  assert.equal(module.DemoAgent.agentName, "demo-agent");
});

test("packages a SKILL.md import as a skill reference", async () => {
  const module = await import(pathToFileURL(agentModulePath).href);
  const skill = module.demoSkill;
  assert.equal(skill.name, "demo");
  assert.equal(skill.description, "A demo skill.");
});

test("reads a plain markdown import as text", async () => {
  const module = await import(pathToFileURL(agentModulePath).href);
  assert.match(module.notes, /plain markdown/);
});

test("serves healthz and answers prompts with the work protocol", async (t) => {
  if (!serverBin) {
    t.skip("set FLUE_AGENT_SERVER_BIN to exercise the HTTP surface");
    return;
  }
  const child = spawn(serverBin, {
    env: {
      ...process.env,
      FLUE_LISTEN: listen,
      FLUE_AGENT_MODULE: agentModulePath,
      FLUE_AGENT_MODULE_ROOTS: agentModules,
      // No provider credentials: the run settles failed, which is the error
      // mapping this asserts.
      DEEPSEEK_API_KEY: "",
    },
    stdio: ["ignore", "inherit", "inherit"],
  });
  after(() => child.kill("SIGTERM"));

  await waitForHealth(`http://${listen}/healthz`, child);

  const { response, body } = await prompt({
    conversationId: "smoke-1",
    prompt: "ping",
  });
  assert.equal(typeof body.output, "string");
  assert.notEqual(body.output, "");
  assert.ok(Array.isArray(body.updates));
  if (body.ok) {
    assert.equal(body.stopReason, "end_turn");
    assert.equal(body.code, 0);
  } else {
    assert.equal(response.status, 500);
    assert.equal(body.stopReason, "error");
    assert.equal(body.code, 1);
  }

  // Event-only work: the runtime sends `context` with an empty prompt, so the
  // dispatch must be admitted rather than rejected as a bad request.
  const event = await prompt({
    conversationId: "smoke-event",
    prompt: "",
    context: { mode: "split" },
  });
  assert.doesNotMatch(event.body.output, /prompt must be a string/);

  const invalid = await prompt({ conversationId: "smoke-bad", prompt: 7 });
  assert.equal(invalid.body.ok, false);
  assert.equal(invalid.body.code, 1);
  assert.match(invalid.body.output, /prompt must be a string/);

  const missing = await fetch(`http://${listen}/nope`);
  assert.equal(missing.status, 404);

  // Stable idempotency key => the same durable submission, so a runtime
  // re-delivery after a restart replays instead of running a duplicate.
  const first = await prompt({
    conversationId: "smoke-key",
    prompt: "ping",
    idempotencyKey: "turn-1",
  });
  assert.ok(first.body.receipt?.submissionId, "response carries a receipt");
  const replay = await prompt({
    conversationId: "smoke-key",
    prompt: "ping",
    idempotencyKey: "turn-1",
  });
  assert.equal(replay.body.receipt.submissionId, first.body.receipt.submissionId);

  const other = await prompt({
    conversationId: "smoke-key",
    prompt: "ping",
    idempotencyKey: "turn-2",
  });
  assert.notEqual(other.body.receipt.submissionId, first.body.receipt.submissionId);

  // Attach by submission id, with no prompt, re-reads the same submission.
  const attached = await prompt({
    conversationId: "smoke-key",
    submissionId: first.body.receipt.submissionId,
  });
  assert.equal(attached.body.receipt.submissionId, first.body.receipt.submissionId);
});

async function prompt(payload) {
  const response = await fetch(`http://${listen}/v1/prompt`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(payload),
  });
  return { response, body: await response.json() };
}

async function waitForHealth(url, child) {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(`server exited with code ${child.exitCode}`);
    }
    try {
      const response = await fetch(url);
      if (response.ok) return;
    } catch {
      // Not listening yet.
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`server did not answer ${url}`);
}

/** An agent package that stands in for `@slopkit/agency` at `/lib/node_modules`. */
function writeFixture() {
  const root = mkdtempSync(join(tmpdir(), "flue-agent-fixture-"));
  const packageDir = join(root, "node_modules", "demo-agent");
  mkdirSync(join(packageDir, "skills", "demo"), { recursive: true });
  writeFileSync(
    join(packageDir, "package.json"),
    JSON.stringify({ name: "demo-agent", version: "0.0.0", type: "module" }),
  );
  writeFileSync(
    join(packageDir, "skills", "demo", "SKILL.md"),
    [
      "---",
      "name: demo",
      "description: A demo skill.",
      "---",
      "",
      "Demo skill body.",
      "",
    ].join("\n"),
  );
  writeFileSync(
    join(packageDir, "notes.md"),
    "Some plain markdown notes.\n",
  );
  const agentPath = join(packageDir, "agent.ts");
  writeFileSync(
    agentPath,
    [
      '"use agent";',
      'import { useModel, useSkill } from "@flue/runtime";',
      'import demo from "./skills/demo/SKILL.md";',
      'import notes from "./notes.md";',
      "",
      "export const demoSkill: unknown = demo;",
      "export const notes_: string = notes;",
      "export { notes_ as notes };",
      "",
      "export function DemoAgent(): string {",
      '  useSkill(demo as never);',
      '  useModel("deepseek/deepseek-v4-flash");',
      '  return "You are a demo agent. Answer with one word.";',
      "}",
      'DemoAgent.agentName = "demo-agent";',
      "",
    ].join("\n"),
  );
  return agentPath;
}
