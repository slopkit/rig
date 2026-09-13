import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHmac } from "node:crypto";
import { createRuntimeApp } from "../src/app.ts";
import { SessionStore } from "../src/sessions.ts";
import { canonicalTriggerSessionName } from "../src/triggers/prompt.ts";
import { createTestNixBackend } from "./test-backends.ts";
import type { SessionRecord } from "../src/backends/types.ts";
import type { HarnessRunResult } from "../src/harness-runner.ts";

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

function slackSignature(secret: string, timestamp: string, body: string): string {
  const message = `v0:${timestamp}:${body}`;
  const hmac = createHmac("sha256", secret).update(message).digest("hex");
  return `v0=${hmac}`;
}

function writeFixtureHome(
  dir: string,
  providers: unknown,
  triggers?: unknown,
) {
  writeFileSync(
    join(dir, "trigger-providers.json"),
    JSON.stringify({ providers }, null, 2),
  );
  if (triggers !== undefined) {
    writeFileSync(
      join(dir, "triggers.json"),
      JSON.stringify({ triggers }, null, 2),
    );
  }
}

function writePrompt(home: string, relPath: string, text: string) {
  const abs = join(home, relPath);
  mkdirSync(join(abs, ".."), { recursive: true });
  writeFileSync(abs, text);
}

type PromptCall = { session: string; prompt: string };

function newApp(
  home: string,
  opts: {
    store?: SessionStore;
    runHarness?: (
      session: SessionRecord,
      work: { prompt?: string; event?: unknown } | undefined,
    ) => Promise<HarnessRunResult>;
  } = {},
) {
  const secret = "shush";
  const prompts: PromptCall[] = [];
  const runHarness =
    opts.runHarness ??
    (async (session: SessionRecord, work) => {
      prompts.push({ session: session.name ?? session.id, prompt: work?.prompt ?? "" });
      return { code: 0, stopReason: "end_turn" as const, output: "ok" };
    });
  const store = opts.store ?? new SessionStore({ nix: createTestNixBackend() });
  return {
    prompts,
    store,
    app: createRuntimeApp({
      token: "rt",
      store,
      agentHomeFor: () => home,
      agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
      triggerRunHarness: runHarness,
    }),
  };
}

