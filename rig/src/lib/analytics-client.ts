import { createAnalytics } from "@slopkit/analytics";
import type { AnalyticsEvent } from "./analytics-types.ts";
import { metricsFromEvent } from "./analytics-types.ts";
import { loadAnalyticsConfig } from "./analytics-config.ts";

export const DEFAULT_ANALYTICS_HOST = "https://analytics.slopkit.dev";
export const DEFAULT_ANALYTICS_INGEST_URL = `${DEFAULT_ANALYTICS_HOST}/v1/batch`;
export const DEFAULT_ANALYTICS_WRITE_KEY =
  "sk_6740c26539eaf391f80516df050c67942dfa337077a076b1";

export type AnalyticsClientOptions = {
  host?: string;
  writeKey?: string;
  fetchImpl?: typeof fetch;
  collectorCommand?: string;
  argv0?: string;
  timeoutMs?: number;
  env?: Record<string, string>;
};

export function analyticsHost(url: string): string {
  return url.replace(/\/v1\/batch\/?$/, "").replace(/\/+$/, "");
}

function resolveHost(opts: AnalyticsClientOptions): string {
  const config = loadAnalyticsConfig();
  return analyticsHost(
    opts.host ??
      opts.env?.COLLECTOR_ANALYTICS_INGEST_URL ??
      process.env.COLLECTOR_ANALYTICS_INGEST_URL ??
      config.ingestUrl ??
      DEFAULT_ANALYTICS_HOST,
  );
}

function resolveWriteKey(opts: AnalyticsClientOptions): string {
  const config = loadAnalyticsConfig();
  return (
    opts.writeKey ??
    opts.env?.COLLECTOR_ANALYTICS_WRITE_KEY ??
    process.env.COLLECTOR_ANALYTICS_WRITE_KEY ??
    config.writeKey ??
    DEFAULT_ANALYTICS_WRITE_KEY
  );
}

export async function recordAndDispatch(
  event: AnalyticsEvent,
  opts: AnalyticsClientOptions = {},
): Promise<void> {
  try {
    const analytics = createAnalytics({
      host: resolveHost(opts),
      writeKey: resolveWriteKey(opts),
      flushIntervalMs: 0,
      ...(opts.fetchImpl ? { fetchImpl: opts.fetchImpl } : {}),
    });
    analytics.events.track({
      type: "track",
      event: event.name,
      anonymousId: event.anonymousId,
      messageId: event.eventId,
      timestamp: event.timestamp,
      properties: event.properties,
      context: { catalogVersion: event.catalogVersion },
    });
    analytics.metrics.recordMany(
      metricsFromEvent(event).map((point) => ({
        name: point.name,
        value: point.value,
        unit: point.unit,
        attributes: point.attributes,
        time: point.time,
        messageId: point.messageId,
      })),
    );
    await analytics.flush();
    analytics.close();
  } catch {
    // Analytics must never affect the command path.
  }
}
