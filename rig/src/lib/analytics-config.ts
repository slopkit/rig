import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { parse as parseToml } from "smol-toml";
import { readUserConfig, userConfigPath } from "./registry.ts";

export type AnalyticsConfig = {
  enabled: boolean;
  collectorCommand?: string;
  ingestUrl?: string;
  writeKey?: string;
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
      ingest_url?: unknown;
      write_key?: unknown;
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
  if (
    analytics.ingest_url !== undefined &&
    (typeof analytics.ingest_url !== "string" ||
      analytics.ingest_url.trim().length === 0)
  ) {
    throw new Error("analytics.ingest_url must be a non-empty string");
  }
  if (
    analytics.write_key !== undefined &&
    (typeof analytics.write_key !== "string" ||
      analytics.write_key.trim().length === 0)
  ) {
    throw new Error("analytics.write_key must be a non-empty string");
  }

  return {
    enabled: analytics.enabled ?? DEFAULT_CONFIG.enabled,
    ...(analytics.collector_command !== undefined
      ? { collectorCommand: analytics.collector_command }
      : {}),
    ...(analytics.ingest_url !== undefined
      ? { ingestUrl: analytics.ingest_url }
      : {}),
    ...(analytics.write_key !== undefined
      ? { writeKey: analytics.write_key }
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
    ...(current.ingestUrl
      ? [`ingest_url = ${JSON.stringify(current.ingestUrl)}`]
      : []),
    ...(current.writeKey
      ? [`write_key = ${JSON.stringify(current.writeKey)}`]
      : []),
    "",
  ].join("\n");

  const analyticsHeader = /^\s*\[analytics\]\s*(?:#.*)?(?:\r?\n|$)/m;
  const header = analyticsHeader.exec(existing);
  let next: string;
  if (header?.index !== undefined) {
    const afterHeader = header.index + header[0].length;
    const followingHeader = /^\s*\[\[?[^\]\r\n]+\]\]?\s*(?:#.*)?(?:\r?\n|$)/m.exec(
      existing.slice(afterHeader),
    );
    const end = followingHeader
      ? afterHeader + followingHeader.index
      : existing.length;
    next = `${existing.slice(0, header.index)}${section}${existing.slice(end)}`;
  } else {
    next = `${existing}${existing.length > 0 && !existing.endsWith("\n\n") ? "\n" : ""}${section}`;
  }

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
