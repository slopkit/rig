import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHmac } from "node:crypto";
import { createRuntimeApp } from "../src/app.ts";
import { SessionStore } from "../src/sessions.ts";
import { spawnHandler } from "../src/triggers/handler.ts";
import {
  createSessionLogStore,
  type SessionLogStore,
} from "../src/session-logs.ts";
import { createTestNixBackend } from "./test-backends.ts";

/**
 * Trigger work must be readable from the Process tab: every webhook handler
 * frame and trigger notice lands on the session the webhook targeted, tagged
 * `trigger`, and the target session exists before any handler spawns.
 */

const secret = "shush";

const slackProvider = {
  id: "slack",
  auth: {
    env: "SLACK_SIGNING_SECRET",
    hmac: {
      header: "x-slack-signature",
      algorithm: "sha256",
      prefix: "v0=",
      message: "v0:{{headers.x-slack-request-timestamp}}:{{body}}",
    },
  },
  routes: [{ path: "webhooks/slack" }],
  kinds: {
    app_mention: { match: { "payload.event.type": "app_mention" } },
  },
};

function slackSignature(timestamp: string, body: string): string {
  const hmac = createHmac("sha256", secret)
    .update(`v0:${timestamp}:${body}`)
    .digest("hex");
  return `v0=${hmac}`;
}

function writeFixtureHome(
  dir: string,
  triggers: unknown,
): void {
  writeFileSync(
    join(dir, "trigger-providers.json"),
    JSON.stringify({ providers: [slackProvider] }, null, 2),
  );
  writeFileSync(
    join(dir, "triggers.json"),
    JSON.stringify({ triggers }, null, 2),
  );
}

function writeFile(home: string, relPath: string, source: string): void {
  const abs = join(home, relPath);
  mkdirSync(join(abs, ".."), { recursive: true });
  writeFileSync(abs, source);
}

/** Handler that prints on both channels, then exits with `code`. */
function handlerSource(code = 0): string {
  return `process.stdout.write("handler-out\\n");
process.stderr.write("handler-err\\n");
await Bun.stdin.text();
process.exit(${code});
`;
}

const chattyHandler = {
  name: "eyes",
  provider: "slack",
  kind: "app_mention",
  handler: "triggers/handlers/eyes.ts",
};

const mentionPrompt = {
  name: "mention",
  provider: "slack",
  kind: "app_mention",
  prompt: "triggers/prompts/mention.md",
};

function triggerFrames(store: SessionLogStore, sessionId: string) {
  return store
    .backlog(sessionId, "process")
    .filter((frame) => frame.category === "trigger");
}

/** Log store that records every category into the shared `events` list. */
function recordingLogs(
  events: string[],
  inner: SessionLogStore = createSessionLogStore(),
): SessionLogStore {
  return {
    append(sessionId, frame) {
      events.push(`frame:${frame.category ?? "supervisor"}`);
      return inner.append(sessionId, frame);
    },
    backlog: (sessionId, stream) => inner.backlog(sessionId, stream),
    subscribe: (sessionId, listener) => inner.subscribe(sessionId, listener),
    clear: (sessionId) => inner.clear(sessionId),
  };
}

/** Store that records session creation into the shared `events` list. */
function recordingStore(events: string[]): SessionStore {
  const store = new SessionStore({ nix: createTestNixBackend() });
  const beginCreate = store.beginCreate.bind(store);
  store.beginCreate = (...args: Parameters<typeof beginCreate>) => {
    events.push("beginCreate");
    return beginCreate(...args);
  };
  return store;
}

function newApp(
  home: string,
  opts: { store?: SessionStore; logs?: SessionLogStore } = {},
) {
  const store = opts.store ?? new SessionStore({ nix: createTestNixBackend() });
  const logs = opts.logs ?? createSessionLogStore();
  const app = createRuntimeApp({
    token: "rt",
    store,
    logs,
    agentHomeFor: () => home,
    agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
    triggerRunHarness: async () => ({
      code: 0,
      stopReason: "end_turn",
      output: "ok",
    }),
  });
  return { app, store, logs };
}

