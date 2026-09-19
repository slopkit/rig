import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { afterEach, describe, expect, test } from "bun:test";
import {
  loadAnalyticsInstallId,
  withAnalyticsLifecycle,
  type AnalyticsLifecycleContext,
} from "../src/lib/analytics-lifecycle.ts";

const temporaryDirectories: string[] = [];

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) =>
      rm(directory, { recursive: true, force: true }),
    ),
  );
});

function captureFetch(posts: Array<{ event?: string; properties?: Record<string, unknown> }>) {
  return async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    const body = JSON.parse(String(init?.body)) as {
      batch?: Array<{ event?: string; properties?: Record<string, unknown> }>;
    };
    if (url.endsWith("/v1/batch")) {
      for (const item of body.batch ?? []) posts.push(item);
    }
    return new Response(JSON.stringify({ success: true }), { status: 200 });
  };
}

function context(
  posts: Array<{ event?: string; properties?: Record<string, unknown> }>,
  args = ["help"],
): AnalyticsLifecycleContext {
  return {
    anonymousId: "123e4567-e89b-12d3-a456-426614174000",
    args,
    cliVersion: "0.4.19",
    host: "https://analytics.example.test",
    fetchImpl: captureFetch(posts),
  };
}

describe("withAnalyticsLifecycle", () => {
  test("records one successful completion and preserves the value", async () => {
    const posts: Array<{ event?: string; properties?: Record<string, unknown> }> = [];
    const result = await withAnalyticsLifecycle(context(posts), async () => "result");

    expect(result).toBe("result");
    expect(posts[0]?.event).toBe("cli.command.completed");
    expect(posts[0]?.properties?.command).toBe("help");
    expect(Number(posts[0]?.properties?.durationMs)).toBeGreaterThan(0);
    expect(posts[0]?.properties?.["rig.cli.command_count"]).toBe(1);
  });

  test("records one failed completion and preserves the original error", async () => {
    const posts: Array<{ event?: string; properties?: Record<string, unknown> }> = [];
    const error = new Error("command failed");

    await expect(
      withAnalyticsLifecycle(
        context(posts, ["pull", "private.example.test/secret@tag"]),
        async () => {
          throw error;
        },
      ),
    ).rejects.toBe(error);

    expect(posts[0]?.properties?.command).toBe("pull");
    expect(posts[0]?.properties?.exitCode).toBe(1);
  });

  test("does not post when analytics is disabled", async () => {
    const posts: Array<{ event?: string; properties?: Record<string, unknown> }> = [];
    await withAnalyticsLifecycle(
      { ...context(posts), enabled: false },
      async () => undefined,
    );
    expect(posts).toEqual([]);
  });

  test("records config analytics off before the setting takes effect", async () => {
    let enabled = true;
    const events: string[] = [];
    await withAnalyticsLifecycle(
      {
        anonymousId: "123e4567-e89b-12d3-a456-426614174000",
        args: ["config", "analytics", "off"],
        cliVersion: "0.4.19",
        enabled,
        record: async (event) => {
          events.push(event.name);
        },
      },
      async () => {
        enabled = false;
      },
    );

    expect(events).toEqual(["cli.command.completed"]);
    expect(enabled).toBe(false);
  });

  test("records a completion when dispatch exits through process.exit", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-lifecycle-"));
    temporaryDirectories.push(directory);
    const received: unknown[] = [];
    const server = Bun.serve({
      port: 0,
      async fetch(request) {
        received.push(await request.json());
        return Response.json({ success: true });
      },
    });
    try {
      const configHome = join(directory, "config");
      const dataHome = join(directory, "data");
      await mkdir(join(configHome, "rig"), { recursive: true });
      await writeFile(
        join(configHome, "rig", "config.toml"),
        `[analytics]
enabled = true
ingest_url = "http://127.0.0.1:${server.port}"
write_key = "test-key"
`,
      );

      const proc = Bun.spawn(
        ["bun", "run", join(import.meta.dir, "../src/index.ts"), "inspect"],
        {
          env: {
            ...process.env,
            XDG_CONFIG_HOME: configHome,
            XDG_DATA_HOME: dataHome,
            RIG_USER_CONFIG: join(configHome, "rig", "config.toml"),
          },
          stdout: "pipe",
          stderr: "pipe",
        },
      );
      const exitCode = await proc.exited;
      expect(exitCode).toBe(1);
      const batch = received.find(
        (item) => item && typeof item === "object" && "batch" in item,
      ) as { batch: Array<{ event: string; properties: { command: string; exitCode: number } }> };
      expect(batch.batch[0]?.event).toBe("cli.command.completed");
      expect(batch.batch[0]?.properties.command).toBe("inspect");
      expect(batch.batch[0]?.properties.exitCode).toBe(1);
    } finally {
      server.stop();
    }
  });
});

describe("analytics first-run notice", () => {
  test("prints collected and excluded fields only when creating the install id", async () => {
    const directory = await mkdtemp(join(tmpdir(), "rig-analytics-notice-"));
    temporaryDirectories.push(directory);
    const path = join(directory, "analytics-install-id");
    const output: string[] = [];
    const originalError = console.error;
    console.error = (...args: unknown[]) => output.push(args.join(" "));
    try {
      const first = loadAnalyticsInstallId(path);
      expect(loadAnalyticsInstallId(path)).toBe(first);
    } finally {
      console.error = originalError;
    }

    expect(output.join("\n")).toContain("Collected:");
    expect(output.join("\n")).toContain("anonymous installation ID");
    expect(output.join("\n")).toContain("Never collected:");
    expect(output.join("\n")).toContain("prompts or responses");
    expect(output.filter((line) => line.includes("anonymous telemetry"))).toHaveLength(1);
  });
});
