export { LOCAL_COLLECTOR, SINGLE_ITEM_MAX_BYTES, EVENT_BATCH_MAX_BYTES, METRIC_BATCH_MAX_BYTES, } from "./types";
export type { AnalyticsOptions, EventCall, MetricOpts, MetricPoint, } from "./types";
import { type AnalyticsOptions, type EventCall, type MetricOpts, type MetricPoint } from "./types";
/**
 * Create an analytics client for a local or hosted collector.
 *
 * Local daemon: pass `LOCAL_COLLECTOR`. Omit `writeKey` when that collector
 * has no key map.
 * Hosted collector: pass the public `/v1` origin and the instance write key.
 */
export declare function createAnalytics(opts: AnalyticsOptions): {
    events: {
        track: (body: EventCall) => void;
        identify: (body: EventCall) => void;
        page: (body: EventCall) => void;
        screen: (body: EventCall) => void;
        group: (body: EventCall) => void;
        alias: (body: EventCall) => void;
    };
    metrics: {
        record(name: string, value: number, recordOpts?: MetricOpts): void;
        recordMany(points: MetricPoint[]): void;
    };
    flush: () => Promise<void>;
    close: () => void;
};
