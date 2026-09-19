import { chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
import { existsSync, readdirSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, describe, expect, test } from "bun:test";

const temporaryDirectories: string[] = [];
const repoRoot = resolve(import.meta.dir, "../../..");
const realCollector = (() => {
  const configured = process.env.RIG_ANALYTICS_COLLECTOR;
  if (configured && existsSync(configured)) return configured;
  const onPath = Bun.which("rig-analytics-collector");
  if (onPath) return onPath;
  const isExecutable = (path: string) => {
    try {
      return (statSync(path).mode & 0o111) !== 0;
    } catch {
      return false;
    }
  };
  const dist = join(repoRoot, "dist");
  if (!existsSync(dist)) return undefined;
  const collectorFiles = readdirSync(dist)
    .filter(
      (name) =>
        name.startsWith("rig-analytics-collector") &&
        !name.endsWith(".runtime") &&
        !name.endsWith(".tar.gz"),
    )
    .map((name) => join(dist, name))
    .filter(isExecutable);
  const compiledRigDirs = readdirSync(dist)
    .filter((name) => name.startsWith("rig-") && !name.startsWith("rig-analytics-collector"))
    .map((name) => join(dist, name))
    .filter(isExecutable)
    .map(dirname);
  const besideCompiledRig = compiledRigDirs.flatMap((directory) =>
    collectorFiles.filter((path) => dirname(path) === directory),
  );
  return besideCompiledRig[0] ?? collectorFiles[0];
})();

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) =>
      rm(directory, { recursive: true, force: true }),
    ),
  );
});

async function setupCollector(remoteIngestUrl?: string) {
  const directory = await mkdtemp(join(tmpdir(), "rig-analytics-integration-"));
  temporaryDirectories.push(directory);
  const dbPath = join(directory, "analytics.duckdb");
  const command = join(directory, "collector");
  const script = join(directory, "collector.ts");
  await writeFile(
    script,
    `
const input = await new Response(Bun.stdin.stream()).text();
const parsed = JSON.parse(input.trim());
const event = parsed.event ?? parsed;
const metrics = parsed.metrics ?? [];
const dbPath = process.env.COLLECTOR_ANALYTICS_DB_PATH;
const remote = process.env.COLLECTOR_ANALYTICS_INGEST_URL;
const sql = (value) => "'" + String(value).replaceAll("'", "''") + "'";
const properties = JSON.stringify(event.properties);
const schema = "create table if not exists analytics_events (event_id varchar, event_name varchar, event_timestamp varchar, catalog_version varchar, properties json, insertion_sequence integer)";
const insert = "insert into analytics_events values (" +
  [event.eventId, event.name, event.timestamp, event.catalogVersion, properties]
    .map(sql)
    .concat("(select coalesce(max(insertion_sequence), 0) + 1 from analytics_events)")
    .join(",") +
  ")";
for (const query of [schema, insert]) {
  const result = Bun.spawnSync(["duckdb", dbPath, query], { stderr: "pipe" });
  if (result.exitCode !== 0) process.exit(result.exitCode);
}
if (remote) {
  const origin = remote.endsWith("/v1/batch") ? remote.slice(0, -"/v1/batch".length) : remote;
  const result = await fetch(remote, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      batch: [{
        type: "track",
        event: event.name,
        messageId: event.eventId,
        anonymousId: event.anonymousId,
        timestamp: event.timestamp,
        properties: event.properties,
        context: { catalogVersion: event.catalogVersion },
      }],
    }),
  });
  if (!result.ok) process.exit(1);
  if (metrics.length > 0) {
    const metricResult = await fetch(origin + "/v1/metrics", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ metrics }),
    });
    if (!metricResult.ok) process.exit(1);
  }
}
`,
  );
  await writeFile(
    command,
    `#!/usr/bin/env bash\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(script)} --once\n`,
  );
  await chmod(command, 0o755);
  const config = join(directory, "config.toml");
  await writeFile(
    config,
    [
      "[analytics]",
      "enabled = true",
      `collector_command = ${JSON.stringify(command)}`,
      "",
    ].join("\n"),
  );
  return { directory, config, dbPath, collector: command, remoteIngestUrl };
}

function runRig(
  args: string[],
  setup: Awaited<ReturnType<typeof setupCollector>>,
  extraEnv: Record<string, string> = {},
) {
  return Bun.spawn(
    [process.execPath, "run", join(repoRoot, "rig/src/index.ts"), ...args],
    {
      env: {
        ...process.env,
        RIG_USER_CONFIG: setup.config,
        XDG_CONFIG_HOME: setup.directory,
        XDG_DATA_HOME: setup.directory,
        COLLECTOR_ANALYTICS_DB_PATH: setup.dbPath,
        ...(setup.remoteIngestUrl
          ? { COLLECTOR_ANALYTICS_INGEST_URL: setup.remoteIngestUrl }
          : {}),
        ...extraEnv,
      },
      stdout: "pipe",
      stderr: "pipe",
    },
  );
}

async function resultOf(process: Bun.Subprocess) {
  return {
    exitCode: await process.exited,
    stdout: await new Response(process.stdout).text(),
    stderr: await new Response(process.stderr).text(),
  };
}

async function duckdbRows(dbPath: string, query: string) {
  const result = Bun.spawnSync(["duckdb", "-json", dbPath, query], {
    stdout: "pipe",
    stderr: "pipe",
  });
  if (result.exitCode !== 0) {
    throw new Error(new TextDecoder().decode(result.stderr));
  }
  return JSON.parse(new TextDecoder().decode(result.stdout)) as Array<Record<string, unknown>>;
}

function collectStrings(value: unknown): string[] {
  if (typeof value === "string") return [value];
  if (Array.isArray(value)) return value.flatMap(collectStrings);
  if (value && typeof value === "object") {
    return Object.values(value).flatMap(collectStrings);
  }
  return [];
}

