//! Collector dispatch via the `slopkit-analytics` SDK.
//!
//! rig-core owns the event catalog, `[analytics]` config, and install id; the
//! transport (batching, Basic auth, chunking, `/v1/batch` + `/v1/metrics`) lives
//! in the `slopkit-analytics` crate.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use slopkit_analytics::{create_analytics, Analytics, AnalyticsOptions, EventCall};
use tokio::task::JoinHandle;

use crate::core::async_rt::{block_on, spawn};

use super::config;
use super::event::{metrics_from_event, AnalyticsEvent, MetricPoint as RigMetricPoint};

pub const DEFAULT_ANALYTICS_HOST: &str = "https://analytics.slopkit.dev";
pub const DEFAULT_ANALYTICS_WRITE_KEY: &str = "sk_6740c26539eaf391f80516df050c67942dfa337077a076b1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Total time the CLI will wait for telemetry at one point of a command. Bounded so a slow
/// or unreachable collector can never delay the command's output or exit code.
pub const TELEMETRY_TIMEOUT: Duration = Duration::from_secs(1);

/// Best-effort dispatch of one event, under a single, shared time budget. The
/// CLI on Linux hands it to a child process instead and goes on. Every failure
/// is swallowed.
pub fn record_and_dispatch(event: &AnalyticsEvent) {
    #[cfg(target_os = "linux")]
    if super::sender::send(event) {
        return;
    }
    let analytics = queue_events(resolve_options(), std::slice::from_ref(event));
    block_on(async {
        let _ = tokio::time::timeout(TELEMETRY_TIMEOUT, analytics.flush()).await;
    });
}

/// A client with the events, and the metrics that go with them, in its queue.
pub(super) fn queue_events(options: DispatchOptions, events: &[AnalyticsEvent]) -> Analytics {
    let analytics = create_analytics(AnalyticsOptions {
        host: options.host,
        write_key: Some(options.write_key),
        flush_interval_ms: None,
        // The SDK's own limit per request; callers bound the whole flush.
        timeout_ms: None,
    });
    for event in events {
        analytics.events_track(event_call(event));
        analytics.metrics_record_many(&metric_points(event));
    }
    analytics
}

/// Events on their way to the collector while the command works on.
#[must_use = "events still on their way are lost when the process exits"]
pub struct Dispatch(Option<JoinHandle<()>>);

impl Dispatch {
    /// Nothing to send.
    pub fn none() -> Self {
        Dispatch(None)
    }

    /// Call last, right before the command exits: returns at once when the
    /// events are out, and gives them [`TELEMETRY_TIMEOUT`] otherwise.
    pub fn finish(self) {
        if let Some(send) = self.0 {
            block_on(async {
                let _ = tokio::time::timeout(TELEMETRY_TIMEOUT, send).await;
            });
        }
    }
}

/// Send events in the background, together: one request for the events and one
/// for their metrics, however many there are. Failures are swallowed.
pub fn dispatch_in_background(events: Vec<AnalyticsEvent>) -> Dispatch {
    send_in_background(resolve_options(), events)
}

fn send_in_background(options: DispatchOptions, events: Vec<AnalyticsEvent>) -> Dispatch {
    if events.is_empty() {
        return Dispatch::none();
    }
    Dispatch(Some(spawn(async move {
        let _ = queue_events(options, &events).flush().await;
    })))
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

    /// A collector that answers every request after `delay` and hands back the
    /// request lines it saw.
    fn collector(delay: Duration) -> (DispatchOptions, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let options = DispatchOptions {
            host: format!("http://{}", listener.local_addr().unwrap()),
            write_key: "sk_test".into(),
        };
        let (seen, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request).to_lowercase();
                    let done = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        head.lines()
                            .find_map(|line| line.strip_prefix("content-length: "))
                            .is_some_and(|length| body.len() >= length.parse().unwrap())
                    });
                    if done || read == 0 {
                        break;
                    }
                }
                std::thread::sleep(delay);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
                if seen
                    .send(String::from_utf8_lossy(&request).into_owned())
                    .is_err()
                {
                    return;
                }
            }
        });
        (options, requests)
    }

    #[test]
    fn background_events_share_two_requests() {
        let (options, requests) = collector(Duration::ZERO);
        send_in_background(options, vec![sample_event(); 20]).finish();
        let events = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        let metrics = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(events.starts_with("POST /v1/batch "));
        assert_eq!(events.matches("cli.command.completed").count(), 20);
        assert!(metrics.starts_with("POST /v1/metrics "));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_slow_collector_does_not_hold_up_the_command() {
        let (options, _requests) = collector(Duration::from_secs(30));
        let started = std::time::Instant::now();
        let dispatch = send_in_background(options, vec![sample_event()]);
        assert!(started.elapsed() < Duration::from_millis(500));
        dispatch.finish();
        assert!(started.elapsed() < TELEMETRY_TIMEOUT + Duration::from_secs(2));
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
