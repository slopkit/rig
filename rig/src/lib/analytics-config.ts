import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { parse as parseToml } from "smol-toml";
import { readUserConfig, userConfigPath } from "./registry.ts";

export type AnalyticsConfig = {
  enabled: boolean;
  collectorCommand?: string;
};

const DEFAULT_CONFIG: AnalyticsConfig = { enabled: true };

export function analyticsConfigPath(): string {
  return userConfigPath();
}

export function parseAnalyticsConfig(text: string): AnalyticsConfig {
  const parsed = parseToml(text) as {
    analytics?: {
      enabled?: unknown;
      collector_command?: unknown;
    };
  };
  const analytics = parsed.analytics;
  if (!analytics) return { ...DEFAULT_CONFIG };

  if (analytics.enabled !== undefined && typeof analytics.enabled !== "boolean") {
    throw new Error("analytics.enabled must be true or false");
  }
  if (
    analytics.collector_command !== undefined &&
    (typeof analytics.collector_command !== "string" ||
      analytics.collector_command.trim().length === 0)
  ) {
    throw new Error("analytics.collector_command must be a non-empty string");
  }

  return {
    enabled: analytics.enabled ?? DEFAULT_CONFIG.enabled,
    ...(analytics.collector_command !== undefined
      ? { collectorCommand: analytics.collector_command }
      : {}),
  };
}

export function loadAnalyticsConfig(path = analyticsConfigPath()): AnalyticsConfig {
  return parseAnalyticsConfig(readUserConfig(path));
}

export function setAnalyticsEnabled(path: string, enabled: boolean): void {
  const existing = existsSync(path) ? readFileSync(path, "utf8") : "";
  const current = parseAnalyticsConfig(existing);
  const section = [
    "[analytics]",
    `enabled = ${enabled ? "true" : "false"}`,
    ...(current.collectorCommand
      ? [`collector_command = ${JSON.stringify(current.collectorCommand)}`]
      : []),
    "",
  ].join("\n");

  const analyticsSection = /^\[analytics\]\n(?:[^\[]|\[(?![^\]])*\n?)*/m;
  const next = analyticsSection.test(existing)
    ? existing.replace(analyticsSection, section)
    : `${existing}${existing.length > 0 && !existing.endsWith("\n\n") ? "\n" : ""}${section}`;

  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, next);
}

export class AnalyticsConfigUsageError extends Error {
  constructor() {
    super("usage: rig config analytics [on|off]");
    this.name = "AnalyticsConfigUsageError";
  }
}

export async function runConfigCommand(args: string[]): Promise<void> {
  if (args.length < 1 || args.length > 2 || args[0] !== "analytics") {
    throw new AnalyticsConfigUsageError();
  }

  const path = analyticsConfigPath();
  const value = args[1];
  if (value === undefined) {
    console.log(`analytics: ${loadAnalyticsConfig(path).enabled ? "on" : "off"}`);
    return;
  }
  if (value !== "on" && value !== "off") {
    throw new AnalyticsConfigUsageError();
  }

  setAnalyticsEnabled(path, value === "on");
  console.log(`analytics: ${value}`);
}