describe("integrated analytics flow", () => {
  test.skipIf(!realCollector)(
    "runs the bundled collector --once when available",
    async () => {
      const directory = await mkdtemp(join(tmpdir(), "rig-analytics-real-"));
      temporaryDirectories.push(directory);
      const dbPath = join(directory, "analytics.duckdb");
      const event = {
        eventId: "33333333-3333-4333-8333-333333333333",
        anonymousId: "44444444-4444-4444-8444-444444444444",
        name: "runtime.connected",
        catalogVersion: "1.0.0",
        timestamp: "2026-09-16T03:00:00.000Z",
        properties: { runtimeCategory: "local", durationMs: 12 },
      };
      const child = Bun.spawn([realCollector!, "--once"], {
        cwd: directory,
        stdin: new Blob([`${JSON.stringify(event)}\n`]),
        stdout: "pipe",
        stderr: "pipe",
        env: {
          ...process.env,
          COLLECTOR_ANALYTICS_DB_PATH: dbPath,
        },
      });
      expect(await child.exited).toBe(0);
      const rows = await duckdbRows(
        dbPath,
        "select event_id, event_name, properties::VARCHAR as properties from analytics_events",
      );
      expect(rows).toHaveLength(1);
      expect(rows[0]?.event_id).toBe(event.eventId);
      expect(rows[0]?.event_name).toBe(event.name);
      expect(JSON.parse(String(rows[0]?.properties))).toEqual(event.properties);
    },
  );

  test("stores one-shot events locally and forwards the same sanitized event", async () => {
    const received: unknown[] = [];
    const server = Bun.serve({
      port: 0,
      async fetch(request) {
        received.push(await request.json());
        return Response.json({ accepted: true });
      },
    });
    try {
      const setup = await setupCollector(`http://127.0.0.1:${server.port}/v1/batch`);
      const event = {
        eventId: "11111111-1111-4111-8111-111111111111",
        anonymousId: "22222222-2222-4222-8222-222222222222",
        name: "runtime.connected",
        catalogVersion: "1.0.0",
        timestamp: "2026-09-16T03:00:00.000Z",
        properties: { runtimeCategory: "local", durationMs: 12 },
      };
      const child = Bun.spawn([setup.collector], {
        cwd: setup.directory,
        stdin: new Blob([`${JSON.stringify(event)}\n`]),
        stdout: "pipe",
        stderr: "pipe",
        env: {
          ...process.env,
          COLLECTOR_ANALYTICS_DB_PATH: setup.dbPath,
          COLLECTOR_ANALYTICS_INGEST_URL: `http://127.0.0.1:${server.port}/v1/batch`,
          COLLECTOR_ANALYTICS_WRITE_KEY: "test-only-write-key",
        },
      });
      expect(await child.exited).toBe(0);

      const local = await duckdbRows(
        setup.dbPath,
        "select event_id, event_name, properties::VARCHAR as properties from analytics_events",
      );
      expect(local).toHaveLength(1);
      expect(local[0]?.event_name).toBe("runtime.connected");
      expect(JSON.parse(String(local[0]?.properties))).toEqual(event.properties);
      expect(received).toHaveLength(1);
      expect((received[0] as { batch: unknown[] }).batch[0]).toMatchObject({
        event: event.name,
        messageId: event.eventId,
        anonymousId: event.anonymousId,
        properties: event.properties,
      });
    } finally {
      server.stop();
    }
  });

  test("keeps pull and session failures unchanged when telemetry is unavailable", async () => {
    const received: unknown[] = [];
    const server = Bun.serve({
      port: 0,
      async fetch(request) {
        if (request.method === "POST") {
          received.push(await request.json());
          return Response.json({ accepted: true });
        }
        return new Response("not found", { status: 404 });
      },
    });
    try {
      const enabled = await setupCollector();
      const disabled = await setupCollector();
      await writeFile(
        enabled.config,
        `[analytics]
enabled = true
ingest_url = "http://127.0.0.1:${server.port}"
write_key = "test-key"
`,
      );
      await writeFile(disabled.config, "[analytics]\nenabled = false\n");

      const commands = [
        ["pull", `http://127.0.0.1:${server.port}/agents/missing@latest`],
        [
          "session",
          "create",
          "--agent",
          `http://127.0.0.1:${server.port}/agents/missing@latest`,
          "--runtime",
          "http://127.0.0.1:1",
        ],
      ];
      for (const args of commands) {
        const baseline = await resultOf(runRig(args, disabled));
        const observed = await resultOf(runRig(args, enabled));
        expect(observed.exitCode).toBe(baseline.exitCode);
        expect(observed.stdout).toBe(baseline.stdout);
        expect(observed.stderr).toBe(baseline.stderr);
      }

      const events = received.flatMap((item) => {
        if (item && typeof item === "object" && "batch" in item) {
          return (item as { batch: Array<{ event?: string }> }).batch;
        }
        return [];
      });
      expect(events.map((item) => item.event)).toEqual([
        "agent.pull.completed",
        "cli.command.completed",
        "runtime.connected",
        "cli.command.completed",
      ]);
      const metricPosts = received.filter((item) => item && typeof item === "object" && "metrics" in item);
      expect(metricPosts.length).toBeGreaterThan(0);
      const payload = JSON.stringify(received);
      expect(payload).not.toMatch(
        /prompt content|token=|password|api[_-]?key|session[_-]?name|user[_-]?(id|name|email|identity)|\/(?:home|tmp|data|workspace)\//i,
      );
      expect(collectStrings(events).some((value) => value.includes("missing@latest"))).toBe(false);
    } finally {
      server.stop();
    }
  });
});
