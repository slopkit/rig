//! Collector dispatch via the `slopkit-analytics` SDK.
//!
//! rig-core owns the event catalog, `[analytics]` config, and install id; the
//! transport (batching, Basic auth, chunking, `/v1/batch` + `/v1/metrics`) lives
//! in the `slopkit-analytics` crate.

use std::time::Duration;

use serde_json::json;
use slopkit_analytics::{create_analytics, AnalyticsOptions, EventCall};

use crate::core::async_rt::block_on;

use super::config;
use super::event::{metrics_from_event, AnalyticsEvent, MetricPoint as RigMetricPoint};

pub const DEFAULT_ANALYTICS_HOST: &str = "https://analytics.slopkit.dev";
pub const DEFAULT_ANALYTICS_WRITE_KEY: &str = "sk_6740c26539eaf391f80516df050c67942dfa337077a076b1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchOptions {
    pub host: String,
    pub write_key: String,
}

/// Strip an optional `/v1/batch` suffix and any trailing slashes.
pub fn analytics_host(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let without_batch = trimmed.strip_suffix("/v1/batch").unwrap_or(trimmed);
    without_batch.trim_end_matches('/').to_string()
}

/// `COLLECTOR_ANALYTICS_INGEST_URL` / `COLLECTOR_ANALYTICS_WRITE_KEY` →
/// `[analytics]` config → built-in defaults.
pub fn resolve_options() -> DispatchOptions {
    let cfg = config::load().unwrap_or_default();

    let host_source = crate::core::env::var("COLLECTOR_ANALYTICS_INGEST_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .or(cfg.ingest_url)
        .unwrap_or_else(|| DEFAULT_ANALYTICS_HOST.to_string());
    let write_key = crate::core::env::var("COLLECTOR_ANALYTICS_WRITE_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .or(cfg.write_key)
        .unwrap_or_else(|| DEFAULT_ANALYTICS_WRITE_KEY.to_string());

    DispatchOptions {
        host: analytics_host(&host_source),
        write_key,
    }
}

/// Map a rig event onto the SDK's track call.
pub fn event_call(event: &AnalyticsEvent) -> EventCall {
    EventCall {
        anonymous_id: Some(event.anonymous_id.clone()),
        event: Some(event.name.clone()),
        message_id: Some(event.event_id.clone()),
        timestamp: Some(event.timestamp.clone()),
        properties: Some(serde_json::Value::Object(event.properties.clone())),
        context: Some(json!({ "catalogVersion": event.catalog_version })),
        ..Default::default()
    }
}

/// Map the rig metric points onto the SDK's metric points.
pub fn metric_points(event: &AnalyticsEvent) -> Vec<slopkit_analytics::MetricPoint> {
    metrics_from_event(event)
        .into_iter()
        .map(|point: RigMetricPoint| slopkit_analytics::MetricPoint {
            name: point.name,
            value: point.value,
            unit: Some(point.unit),
            attributes: Some(serde_json::Value::Object(point.attributes)),
            time: Some(point.time),
            kind: None,
            message_id: Some(point.message_id),
        })
        .collect()
}

/// Total time the CLI will spend on one event's telemetry. Bounded so a slow
/// or unreachable collector can never delay the command's output or exit code.
pub const TELEMETRY_TIMEOUT: Duration = Duration::from_secs(1);

/// Best-effort dispatch of one event under a single, shared time budget. Every
/// failure is swallowed.
pub fn record_and_dispatch(event: &AnalyticsEvent) {
    let options = resolve_options();
    let analytics = create_analytics(AnalyticsOptions {
        host: options.host,
        write_key: Some(options.write_key),
        flush_interval_ms: None,
        // TELEMETRY_TIMEOUT below bounds the whole flush.
        timeout_ms: None,
    });
    analytics.events_track(event_call(event));
    let points = metric_points(event);
    if !points.is_empty() {
        analytics.metrics_record_many(&points);
    }
    block_on(async {
        let _ = tokio::time::timeout(TELEMETRY_TIMEOUT, analytics.flush()).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::event::command_completed;
    use crate::analytics::event::metric;
    use crate::analytics::event::CommandCompletedInput;

    fn sample_event() -> AnalyticsEvent {
        command_completed(&CommandCompletedInput {
            anonymous_id: "11111111-1111-4111-8111-111111111111".into(),
            args: vec!["pull".into(), "deepwriter".into()],
            cli_version: "1.2.3".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            exit_code: 0,
            duration_ms: 25,
        })
        .unwrap()
    }

    #[test]
    fn analytics_host_strips_batch_and_slashes() {
        assert_eq!(
            analytics_host("https://analytics.example.test/v1/batch"),
            "https://analytics.example.test"
        );
        assert_eq!(
            analytics_host("https://analytics.example.test/"),
            "https://analytics.example.test"
        );
        assert_eq!(
            analytics_host("https://analytics.example.test"),
            "https://analytics.example.test"
        );
    }

    #[test]
    fn event_call_maps_rig_fields() {
        let call = event_call(&sample_event());
        assert_eq!(call.event.as_deref(), Some("cli.command.completed"));
        assert_eq!(
            call.context.unwrap()["catalogVersion"],
            serde_json::Value::from("1.0.0")
        );
        assert!(call.anonymous_id.is_some());
        assert!(call.message_id.is_some());
    }

    #[test]
    fn metric_points_carry_rig_metrics() {
        let names: Vec<String> = metric_points(&sample_event())
            .into_iter()
            .map(|point| point.name)
            .collect();
        assert!(names.contains(&metric::CLI_COMMAND_COUNT.to_string()));
        assert!(names.contains(&metric::CLI_DURATION_MS.to_string()));
    }
}
