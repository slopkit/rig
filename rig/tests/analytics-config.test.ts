import { afterEach, describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  loadAnalyticsConfig,
  parseAnalyticsConfig,
  runConfigCommand,
  setAnalyticsEnabled,
} from "../src/lib/analytics-config.ts";

const originalUserConfig = process.env.RIG_USER_CONFIG;

afterEach(() => {
  if (originalUserConfig === undefined) delete process.env.RIG_USER_CONFIG;
  else process.env.RIG_USER_CONFIG = originalUserConfig;
});

describe("analytics config", () => {
  test("missing config defaults to enabled", () => {
    const path = join(mkdtempSync(join(tmpdir(), "rig-analytics-")), "config.toml");
    expect(loadAnalyticsConfig(path)).toEqual({ enabled: true });
  });

  test("parses the collector command override", () => {
    expect(
      parseAnalyticsConfig(
        '[analytics]\nenabled = false\ncollector_command = "fake-collector"\n',
      ),
    ).toEqual({ enabled: false, collectorCommand: "fake-collector" });
  });

  test("on and off round-trip while preserving registry config", () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-analytics-"));
    const path = join(dir, "config.toml");
    writeFileSync(
      path,
      [
        'repositories = ["https://repo.example"]',
        "",
        "[registries.private.layers]",
        'baseUrl = "https://layers.example"',
        "",
        "[analytics]",
        'collector_command = "fake-collector"',
        "",
      ].join("\n"),
    );

    setAnalyticsEnabled(path, false);
    expect(loadAnalyticsConfig(path)).toEqual({
      enabled: false,
      collectorCommand: "fake-collector",
    });
    const disabled = readFileSync(path, "utf8");
    expect(disabled).toContain('repositories = ["https://repo.example"]');
    expect(disabled).toContain("[registries.private.layers]");
    expect(disabled).toContain('baseUrl = "https://layers.example"');

    setAnalyticsEnabled(path, true);
    expect(loadAnalyticsConfig(path).enabled).toBe(true);
  });

  test("config command reads and changes the user-global setting", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rig-analytics-"));
    const path = join(dir, "config.toml");
    process.env.RIG_USER_CONFIG = path;
    const output: string[] = [];
    const originalLog = console.log;
    console.log = (...args: unknown[]) => output.push(args.join(" "));
    try {
      await runConfigCommand(["analytics"]);
      await runConfigCommand(["analytics", "off"]);
      await runConfigCommand(["analytics"]);
    } finally {
      console.log = originalLog;
    }
    expect(output).toEqual(["analytics: on", "analytics: off", "analytics: off"]);
  });

  test("unknown keys and values produce usage errors", async () => {
    await expect(runConfigCommand(["unknown"])).rejects.toThrow(
      "usage: rig config analytics [on|off]",
    );
    await expect(runConfigCommand(["analytics", "maybe"])).rejects.toThrow(
      "usage: rig config analytics [on|off]",
    );
  });
});
