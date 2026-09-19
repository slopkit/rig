export declare const LOCAL_COLLECTOR = "http://127.0.0.1:7410";
export declare const SINGLE_ITEM_MAX_BYTES = 32768;
export declare const EVENT_BATCH_MAX_BYTES = 4194304;
export declare const METRIC_BATCH_MAX_BYTES = 32768;
export type EventCall = {
    userId?: string;
    anonymousId?: string;
    event?: string;
    properties?: Record<string, unknown>;
    traits?: Record<string, unknown>;
    context?: Record<string, unknown>;
    messageId?: string;
    timestamp?: string;
    [key: string]: unknown;
};
export type MetricOpts = {
    unit?: string;
    attributes?: Record<string, unknown>;
    time?: string;
    type?: string;
    messageId?: string;
};
export type MetricPoint = MetricOpts & {
    name: string;
    value: number;
};
export type AnalyticsOptions = {
    host: string;
    writeKey?: string;
    flushIntervalMs?: number;
    fetchImpl?: typeof fetch;
};
