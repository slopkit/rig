//! Plain-HTTP collector client.
//!
//! Ports `analytics-client.ts`: resolve the host and write key, translate an
//! event into a `/v1/batch` request plus a `/v1/metrics` request, attach
//! `Authorization: Basic base64("<writeKey>:")`, and swallow every error.

use std::time::Duration;

use serde_json::{json, Value};

use crate::core::async_rt::block_on;

use super::config;
use super::event::{metrics_from_event, AnalyticsEvent};

pub const DEFAULT_ANALYTICS_HOST: &str = "https://analytics.slopkit.dev";
pub const DEFAULT_ANALYTICS_WRITE_KEY: &str = "sk_6740c26539eaf391f80516df050c67942dfa337077a076b1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchOptions {
    pub host: String,
    pub write_key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub path: &'static str,
    pub body: Value,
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

    let host_source = std::env::var("COLLECTOR_ANALYTICS_INGEST_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .or(cfg.ingest_url)
        .unwrap_or_else(|| DEFAULT_ANALYTICS_HOST.to_string());
    let write_key = std::env::var("COLLECTOR_ANALYTICS_WRITE_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .or(cfg.write_key)
        .unwrap_or_else(|| DEFAULT_ANALYTICS_WRITE_KEY.to_string());

    DispatchOptions {
        host: analytics_host(&host_source),
        write_key,
    }
}

pub fn authorization_header(write_key: &str) -> String {
    format!("Basic {}", base64(format!("{write_key}:").as_bytes()))
}

pub fn build_requests(event: &AnalyticsEvent) -> Vec<Request> {
    let track = json!({
        "type": "track",
        "event": event.name,
        "anonymousId": event.anonymous_id,
        "messageId": event.event_id,
        "timestamp": event.timestamp,
        "properties": event.properties,
        "context": { "catalogVersion": event.catalog_version },
    });
    let mut requests = vec![Request {
        path: "/v1/batch",
        body: json!({ "batch": [track] }),
    }];

    let points = metrics_from_event(event);
    if !points.is_empty() {
        let metrics: Vec<Value> = points
            .iter()
            .map(|point| {
                json!({
                    "name": point.name,
                    "value": point.value,
                    "unit": point.unit,
                    "attributes": point.attributes,
                    "time": point.time,
                    "messageId": point.message_id,
                })
            })
            .collect();
        requests.push(Request {
            path: "/v1/metrics",
            body: json!({ "metrics": metrics }),
        });
    }
    requests
}

/// Build both requests and hand each to `post`. Tests inject a recording
/// closure here so they never touch the network.
pub fn dispatch<F>(event: &AnalyticsEvent, options: &DispatchOptions, post: F)
where
    F: Fn(&str, &str, &Value),
{
    let authorization = authorization_header(&options.write_key);
    for request in build_requests(event) {
        let url = format!("{}{}", options.host, request.path);
        post(&url, &authorization, &request.body);
    }
}

/// Total time the CLI will spend on one event's telemetry. Bounded so a slow
/// or unreachable collector can never delay the command's output or exit code.
pub const TELEMETRY_TIMEOUT: Duration = Duration::from_secs(1);

/// Best-effort dispatch of one event under a single, shared time budget.
///
/// One client is built for both the `/v1/batch` event and its `/v1/metrics`
/// points, posted sequentially inside one [`TELEMETRY_TIMEOUT`] deadline, so
/// telemetry adds at most ~1s and every failure is swallowed.
pub fn record_and_dispatch(event: &AnalyticsEvent) {
    let options = resolve_options();
    let requests = build_requests(event);
    if requests.is_empty() {
        return;
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(TELEMETRY_TIMEOUT)
        .build()
    else {
        return;
    };
    let authorization = authorization_header(&options.write_key);

    block_on(async {
        let _ = tokio::time::timeout(TELEMETRY_TIMEOUT, async {
            for request in &requests {
                let url = format!("{}{}", options.host, request.path);
                let _ = client
                    .post(&url)
                    .header("authorization", &authorization)
                    .header("content-type", "application/json")
                    .json(&request.body)
                    .send()
                    .await;
            }
        })
        .await;
    });
}

fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use serde_json::Map;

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
    fn base64_encodes_basic_auth_material() {
        assert_eq!(base64(b"key:"), "a2V5Og==");
        assert_eq!(base64(b"k:"), "azo=");
    }

    #[test]
    fn build_requests_splits_event_and_metrics() {
        let requests = build_requests(&sample_event());
        assert_eq!(requests.len(), 2);

        let batch = &requests[0];
        assert_eq!(batch.path, "/v1/batch");
        let item = &batch.body["batch"][0];
        assert_eq!(item["type"], Value::from("track"));
        assert_eq!(item["event"], Value::from("cli.command.completed"));
        assert_eq!(item["context"]["catalogVersion"], Value::from("1.0.0"));

        let metrics = &requests[1];
        assert_eq!(metrics.path, "/v1/metrics");
        let names: Vec<&str> = metrics.body["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| point["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&metric::CLI_COMMAND_COUNT));
        assert!(names.contains(&metric::CLI_DURATION_MS));
        assert_eq!(
            metrics.body["metrics"][0]["attributes"]["command"],
            Value::from("pull")
        );
    }

    #[test]
    fn build_requests_skips_metrics_when_absent() {
        let mut event = sample_event();
        event.properties = Map::new();
        let requests = build_requests(&event);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1/batch");
    }

    #[test]
    fn dispatch_posts_each_request_with_basic_auth() {
        let calls = Rc::new(RefCell::new(Vec::<(String, String, Value)>::new()));
        let recorder = calls.clone();
        let options = DispatchOptions {
            host: "https://collector.test".into(),
            write_key: "secret".into(),
        };
        dispatch(&sample_event(), &options, move |url, auth, body| {
            recorder
                .borrow_mut()
                .push((url.to_string(), auth.to_string(), body.clone()));
        });

        let calls = calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "https://collector.test/v1/batch");
        assert_eq!(calls[1].0, "https://collector.test/v1/metrics");
        assert_eq!(calls[0].1, "Basic c2VjcmV0Og==");
    }
}
