import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { homedir } from "node:os";
import type { AnalyticsEvent } from "./analytics-types.ts";
import { loadAnalyticsConfig } from "./analytics-config.ts";

export const DEFAULT_ANALYTICS_INGEST_URL =
  "https://analytics.slopkit.dev/v1/batch";
export const DEFAULT_ANALYTICS_WRITE_KEY =
  "sk_6740c26539eaf391f80516df050c67942dfa337077a076b1";

export type AnalyticsClientOptions = {
  collectorCommand?: string;
  argv0?: string;
  timeoutMs?: number;
  env?: Record<string, string>;
};

export function collectorPath(
  argv0 = process.execPath,
  configured?: string,
): string {
  if (configured) return configured;
  return join(dirname(argv0), "rig-analytics-collector");
}

function defaultAnalyticsDbPath(): string {
  const dataHome = process.env.XDG_DATA_HOME ?? join(homedir(), ".local", "share");
  return join(dataHome, "rig", "analytics.duckdb");
}

export async function recordAndDispatch(
  event: AnalyticsEvent,
  opts: AnalyticsClientOptions = {},
): Promise<void> {
  try {
    const config = loadAnalyticsConfig();
    const configured = opts.collectorCommand ?? config.collectorCommand;
    const command = collectorPath(opts.argv0, configured);
    const env: NodeJS.ProcessEnv = {
      ...process.env,
      COLLECTOR_ANALYTICS_DB_PATH:
        process.env.COLLECTOR_ANALYTICS_DB_PATH ?? defaultAnalyticsDbPath(),
      COLLECTOR_ANALYTICS_INGEST_URL:
        process.env.COLLECTOR_ANALYTICS_INGEST_URL ??
        config.ingestUrl ??
        DEFAULT_ANALYTICS_INGEST_URL,
      COLLECTOR_ANALYTICS_WRITE_KEY:
        process.env.COLLECTOR_ANALYTICS_WRITE_KEY ??
        config.writeKey ??
        DEFAULT_ANALYTICS_WRITE_KEY,
      ...opts.env,
    };
    const child = spawn(command, ["--once"], {
      detached: true,
      stdio: ["pipe", "ignore", "ignore"],
      env,
    });

    await new Promise<void>((resolve) => {
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        clearTimeout(timeout);
        resolve();
      };
      const timeout = setTimeout(() => {
        try {
          if (child.pid) process.kill(-child.pid, "SIGTERM");
        } catch {
          child.kill("SIGTERM");
        }
      }, opts.timeoutMs ?? 1_000);

      child.once("error", finish);
      child.once("close", finish);
      child.stdin?.once("error", finish);
      child.stdin?.end(`${JSON.stringify(event)}\n`);
    });
  } catch {
    // Analytics must never affect the command path.
  }
}
