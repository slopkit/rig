import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, test } from "bun:test";
import type { AnalyticsEvent } from "../src/lib/analytics-types.ts";
import { collectorPath, recordAndDispatch } from "../src/lib/analytics-client.ts";

const temporaryDirectories: string[] = [];

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) =>
      rm(directory, { recursive: true, force: true }),
    ),
  );
});

async function fakeCollector(body: string): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
  temporaryDirectories.push(directory);
  const path = join(directory, "collector");
  await writeFile(path, `#!/usr/bin/env bash\n${body}\n`);
  await chmod(path, 0o755);
  return path;
}

const event: AnalyticsEvent = {
  eventId: "event-id",
  anonymousId: "anonymous-id",
  name: "runtime.connected",
  catalogVersion: "1.0.0",
  timestamp: "2026-09-16T00:00:00.000Z",
  properties: { runtimeCategory: "local" },
};

describe("collectorPath", () => {
  test("uses the configured command as a development override", () => {
    expect(collectorPath("/opt/rig", "/tmp/fake-collector")).toBe("/tmp/fake-collector");
  });

  test("looks beside the running rig executable", () => {
    expect(collectorPath("/opt/rig/bin/rig")).toBe("/opt/rig/bin/rig-analytics-collector");
  });
});

describe("recordAndDispatch", () => {
  test("writes one JSON event and passes collector environment", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const inputPath = join(directory, "input");
    const collector = await fakeCollector(
      `cat > "$COLLECTOR_TEST_INPUT"\nprintf '%s' "$COLLECTOR_ANALYTICS_INGEST_URL" > "$COLLECTOR_TEST_ENV"`,
    );

    await recordAndDispatch(event, {
      collectorCommand: collector,
      env: {
        COLLECTOR_TEST_INPUT: inputPath,
        COLLECTOR_TEST_ENV: join(directory, "env"),
        COLLECTOR_ANALYTICS_INGEST_URL: "https://analytics.example.test/ingest",
        COLLECTOR_ANALYTICS_WRITE_KEY: "write-key",
        COLLECTOR_ANALYTICS_DB_PATH: join(directory, "analytics.duckdb"),
      },
    });

    expect(JSON.parse(await readFile(inputPath, "utf8"))).toEqual(event);
    expect(await readFile(join(directory, "env"), "utf8")).toBe(
      "https://analytics.example.test/ingest",
    );
  });

  test("sets the default analytics database path", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const envPath = join(directory, "db-path");
    const collector = await fakeCollector(
      `printf '%s' "$COLLECTOR_ANALYTICS_DB_PATH" > "$COLLECTOR_TEST_ENV"`,
    );

    await recordAndDispatch(event, {
      collectorCommand: collector,
      env: { COLLECTOR_TEST_ENV: envPath },
    });

    const dataHome = process.env.XDG_DATA_HOME ?? join(homedir(), ".local", "share");
    expect(await readFile(envPath, "utf8")).toBe(
      join(dataHome, "rig", "analytics.duckdb"),
    );
  });

  test("does not throw when the collector is missing or fails", async () => {
    await expect(
      recordAndDispatch(event, { collectorCommand: "/missing/collector" }),
    ).resolves.toBeUndefined();

    const failingCollector = await fakeCollector("exit 7");
    await expect(
      recordAndDispatch(event, { collectorCommand: failingCollector }),
    ).resolves.toBeUndefined();
  });

  test("kills a collector that exceeds the timeout", async () => {
    const collector = await fakeCollector("trap 'sleep 0.2; exit 0' TERM; sleep 10");
    const started = Date.now();

    await recordAndDispatch(event, {
      collectorCommand: collector,
      timeoutMs: 50,
    });

    expect(Date.now() - started).toBeGreaterThanOrEqual(150);
    expect(Date.now() - started).toBeLessThan(2_000);
  });
});