async function postSlack(
  app: ReturnType<typeof createRuntimeApp>,
  body: string,
  query = "",
) {
  const secret = "shush";
  const ts = "1700000000";
  const sig = slackSignature(secret, ts, body);
  return app.handle(
    new Request(`http://x/v1/agents/support/webhooks/slack${query}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-slack-signature": sig,
        "x-slack-request-timestamp": ts,
      },
      body,
    }),
  );
}

async function waitPrompts(
  prompts: PromptCall[],
  count: number,
  timeoutMs = 2000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (prompts.length < count) {
    if (Date.now() >= deadline) {
      throw new Error(
        `timed out waiting for ${count} prompts, got ${prompts.length}`,
      );
    }
    await new Promise((r) => setTimeout(r, 10));
  }
}

describe("webhook prompt delivery", () => {
  test("missing session is created then prompted", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "hi {{payload.event.text}}");
    const { app, prompts } = newApp(home);
    const body = JSON.stringify({
      event: { type: "app_mention", text: "ping" },
      event_id: "evt-p1",
    });
    const res = await postSlack(app, body);
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.ok).toBe(true);
    expect(json.session).toBeDefined();
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.prompt).toBe("hi ping");
  });

  test("without ?session the agent's default name is reused, not re-allocated", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "n{{payload.event.i}}");
    const { app, store, prompts } = newApp(home);
    const send = async (i: number, eventId: string) =>
      postSlack(
        app,
        JSON.stringify({ event: { type: "app_mention", i }, event_id: eventId }),
      );

    const first = await send(1, "evt-name-1");
    expect(first.status).toBe(202);
    expect((await first.json()).session).toBe("support");

    const second = await send(2, "evt-name-2");
    expect(second.status).toBe(202);
    expect((await second.json()).session).toBe("support");

    await waitPrompts(prompts, 2);
    expect(prompts.map((p) => p.session)).toEqual(["support", "support"]);
    expect(store.list().map((s) => s.name)).toEqual(["support"]);
  });

  test("existing running session is prompted", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "hello {{payload.event.user}}");
    const { app, store, prompts } = newApp(home);
    const existing = await store.create({
      name: "support",
      agent: "support",
      backend: "nix",
    });
    expect(existing.status).toBe("running");
    const body = JSON.stringify({
      event: { type: "app_mention", user: "U42" },
      event_id: "evt-p2",
    });
    const res = await postSlack(app, body, "?session=support");
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.session).toBe("support");
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.session).toBe("support");
    expect(prompts[0]!.prompt).toBe("hello U42");
  });

  test("in-flight prompt queues the webhook prompt", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "m{{payload.event.i}}");
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((r) => {
      releaseFirst = r;
    });
    const order: number[] = [];
    const { app, prompts } = newApp(home, {
      runHarness: async (session, work) => {
        const i = Number(work?.prompt?.replace(/^m/, "") ?? -1);
        if (order.length === 0) await firstGate;
        order.push(i);
        prompts.push({ session: session.name ?? session.id, prompt: work?.prompt ?? "" });
        return { code: 0, stopReason: "end_turn", output: "ok" };
      },
    });
    const body1 = JSON.stringify({
      event: { type: "app_mention", i: 1 },
      event_id: "evt-q1",
    });
    const body2 = JSON.stringify({
      event: { type: "app_mention", i: 2 },
      event_id: "evt-q2",
    });
    const [res1, res2] = await Promise.all([
      postSlack(app, body1, "?session=queue"),
      postSlack(app, body2, "?session=queue"),
    ]);
    expect(res1.status).toBe(202);
    expect(res2.status).toBe(202);
    releaseFirst();
    await waitPrompts(prompts, 2);
    expect(order).toEqual([1, 2]);
  });

  test("query session and workdirHost are honored on create", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "go {{payload.event.x}}");
    const hostDir = mkdtempSync(join(tmpdir(), "rig-host-"));
    const { app, store, prompts } = newApp(home);
    const body = JSON.stringify({
      event: { type: "app_mention", x: "yes" },
      event_id: "evt-p3",
    });
    const res = await postSlack(
      app,
      body,
      `?session=hostsession&workdirHost=${encodeURIComponent(hostDir)}`,
    );
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.session).toBe("hostsession");
    const session = store.getByName("hostsession");
    expect(session).toBeDefined();
    expect(session?.workdir?.kind).toBe("host");
    expect(session?.workdir?.kind === "host" && session.workdir.path).toBe(hostDir);
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.prompt).toBe("go yes");
  });

  test("without ?session a failed default name prompts the live sibling", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "hi {{payload.event.user}}");
    const { app, store, prompts } = newApp(home);
    const dead = await store.create({
      name: "support",
      agent: "support",
      backend: "nix",
    });
    await store.stop(dead.id);
    const live = await store.create({
      name: "support-charlie",
      agent: "https://repo.slopkit.dev/agents/support@latest",
      backend: "nix",
    });
    expect(live.status).toBe("running");
    const body = JSON.stringify({
      event: { type: "app_mention", user: "U9" },
      event_id: "evt-live-sib",
    });
    const res = await postSlack(app, body);
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.session).toBe("support-charlie");
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.session).toBe("support-charlie");
    expect(prompts[0]!.prompt).toBe("hi U9");
  });

  test("without ?session a dead default name creates a new session when none are live", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "hi");
    const { app, store, prompts } = newApp(home);
    const dead = await store.create({
      name: "support",
      agent: "support",
      backend: "nix",
    });
    await store.stop(dead.id);
    const body = JSON.stringify({
      event: { type: "app_mention" },
      event_id: "evt-new-after-dead",
    });
    const res = await postSlack(app, body);
    expect(res.status).toBe(202);
    const json = await res.json();
    expect(json.session).toBe("support-alpha");
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.session).toBe("support-alpha");
    expect(store.getByName("support")?.status).toBe("stopped");
  });

  test("canonicalTriggerSessionName prefixes the agent leaf", () => {
    expect(
      canonicalTriggerSessionName(
        "support",
        {
          payload: { team_id: "T1", event: { channel: "C1" } },
          headers: {},
          query: new URLSearchParams(),
          body: "",
        },
        "{{payload.team_id}}-{{payload.event.channel}}",
      ),
    ).toBe("support-T1-C1");
  });

  const channelMention = {
    name: "mention",
    provider: "slack",
    kind: "app_mention",
    prompt: "triggers/prompts/mention.md",
    session: "{{payload.team_id}}-{{payload.event.channel}}",
  };

  test("session template creates and reuses a workspace+channel session", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-ch-"));
    writeFixtureHome(home, [slackProvider], [channelMention]);
    writePrompt(home, "triggers/prompts/mention.md", "hi {{payload.event.channel}}");
    const { app, store, prompts } = newApp(home);
    const body1 = JSON.stringify({
      team_id: "T1",
      event: { type: "app_mention", channel: "C1" },
      event_id: "evt-ch-1",
    });
    const first = await postSlack(app, body1);
    expect(first.status).toBe(202);
    expect((await first.json()).session).toBe("support-T1-C1");
    const body2 = JSON.stringify({
      team_id: "T1",
      event: { type: "app_mention", channel: "C1" },
      event_id: "evt-ch-2",
    });
    const second = await postSlack(app, body2);
    expect(second.status).toBe(202);
    expect((await second.json()).session).toBe("support-T1-C1");
    const body3 = JSON.stringify({
      team_id: "T1",
      event: { type: "app_mention", channel: "C2" },
      event_id: "evt-ch-3",
    });
    const third = await postSlack(app, body3);
    expect(third.status).toBe(202);
    expect((await third.json()).session).toBe("support-T1-C2");
    expect(store.list().map((s) => s.name).sort()).toEqual([
      "support-T1-C1",
      "support-T1-C2",
    ]);
    await waitPrompts(prompts, 3);
  });

  test("dead channel session reuses a live NATO sibling", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-ch-sib-"));
    writeFixtureHome(home, [slackProvider], [channelMention]);
    writePrompt(home, "triggers/prompts/mention.md", "hi");
    const { app, store, prompts } = newApp(home);
    const dead = await store.create({
      name: "support-T1-C1",
      agent: "support",
      backend: "nix",
    });
    await store.stop(dead.id);
    const live = await store.create({
      name: "support-T1-C1-alpha",
      agent: "support",
      backend: "nix",
    });
    const body = JSON.stringify({
      team_id: "T1",
      event: { type: "app_mention", channel: "C1" },
      event_id: "evt-ch-sib",
    });
    const res = await postSlack(app, body);
    expect(res.status).toBe(202);
    expect((await res.json()).session).toBe("support-T1-C1-alpha");
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.session).toBe("support-T1-C1-alpha");
    expect(live.status).toBe("running");
  });

  test("dead channel session with no sibling allocates alpha", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-ch-new-"));
    writeFixtureHome(home, [slackProvider], [channelMention]);
    writePrompt(home, "triggers/prompts/mention.md", "hi");
    const { app, store, prompts } = newApp(home);
    const dead = await store.create({
      name: "support-T1-C1",
      agent: "support",
      backend: "nix",
    });
    await store.stop(dead.id);
    const body = JSON.stringify({
      team_id: "T1",
      event: { type: "app_mention", channel: "C1" },
      event_id: "evt-ch-new",
    });
    const res = await postSlack(app, body);
    expect(res.status).toBe(202);
    expect((await res.json()).session).toBe("support-T1-C1-alpha");
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.session).toBe("support-T1-C1-alpha");
  });

  test("stopped session yields 409 and no prompt", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "nope");
    const { app, store, prompts } = newApp(home);
    const created = await store.create({
      name: "dead",
      agent: "support",
      backend: "nix",
    });
    await store.stop(created.id);
    expect(store.getByName("dead")?.status).toBe("stopped");
    const body = JSON.stringify({
      event: { type: "app_mention" },
      event_id: "evt-p4",
    });
    const res = await postSlack(app, body, "?session=dead");
    expect(res.status).toBe(409);
    // give the queue a moment to ensure nothing was enqueued
    await new Promise((r) => setTimeout(r, 50));
    expect(prompts).toHaveLength(0);
  });

  test("suspended session is resumed then prompted", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "back {{payload.event.z}}");
    const { app, store, prompts } = newApp(home);
    const created = await store.create({
      name: "sleepy",
      agent: "support",
      backend: "nix",
    });
    await store.suspend(created.id);
    expect(store.getByName("sleepy")?.status).toBe("idle");
    const body = JSON.stringify({
      event: { type: "app_mention", z: "!" },
      event_id: "evt-p5",
    });
    const res = await postSlack(app, body, "?session=sleepy");
    expect(res.status).toBe(202);
    expect(store.getByName("sleepy")?.status).toBe("running");
    await waitPrompts(prompts, 1);
    expect(prompts[0]!.prompt).toBe("back !");
  });

  test("fan-out runs every matching prompt trigger", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "a",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/a.md",
      },
      {
        name: "b",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/b.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/a.md", "A{{payload.event.i}}");
    writePrompt(home, "triggers/prompts/b.md", "B{{payload.event.i}}");
    const { app, prompts } = newApp(home);
    const body = JSON.stringify({
      event: { type: "app_mention", i: 9 },
      event_id: "evt-p6",
    });
    const res = await postSlack(app, body, "?session=fan");
    expect(res.status).toBe(202);
    await waitPrompts(prompts, 2);
    const texts = prompts.map((p) => p.prompt).sort();
    expect(texts).toEqual(["A9", "B9"]);
  });

  test("creating session that settles to failed yields 409 and no prompt", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-p-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    writePrompt(home, "triggers/prompts/mention.md", "hi");
    const failingBackend = {
      id: "nix" as const,
      async create(spec: {
        id: string;
        name?: string;
        agent: string;
        backend: "nix" | "firecracker";
      }): Promise<SessionRecord> {
        await Bun.sleep(10);
        return {
          ...spec,
          status: "failed" as const,
          createdAt: new Date().toISOString(),
          error: "boom",
        };
      },
    };
    const store = new SessionStore({ nix: failingBackend });
    const { app, prompts } = newApp(home, { store });
    // Start a create that will settle to `failed` after a short delay.
    const record = store.beginCreate({
      name: "flaky",
      image: "support",
      agent: "support",
      backend: "nix",
    });
    void store.runCreate(record.id);
    // Webhook arrives while the session is still `creating`.
    const body = JSON.stringify({
      event: { type: "app_mention" },
      event_id: "evt-f1",
    });
    const res = await postSlack(app, body, "?session=flaky");
    expect(res.status).toBe(409);
    await new Promise((r) => setTimeout(r, 50));
    expect(prompts).toHaveLength(0);
  });
});
