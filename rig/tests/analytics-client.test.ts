import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, test } from "bun:test";
import {
  ANALYTICS_METRICS,
  buildAgentPullCompleted,
  type AnalyticsEvent,
} from "../src/lib/analytics-types.ts";
import {
  DEFAULT_ANALYTICS_HOST,
  DEFAULT_ANALYTICS_WRITE_KEY,
  analyticsHost,
  recordAndDispatch,
} from "../src/lib/analytics-client.ts";

const temporaryDirectories: string[] = [];
const originalUserConfig = process.env.RIG_USER_CONFIG;
const originalWriteKey = process.env.COLLECTOR_ANALYTICS_WRITE_KEY;
const originalIngest = process.env.COLLECTOR_ANALYTICS_INGEST_URL;

afterEach(async () => {
  if (originalUserConfig === undefined) delete process.env.RIG_USER_CONFIG;
  else process.env.RIG_USER_CONFIG = originalUserConfig;
  if (originalWriteKey === undefined) delete process.env.COLLECTOR_ANALYTICS_WRITE_KEY;
  else process.env.COLLECTOR_ANALYTICS_WRITE_KEY = originalWriteKey;
  if (originalIngest === undefined) delete process.env.COLLECTOR_ANALYTICS_INGEST_URL;
  else process.env.COLLECTOR_ANALYTICS_INGEST_URL = originalIngest;
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) =>
      rm(directory, { recursive: true, force: true }),
    ),
  );
});

const event: AnalyticsEvent = {
  eventId: "event-id",
  anonymousId: "00000000-0000-4000-8000-000000000001",
  name: "runtime.connected",
  catalogVersion: "1.0.0",
  timestamp: "2026-09-16T00:00:00.000Z",
  properties: { runtimeCategory: "local" },
};

describe("analyticsHost", () => {
  test("strips a /v1/batch suffix so the SDK can append /v1 paths", () => {
    expect(analyticsHost("https://analytics.slopkit.dev/v1/batch")).toBe(
      "https://analytics.slopkit.dev",
    );
    expect(analyticsHost("https://analytics.example.test/")).toBe(
      "https://analytics.example.test",
    );
  });
});

describe("recordAndDispatch", () => {
  test("tracks the event and posts metrics through the analytics SDK", async () => {
    const pull = buildAgentPullCompleted({
      anonymousId: "00000000-0000-4000-8000-000000000001",
      name: "deepwriter",
      kind: "agent",
      tag: "latest",
      result: "success",
      bytes: 100,
      errorCategory: "none",
      durationMs: 10,
    });
    const posts: Array<{ url: string; body: unknown }> = [];
    await recordAndDispatch(pull, {
      host: "https://analytics.example.test",
      writeKey: "write-key",
      fetchImpl: async (input, init) => {
        posts.push({ url: String(input), body: JSON.parse(String(init?.body)) });
        return new Response(JSON.stringify({ success: true }), { status: 200 });
      },
    });

    const batch = posts.find((post) => post.url.endsWith("/v1/batch"));
    const metrics = posts.find((post) => post.url.endsWith("/v1/metrics"));
    expect(batch).toBeTruthy();
    expect(metrics).toBeTruthy();
    expect(batch!.body).toMatchObject({
      batch: [
        {
          type: "track",
          event: "agent.pull.completed",
          anonymousId: pull.anonymousId,
          messageId: pull.eventId,
          properties: pull.properties,
        },
      ],
    });
    const metricItems = (metrics!.body as { metrics: Array<{ name: string; value: number }> }).metrics;
    expect(metricItems.map((item) => item.name)).toContain(ANALYTICS_METRICS.pullCount);
    expect(
      metricItems.some((item) => item.name === ANALYTICS_METRICS.pullBytes && item.value === 100),
    ).toBe(true);
  });

  test("uses the hosted collector origin and slopkit write key", async () => {
    delete process.env.COLLECTOR_ANALYTICS_WRITE_KEY;
    delete process.env.COLLECTOR_ANALYTICS_INGEST_URL;
    const posts: Array<{ url: string; auth: string | null }> = [];
    await recordAndDispatch(event, {
      fetchImpl: async (input, init) => {
        posts.push({
          url: String(input),
          auth: new Headers(init?.headers).get("authorization"),
        });
        return new Response(JSON.stringify({ success: true }), { status: 200 });
      },
    });
    expect(posts.some((post) => post.url === `${DEFAULT_ANALYTICS_HOST}/v1/batch`)).toBe(true);
    expect(posts[0]?.auth).toBe(`Basic ${btoa(`${DEFAULT_ANALYTICS_WRITE_KEY}:`)}`);
  });

  test("uses ingest URL and write key from config", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const configPath = join(directory, "config.toml");
    await writeFile(
      configPath,
      [
        "[analytics]",
        'ingest_url = "https://analytics.example.test/v1/batch"',
        'write_key = "configured-key"',
        "",
      ].join("\n"),
    );
    process.env.RIG_USER_CONFIG = configPath;
    const posts: Array<{ url: string; auth: string | null }> = [];
    await recordAndDispatch(event, {
      fetchImpl: async (input, init) => {
        posts.push({
          url: String(input),
          auth: new Headers(init?.headers).get("authorization"),
        });
        return new Response(JSON.stringify({ success: true }), { status: 200 });
      },
    });
    expect(posts.some((post) => post.url === "https://analytics.example.test/v1/batch")).toBe(
      true,
    );
    expect(posts[0]?.auth).toBe(`Basic ${btoa("configured-key:")}`);
  });

  test("does not throw when the collector rejects the post", async () => {
    await expect(
      recordAndDispatch(event, {
        fetchImpl: async () => new Response("no", { status: 500 }),
      }),
    ).resolves.toBeUndefined();
  });
});