async function postSlack(
  app: ReturnType<typeof createRuntimeApp>,
  body: string,
  query = "",
) {
  const ts = "1700000000";
  return app.handle(
    new Request(`http://x/v1/agents/support/webhooks/slack${query}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-slack-signature": slackSignature(ts, body),
        "x-slack-request-timestamp": ts,
      },
      body,
    }),
  );
}

function mentionBody(eventId: string): string {
  return JSON.stringify({
    event: { type: "app_mention", text: "ping" },
    event_id: eventId,
  });
}

describe("webhook trigger frames", () => {
  test("handler stdout and stderr land on the target session as trigger frames", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-logs-"));
    writeFixtureHome(home, [chattyHandler, mentionPrompt]);
    writeFile(home, "triggers/handlers/eyes.ts", handlerSource());
    writeFile(home, "triggers/prompts/mention.md", "hi");
    const { app, store, logs } = newApp(home);

    const res = await postSlack(app, mentionBody("evt-logs-1"));
    expect(res.status).toBe(202);

    const session = store.list()[0]!;
    expect(session.name).toBe("support");
    const frames = triggerFrames(logs, session.id);
    expect(
      frames
        .filter((f) => f.text.startsWith("handler-"))
        .map((f) => `${f.channel}:${f.text}`)
        .sort(),
    ).toEqual(["stderr:handler-err\n", "stdout:handler-out\n"]);
    expect(
      frames.some((f) => f.text.includes("trigger prompt enqueue")),
    ).toBe(true);
    expect(
      frames.some((f) =>
        f.text.includes("trigger handler 'triggers/handlers/eyes.ts' exited with code 0"),
      ),
    ).toBe(true);
  });

  test("a failed default name tees handler IO onto the live sibling", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-sib-"));
    writeFixtureHome(home, [chattyHandler, mentionPrompt]);
    writeFile(home, "triggers/handlers/eyes.ts", handlerSource());
    writeFile(home, "triggers/prompts/mention.md", "hi");
    const { app, store, logs } = newApp(home);
    const dead = await store.create({
      name: "support",
      agent: "support",
      backend: "nix",
    });
    await store.stop(dead.id);
    logs.clear(dead.id);
    const live = await store.create({
      name: "support-charlie",
      agent: "https://repo.slopkit.dev/agents/support@latest",
      backend: "nix",
    });

    const res = await postSlack(app, mentionBody("evt-logs-sib"));
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.session).toBe("support-charlie");

    const liveFrames = triggerFrames(logs, live.id);
    expect(liveFrames.some((f) => f.text === "handler-out\n")).toBe(true);
    expect(
      liveFrames.some((f) => f.text.includes("trigger prompt enqueue")),
    ).toBe(true);
    expect(triggerFrames(logs, dead.id)).toEqual([]);
  });

  test("the session exists before the handler spawns", async () => {
    const events: string[] = [];
    const home = mkdtempSync(join(tmpdir(), "rig-wh-order-"));
    writeFixtureHome(home, [chattyHandler, mentionPrompt]);
    writeFile(home, "triggers/handlers/eyes.ts", handlerSource());
    writeFile(home, "triggers/prompts/mention.md", "hi");
    const { app } = newApp(home, {
      store: recordingStore(events),
      logs: recordingLogs(events),
    });

    const res = await postSlack(app, mentionBody("evt-logs-2"));
    expect(res.status).toBe(202);

    expect(events[0]).toBe("beginCreate");
    const firstTrigger = events.indexOf("frame:trigger");
    expect(firstTrigger).toBeGreaterThan(events.indexOf("beginCreate"));
  });

  test("a non-zero handler exit is a trigger frame and still answers 202", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-fail-"));
    writeFixtureHome(home, [chattyHandler, mentionPrompt]);
    writeFile(home, "triggers/handlers/eyes.ts", handlerSource(1));
    writeFile(home, "triggers/prompts/mention.md", "hi");
    const { app, store, logs } = newApp(home);

    const res = await postSlack(app, mentionBody("evt-logs-3"));
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.ok).toBe(true);

    const session = store.list()[0]!;
    const frames = triggerFrames(logs, session.id);
    expect(frames.some((f) => f.text.includes("exited with code 1"))).toBe(true);
    expect(frames.some((f) => f.text === "handler-out\n")).toBe(true);
  });

  test("a stopped session rejects the prompt but still tees handler IO", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-dead-"));
    writeFixtureHome(home, [chattyHandler, mentionPrompt]);
    writeFile(home, "triggers/handlers/eyes.ts", handlerSource());
    writeFile(home, "triggers/prompts/mention.md", "hi");
    const { app, store, logs } = newApp(home);
    const created = await store.create({
      name: "dead",
      agent: "support",
      backend: "nix",
    });
    await store.stop(created.id);
    logs.clear(created.id);

    const res = await postSlack(app, mentionBody("evt-logs-4"), "?session=dead");
    expect(res.status).toBe(409);

    const frames = triggerFrames(logs, created.id);
    expect(frames.some((f) => f.text === "handler-out\n")).toBe(true);
    expect(frames.some((f) => f.text.includes("trigger prompt rejected"))).toBe(
      true,
    );
  });

  test("handler-only with session creates the channel session and tees IO", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-eyes-sess-"));
    writeFixtureHome(home, [
      {
        ...chattyHandler,
        session: "{{payload.team_id}}-{{payload.event.channel}}",
      },
    ]);
    writeFile(home, "triggers/handlers/eyes.ts", handlerSource());
    const { app, store, logs } = newApp(home);
    const body = JSON.stringify({
      team_id: "T1",
      event: { type: "app_mention", channel: "C9", text: "ping" },
      event_id: "evt-eyes-sess",
    });
    const res = await postSlack(app, body);
    expect(res.status).toBe(202);
    expect((await res.json()).session).toBe("support-T1-C9");
    const session = store.getByName("support-T1-C9");
    expect(session).toBeDefined();
    const frames = triggerFrames(logs, session!.id);
    expect(frames.some((f) => f.text === "handler-out\n")).toBe(true);
  });

  test("handler-only webhooks create no session and write no frames", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-only-"));
    writeFixtureHome(home, [chattyHandler]);
    writeFile(home, "triggers/handlers/eyes.ts", "await Bun.stdin.text();\n");
    const { app, store, logs } = newApp(home);

    const res = await postSlack(app, mentionBody("evt-logs-5"));
    expect(res.status).toBe(202);
    expect(store.list()).toHaveLength(0);
    expect(logs.backlog("support")).toEqual([]);
  });

  test("a timed-out handler is a trigger frame and does not throw", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-timeout-"));
    writeFile(home, "triggers/handlers/sleep.ts", "await new Promise(() => {});\n");
    const logs = createSessionLogStore();
    const result = await spawnHandler({
      home,
      handlerRelPath: "triggers/handlers/sleep.ts",
      secrets: {},
      stdin: "{}",
      timeoutMs: 200,
      log: () => {},
      logs,
      sessionId: "sess-timeout",
    });
    expect(result.timedOut).toBe(true);
    const frames = triggerFrames(logs, "sess-timeout");
    expect(frames).toHaveLength(1);
    expect(frames[0]!.text).toContain("timed out after 200ms");
  });
});
