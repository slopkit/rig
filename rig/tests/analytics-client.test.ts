import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, test } from "bun:test";
import type { AnalyticsEvent } from "../src/lib/analytics-types.ts";
import {
  collectorPath,
  DEFAULT_ANALYTICS_WRITE_KEY,
  recordAndDispatch,
} from "../src/lib/analytics-client.ts";

const temporaryDirectories: string[] = [];
const originalUserConfig = process.env.RIG_USER_CONFIG;
const originalWriteKey = process.env.COLLECTOR_ANALYTICS_WRITE_KEY;

afterEach(async () => {
  if (originalUserConfig === undefined) delete process.env.RIG_USER_CONFIG;
  else process.env.RIG_USER_CONFIG = originalUserConfig;
  if (originalWriteKey === undefined) delete process.env.COLLECTOR_ANALYTICS_WRITE_KEY;
  else process.env.COLLECTOR_ANALYTICS_WRITE_KEY = originalWriteKey;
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

  test("uses a collector on PATH when none sits beside argv0", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const onPath = join(directory, "rig-analytics-collector");
    await writeFile(onPath, "#!/usr/bin/env bash\n");
    await chmod(onPath, 0o755);
    const previous = process.env.PATH;
    process.env.PATH = `${directory}:${previous ?? ""}`;
    try {
      expect(collectorPath("/opt/missing/rig")).toBe(onPath);
    } finally {
      process.env.PATH = previous;
    }
  });
});

describe("recordAndDispatch", () => {
  test("writes one JSON event and passes collector environment", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const inputPath = join(directory, "input");
    const argvPath = join(directory, "argv");
    const collector = await fakeCollector(
      `printf '%s' "$*" > "$COLLECTOR_TEST_ARGV"\ncat > "$COLLECTOR_TEST_INPUT"\nprintf '%s' "$COLLECTOR_ANALYTICS_INGEST_URL" > "$COLLECTOR_TEST_ENV"`,
    );

    await recordAndDispatch(event, {
      collectorCommand: collector,
      env: {
        COLLECTOR_TEST_ARGV: argvPath,
        COLLECTOR_TEST_INPUT: inputPath,
        COLLECTOR_TEST_ENV: join(directory, "env"),
        COLLECTOR_ANALYTICS_INGEST_URL: "https://analytics.example.test/ingest",
        COLLECTOR_ANALYTICS_WRITE_KEY: "write-key",
        COLLECTOR_ANALYTICS_DB_PATH: join(directory, "analytics.duckdb"),
      },
    });

    expect(JSON.parse(await readFile(inputPath, "utf8"))).toEqual(event);
    expect(await readFile(argvPath, "utf8")).toBe("--once");
    expect(await readFile(join(directory, "env"), "utf8")).toBe(
      "https://analytics.example.test/ingest",
    );
  });

  test("uses the default ingest endpoint and slopkit write key", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const envPath = join(directory, "env");
    const collector = await fakeCollector(
      `printf '%s|%s' "$COLLECTOR_ANALYTICS_INGEST_URL" "$COLLECTOR_ANALYTICS_WRITE_KEY" > "$COLLECTOR_TEST_ENV"`,
    );

    delete process.env.COLLECTOR_ANALYTICS_WRITE_KEY;

    await recordAndDispatch(event, {
      collectorCommand: collector,
      env: { COLLECTOR_TEST_ENV: envPath },
    });

    expect(await readFile(envPath, "utf8")).toBe(
      `https://analytics.slopkit.dev/v1/batch|${DEFAULT_ANALYTICS_WRITE_KEY}`,
    );
  });

  test("passes optional ingest endpoint and write key from config", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-"));
    temporaryDirectories.push(directory);
    const envPath = join(directory, "env");
    const collector = await fakeCollector(
      `printf '%s|%s' "$COLLECTOR_ANALYTICS_INGEST_URL" "$COLLECTOR_ANALYTICS_WRITE_KEY" > "$COLLECTOR_TEST_ENV"`,
    );
    const configPath = join(directory, "config.toml");
    await writeFile(
      configPath,
      [
        "[analytics]",
        `collector_command = ${JSON.stringify(collector)}`,
        'ingest_url = "https://analytics.example.test/v1/batch"',
        'write_key = "configured-key"',
        "",
      ].join("\n"),
    );
    process.env.RIG_USER_CONFIG = configPath;

    await recordAndDispatch(event, {
      env: { COLLECTOR_TEST_ENV: envPath },
    });

    expect(await readFile(envPath, "utf8")).toBe(
      "https://analytics.example.test/v1/batch|configured-key",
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
