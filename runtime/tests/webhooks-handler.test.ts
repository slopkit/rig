import { describe, expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHmac } from "node:crypto";
import { createRuntimeApp } from "../src/app.ts";
import { SessionStore } from "../src/sessions.ts";
import { createTestNixBackend } from "./test-backends.ts";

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

function writeHandler(home: string, relPath: string, source: string) {
  const abs = join(home, relPath);
  mkdirSync(join(abs, ".."), { recursive: true });
  writeFileSync(abs, source);
}

// Handler fixture: reads stdin, writes it to ./out.json (cwd = agent home).
const writerHandler = `import { writeFileSync } from "node:fs";
const data = await Bun.stdin.text();
writeFileSync("./out.json", data);
`;

// Handler fixture: exits 1 immediately.
const failingHandler = `process.exit(1);
`;

async function postSlack(
  app: ReturnType<typeof createRuntimeApp>,
  secret: string,
  body: string,
) {
  const ts = "1700000000";
  const sig = slackSignature(secret, ts, body);
  return app.handle(
    new Request("http://x/v1/agents/support/webhooks/slack", {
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

describe("webhook handler spawn", () => {
  test("matching handler trigger spawns bun with stdin JSON", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-h-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "eyes",
        provider: "slack",
        kind: "app_mention",
        handler: "triggers/handlers/eyes.ts",
      },
    ]);
    writeHandler(home, "triggers/handlers/eyes.ts", writerHandler);
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
    });
    const body = JSON.stringify({
      event: { type: "app_mention", channel: "C123" },
      event_id: "evt-handler-1",
    });
    const res = await postSlack(app, secret, body);
    expect(res.status).toBe(202);
    const outPath = join(home, "out.json");
    const written = readFileSync(outPath, "utf8");
    const parsed = JSON.parse(written);
    expect(parsed.payload.event.channel).toBe("C123");
    expect(parsed.body).toBe(body);
    expect(parsed.headers["x-slack-signature"]).toBe(sigOf(secret, body));
  });

  test("failing handler (exit 1) still yields HTTP 202", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-h-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "boom",
        provider: "slack",
        kind: "app_mention",
        handler: "triggers/handlers/boom.ts",
      },
    ]);
    writeHandler(home, "triggers/handlers/boom.ts", failingHandler);
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
    });
    const body = JSON.stringify({
      event: { type: "app_mention", channel: "C456" },
      event_id: "evt-handler-2",
    });
    const res = await postSlack(app, secret, body);
    expect(res.status).toBe(202);
    expect(await res.json()).toEqual({ ok: true });
  });

  test("prompt-only triggers are now delivered (Task 8) and still yield 202", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-h-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "mention",
        provider: "slack",
        kind: "app_mention",
        prompt: "triggers/prompts/mention.md",
      },
    ]);
    mkdirSync(join(home, "triggers", "prompts"), { recursive: true });
    writeFileSync(join(home, "triggers/prompts/mention.md"), "hi");
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      store: new SessionStore({ nix: createTestNixBackend() }),
      agentHomeFor: () => home,
      agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
      triggerRunHarness: async () => ({
        code: 0,
        stopReason: "end_turn",
        output: "ok",
      }),
    });
    const body = JSON.stringify({
      event: { type: "app_mention", channel: "C789" },
      event_id: "evt-handler-3",
    });
    const res = await postSlack(app, secret, body);
    expect(res.status).toBe(202);
  });

  test("handler env is an allowlist plus secrets, not the supervisor env", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-h-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "envdump",
        provider: "slack",
        kind: "app_mention",
        handler: "triggers/handlers/envdump.ts",
      },
    ]);
    writeHandler(
      home,
      "triggers/handlers/envdump.ts",
      `import { writeFileSync } from "node:fs";
await Bun.stdin.text();
writeFileSync("./out-env.json", JSON.stringify(process.env));
`,
    );
    const secret = "shush";
    const prev = process.env.RIG_TEST_HOST_ONLY;
    process.env.RIG_TEST_HOST_ONLY = "must-not-leak";
    try {
      const app = createRuntimeApp({
        token: "rt",
        agentHomeFor: () => home,
        agentSecrets: () => ({
          SLACK_SIGNING_SECRET: secret,
          SLACK_BOT_TOKEN: "xoxb-test",
        }),
      });
      const body = JSON.stringify({
        event: { type: "app_mention", channel: "Cenv" },
        event_id: "evt-handler-env",
      });
      const res = await postSlack(app, secret, body);
      expect(res.status).toBe(202);
      const env = JSON.parse(readFileSync(join(home, "out-env.json"), "utf8"));
      expect(env.SLACK_BOT_TOKEN).toBe("xoxb-test");
      expect(env.SLACK_SIGNING_SECRET).toBe(secret);
      expect(env.RIG_TEST_HOST_ONLY).toBeUndefined();
      expect(env.PATH).toBe(process.env.PATH);
      expect(Object.keys(env).sort()).toEqual(
        ["HOME", "PATH", "SLACK_BOT_TOKEN", "SLACK_SIGNING_SECRET", "TERM"]
          .filter((k) => k !== "TERM" || process.env.TERM !== undefined)
          .sort(),
      );
    } finally {
      if (prev === undefined) delete process.env.RIG_TEST_HOST_ONLY;
      else process.env.RIG_TEST_HOST_ONLY = prev;
    }
  });

  test("fan-out runs every matching handler trigger", async () => {
    const home = mkdtempSync(join(tmpdir(), "rig-wh-h-"));
    writeFixtureHome(home, [slackProvider], [
      {
        name: "eyes",
        provider: "slack",
        kind: "app_mention",
        handler: "triggers/handlers/eyes.ts",
      },
      {
        name: "wave",
        provider: "slack",
        kind: "app_mention",
        handler: "triggers/handlers/wave.ts",
      },
    ]);
    writeHandler(
      home,
      "triggers/handlers/eyes.ts",
      `import { writeFileSync } from "node:fs";
const data = await Bun.stdin.text();
writeFileSync("./out-eyes.json", data);
`,
    );
    writeHandler(
      home,
      "triggers/handlers/wave.ts",
      `import { writeFileSync } from "node:fs";
const data = await Bun.stdin.text();
writeFileSync("./out-wave.json", data);
`,
    );
    const secret = "shush";
    const app = createRuntimeApp({
      token: "rt",
      agentHomeFor: () => home,
      agentSecrets: () => ({ SLACK_SIGNING_SECRET: secret }),
    });
    const body = JSON.stringify({
      event: { type: "app_mention", channel: "Cfan" },
      event_id: "evt-handler-4",
    });
    const res = await postSlack(app, secret, body);
    expect(res.status).toBe(202);
    const eyes = JSON.parse(readFileSync(join(home, "out-eyes.json"), "utf8"));
    const wave = JSON.parse(readFileSync(join(home, "out-wave.json"), "utf8"));
    expect(eyes.payload.event.channel).toBe("Cfan");
    expect(wave.payload.event.channel).toBe("Cfan");
  });
});

function sigOf(secret: string, body: string): string {
  const ts = "1700000000";
  return slackSignature(secret, ts, body);
}
