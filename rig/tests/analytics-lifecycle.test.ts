import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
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

async function setupCollector() {
  const directory = await mkdtemp(join(tmpdir(), "rig-analytics-lifecycle-"));
  temporaryDirectories.push(directory);
  const input = join(directory, "event.json");
  const collector = join(directory, "collector");
  await writeFile(
    collector,
    `#!/usr/bin/env bash
cat > "$RIG_ANALYTICS_TEST_INPUT"
`,
  );
  await chmod(collector, 0o755);
  return { directory, input, collector };
}

function context(
  collector: string,
  args = ["help"],
): AnalyticsLifecycleContext {
  return {
    anonymousId: "123e4567-e89b-12d3-a456-426614174000",
    args,
    cliVersion: "0.4.19",
    collectorCommand: collector,
    env: {},
  };
}

describe("withAnalyticsLifecycle", () => {
  test("records one successful completion and preserves the value", async () => {
    const setup = await setupCollector();
    const result = await withAnalyticsLifecycle(
      {
        ...context(setup.collector),
        env: { RIG_ANALYTICS_TEST_INPUT: setup.input },
      },
      async () => "result",
    );

    expect(result).toBe("result");
    const event = JSON.parse(await readFile(setup.input, "utf8"));
    expect(event.name).toBe("cli.command.completed");
    expect(event.properties.command).toBe("help");
    expect(event.properties.durationMs).toBeGreaterThan(0);
    expect(event.properties["rig.cli.command_count"]).toBe(1);
  });

  test("records one failed completion and preserves the original error", async () => {
    const setup = await setupCollector();
    const error = new Error("command failed");

    await expect(
      withAnalyticsLifecycle(
        {
          ...context(setup.collector, ["pull", "private.example.test/secret@tag"]),
          env: { RIG_ANALYTICS_TEST_INPUT: setup.input },
        },
        async () => {
          throw error;
        },
      ),
    ).rejects.toBe(error);

    const event = JSON.parse(await readFile(setup.input, "utf8"));
    expect(event.properties.command).toBe("pull");
    expect(event.properties.exitCode).toBe(1);
  });

  test("does not launch the collector when analytics is disabled", async () => {
    const setup = await setupCollector();
    const marker = join(setup.directory, "launched");
    await withAnalyticsLifecycle(
      {
        ...context(setup.collector),
        enabled: false,
        env: { RIG_ANALYTICS_TEST_INPUT: marker },
      },
      async () => undefined,
    );

    await expect(readFile(marker, "utf8")).rejects.toThrow();
  });

  test("records config analytics off before the setting takes effect", async () => {
    const setup = await setupCollector();
    let enabled = true;
    const events: string[] = [];
    await withAnalyticsLifecycle(
      {
        ...context(setup.collector, ["config", "analytics", "off"]),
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
    const setup = await setupCollector();
    const configHome = join(setup.directory, "config");
    const dataHome = join(setup.directory, "data");
    await mkdir(join(configHome, "rig"), { recursive: true });
    await writeFile(
      join(configHome, "rig", "config.toml"),
      `[analytics]
enabled = true
collector_command = ${JSON.stringify(setup.collector)}
`,
    );

    const proc = Bun.spawn(
      ["bun", "run", join(import.meta.dir, "../src/index.ts"), "inspect"],
      {
        env: {
          ...process.env,
          XDG_CONFIG_HOME: configHome,
          XDG_DATA_HOME: dataHome,
          RIG_ANALYTICS_TEST_INPUT: setup.input,
        },
        stdout: "pipe",
        stderr: "pipe",
      },
    );
    const exitCode = await proc.exited;

    expect(exitCode).toBe(1);
    const event = JSON.parse(await readFile(setup.input, "utf8"));
    expect(event.name).toBe("cli.command.completed");
    expect(event.properties.command).toBe("inspect");
    expect(event.properties.exitCode).toBe(1);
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
