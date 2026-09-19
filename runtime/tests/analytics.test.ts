import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { afterEach, describe, expect, test } from "bun:test";
import { createAcpBridge } from "../src/acp.ts";
import { resetSessionAnalyticsForTests } from "../src/analytics.ts";
import { SessionStore } from "../src/sessions.ts";
import { enqueueSessionTurn } from "../src/session-turn.ts";
import { createTestNixBackend } from "./test-backends.ts";

const temporaryDirectories: string[] = [];
const originalUserConfig = process.env.RIG_USER_CONFIG;
const originalDataHome = process.env.XDG_DATA_HOME;

afterEach(async () => {
  resetSessionAnalyticsForTests();
  if (originalUserConfig === undefined) delete process.env.RIG_USER_CONFIG;
  else process.env.RIG_USER_CONFIG = originalUserConfig;
  if (originalDataHome === undefined) delete process.env.XDG_DATA_HOME;
  else process.env.XDG_DATA_HOME = originalDataHome;
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) =>
      rm(directory, { recursive: true, force: true }),
    ),
  );
});

async function setupIngest() {
  const directory = await mkdtemp(join(tmpdir(), "runtime-analytics-"));
  temporaryDirectories.push(directory);
  const received: Array<{ event?: string; properties?: Record<string, unknown> }> = [];
  const server = Bun.serve({
    port: 0,
    async fetch(request) {
      const url = new URL(request.url);
      const body = (await request.json()) as {
        batch?: Array<{ event?: string; properties?: Record<string, unknown> }>;
      };
      if (url.pathname === "/v1/batch") {
        for (const item of body.batch ?? []) received.push(item);
      }
      return Response.json({ success: true });
    },
  });
  const config = join(directory, "config.toml");
  await writeFile(
    config,
    `[analytics]
enabled = true
ingest_url = "http://127.0.0.1:${server.port}"
write_key = "test-key"
`,
  );
  process.env.RIG_USER_CONFIG = config;
  process.env.XDG_DATA_HOME = directory;
  return { directory, received, server };
}

async function waitForEvents(
  received: Array<{ event?: string; properties?: Record<string, unknown> }>,
  expected: string[],
) {
  const started = Date.now();
  while (Date.now() - started < 2_000) {
    const names = new Set(received.map((item) => item.event).filter(Boolean));
    if (expected.every((name) => names.has(name))) return received;
    await Bun.sleep(20);
  }
  throw new Error(`expected analytics events ${expected.join(", ")}`);
}

describe("runtime session analytics", () => {
  test("create, turn, and stop emit session events without prompt text", async () => {
    const setup = await setupIngest();
    try {
      const store = new SessionStore({ nix: createTestNixBackend() });
      const session = await store.create({ agent: "deepwriter@latest" });
      await enqueueSessionTurn(
        session,
        { prompt: "do not record this prompt" },
        {
          bridge: createAcpBridge(),
          runHarness: async (_session, _work, hooks) => {
            hooks?.onUpdate?.({ sessionUpdate: "agent_message_chunk" });
            return { code: 0, stopReason: "end_turn", output: "secret reply" };
          },
        },
      );
      await store.stop(session.id);

      const events = await waitForEvents(setup.received, [
        "session.created",
        "session.started",
        "session.turn.completed",
        "session.completed",
      ]);
      expect(new Set(events.map((event) => event.event))).toEqual(
        new Set([
          "session.created",
          "session.started",
          "session.turn.completed",
          "session.completed",
        ]),
      );
      const payload = JSON.stringify(events);
      expect(payload).not.toContain("do not record this prompt");
      expect(payload).not.toContain("secret reply");
      const turn = events.find((event) => event.event === "session.turn.completed");
      const completed = events.find((event) => event.event === "session.completed");
      expect(turn?.properties?.promptCount).toBe(1);
      expect(turn?.properties?.responseCount).toBe(1);
      expect(completed?.properties?.status).toBe("stopped");
    } finally {
      setup.server.stop();
    }
  });

  test("suspend and resume emit their own events", async () => {
    const setup = await setupIngest();
    try {
      const store = new SessionStore({ nix: createTestNixBackend() });
      const session = await store.create({ agent: "deepwriter@latest" });
      await store.suspend(session.id);
      await store.resume(session.id);
      const events = await waitForEvents(setup.received, [
        "session.created",
        "session.started",
        "session.suspended",
        "session.resumed",
      ]);
      expect(new Set(events.map((event) => event.event))).toEqual(
        new Set([
          "session.created",
          "session.started",
          "session.suspended",
          "session.resumed",
        ]),
      );
    } finally {
      setup.server.stop();
    }
  });
});
