//! Versioned analytics event + metric catalog.
//!
//! Ports `analytics-types.ts`. Event names, property names, metric names, and
//! the catalog version must stay byte-for-byte compatible with the collector
//! (`rig-analytics`), because the panel keys off them.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::core::error::RigError;
use crate::core::time::now_rfc3339_millis;

use super::sanitize::{
    sanitize_agent_ref, sanitize_backend, sanitize_command, sanitize_runtime_location,
    sanitize_runtime_url, sanitize_session_status, sanitize_trigger_token, sanitize_version,
};

pub const CATALOG_VERSION: &str = "1.0.0";

/// Metric names emitted into `/v1/metrics` (and recognized when splitting an
/// event). Values match `ANALYTICS_METRICS` in `analytics-types.ts`.
pub mod metric {
    pub const CLI_DURATION_MS: &str = "rig.cli.duration_ms";
    pub const PULL_DURATION_MS: &str = "rig.pull.duration_ms";
    pub const PULL_BYTES: &str = "rig.pull.bytes";
    pub const SESSION_LAUNCH_DURATION_MS: &str = "rig.session.launch_duration_ms";
    pub const SESSION_RUN_DURATION_MS: &str = "rig.session.run_duration_ms";
    pub const RUNTIME_REQUEST_DURATION_MS: &str = "rig.runtime.request_duration_ms";
    pub const SESSION_PROMPT_COUNT: &str = "rig.session.prompt_count";
    pub const SESSION_RESPONSE_COUNT: &str = "rig.session.response_count";
    pub const SESSION_PROMPT_TO_FIRST_RESPONSE_DURATION_MS: &str =
        "rig.session.prompt_to_first_response_duration_ms";
    pub const SESSION_RESPONSE_DURATION_MS: &str = "rig.session.response_duration_ms";
    pub const SESSION_IDLE_DURATION_MS: &str = "rig.session.idle_duration_ms";
    pub const SESSION_COUNT: &str = "rig.session.count";
    pub const PULL_COUNT: &str = "rig.pull.count";
    pub const CLI_COMMAND_COUNT: &str = "rig.cli.command_count";
    pub const SESSION_FAILURE_COUNT: &str = "rig.session.failure_count";
    pub const PULL_FAILURE_COUNT: &str = "rig.pull.failure_count";
    pub const SESSION_TURN_COUNT: &str = "rig.session.turn_count";
    pub const SESSION_SUSPEND_COUNT: &str = "rig.session.suspend_count";
    pub const SESSION_RESUME_COUNT: &str = "rig.session.resume_count";
    pub const TRIGGER_COUNT: &str = "rig.trigger.count";
    pub const TRIGGER_FAILURE_COUNT: &str = "rig.trigger.failure_count";
    pub const PUBLISH_COUNT: &str = "rig.publish.count";
    pub const PUBLISH_DURATION_MS: &str = "rig.publish.duration_ms";
    pub const PUBLISH_FAILURE_COUNT: &str = "rig.publish.failure_count";
    pub const BUILD_COUNT: &str = "rig.build.count";
    pub const BUILD_DURATION_MS: &str = "rig.build.duration_ms";
    pub const BUILD_FAILURE_COUNT: &str = "rig.build.failure_count";
}

/// Every known metric key. `metrics_from_event` moves keys in this set from
/// event properties into metric points.
pub const ANALYTICS_METRIC_NAMES: &[&str] = &[
    metric::CLI_DURATION_MS,
    metric::PULL_DURATION_MS,
    metric::PULL_BYTES,
    metric::SESSION_LAUNCH_DURATION_MS,
    metric::SESSION_RUN_DURATION_MS,
    metric::RUNTIME_REQUEST_DURATION_MS,
    metric::SESSION_PROMPT_COUNT,
    metric::SESSION_RESPONSE_COUNT,
    metric::SESSION_PROMPT_TO_FIRST_RESPONSE_DURATION_MS,
    metric::SESSION_RESPONSE_DURATION_MS,
    metric::SESSION_IDLE_DURATION_MS,
    metric::SESSION_COUNT,
    metric::PULL_COUNT,
    metric::CLI_COMMAND_COUNT,
    metric::SESSION_FAILURE_COUNT,
    metric::PULL_FAILURE_COUNT,
    metric::SESSION_TURN_COUNT,
    metric::SESSION_SUSPEND_COUNT,
    metric::SESSION_RESUME_COUNT,
    metric::TRIGGER_COUNT,
    metric::TRIGGER_FAILURE_COUNT,
    metric::PUBLISH_COUNT,
    metric::PUBLISH_DURATION_MS,
    metric::PUBLISH_FAILURE_COUNT,
    metric::BUILD_COUNT,
    metric::BUILD_DURATION_MS,
    metric::BUILD_FAILURE_COUNT,
];

/// Sanitizable command paths. The CLI reports the longest leading match and
/// drops every argument.
pub const ANALYTICS_COMMAND_PATHS: &[&str] = &[
    // Noun-first surface (current CLI).
    "agent build",
    "agent list",
    "agent new",
    "agent remove",
    "card serve",
    "completion",
    "config analytics",
    "layer add",
    "layer list",
    "layer new",
    "layer remove",
    "repo remove",
    "runtime list",
    "runtime login",
    "runtime restart",
    "runtime start",
    "runtime status",
    "runtime stop",
    "runtime switch",
    "secrets check",
    "session create",
    "session get",
    "session list",
    "session resume",
    "session suspend",
    "workspace new",
    // Verb-first commands.
    "attach",
    "help",
    "inspect",
    "nuke",
    "publish",
    "pull",
    "shell",
    "update",
    "version",
    // Legacy aliases kept for older clients.
    "build",
    "list-agents",
    "list-layers",
    "push",
    "secrets",
    "stack",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyticsErrorCategory {
    None,
    NotFound,
    PermissionDenied,
    Network,
    Timeout,
    InvalidInput,
    Internal,
    Unknown,
}

impl AnalyticsErrorCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::NotFound => "not_found",
            Self::PermissionDenied => "permission_denied",
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::InvalidInput => "invalid_input",
            Self::Internal => "internal",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyticsResult {
    Success,
    Failure,
}

impl AnalyticsResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    Agent,
    Layer,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Layer => "layer",
        }
    }
}

/// What made rig fetch an image: an explicit `rig pull`, or a run that found
/// the closure missing from its store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullTrigger {
    Pull,
    Run,
}

impl PullTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Run => "run",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnalyticsEvent {
    pub event_id: String,
    pub anonymous_id: String,
    pub name: String,
    pub catalog_version: String,
    pub timestamp: String,
    pub properties: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MetricPoint {
    pub name: String,
    pub value: f64,
    pub unit: String,
    pub attributes: Map<String, Value>,
    pub time: String,
    pub message_id: String,
}

#[derive(Debug, Clone)]
pub struct CommandCompletedInput {
    pub anonymous_id: String,
    pub args: Vec<String>,
    pub cli_version: String,
    pub os: String,
    pub arch: String,
    pub exit_code: i64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AgentPullCompletedInput {
    pub anonymous_id: String,
    pub name: String,
    pub kind: AgentKind,
    pub tag: String,
    /// `sanitize_repository` of the image: the public repository's host,
    /// `oci` or `other`; `None` when the ref names no repository.
    pub repository: Option<&'static str>,
    pub trigger: PullTrigger,
    pub result: AnalyticsResult,
    pub bytes: Option<u64>,
    pub error_category: AnalyticsErrorCategory,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AgentBuildCompletedInput {
    pub anonymous_id: String,
    pub name: String,
    pub tag: String,
    pub result: AnalyticsResult,
    pub error_category: AnalyticsErrorCategory,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AgentPublishCompletedInput {
    pub anonymous_id: String,
    pub name: String,
    pub kind: AgentKind,
    pub tag: String,
    pub result: AnalyticsResult,
    pub error_category: AnalyticsErrorCategory,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct RuntimeConnectedInput {
    pub anonymous_id: String,
    pub runtime_category: String,
    pub runtime_url: Option<String>,
    pub runtime_version: String,
    pub backend: Option<String>,
    pub duration_ms: Option<u64>,
}

fn uuid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
            .expect("uuid regex")
    })
}

pub fn validate_anonymous_id(anonymous_id: &str) -> Result<(), RigError> {
    if uuid_re().is_match(anonymous_id) {
        Ok(())
    } else {
        Err(RigError::new("anonymousId must be a UUID"))
    }
}

fn create_event(
    anonymous_id: &str,
    name: &str,
    properties: Map<String, Value>,
) -> Result<AnalyticsEvent, RigError> {
    validate_anonymous_id(anonymous_id)?;
    Ok(AnalyticsEvent {
        event_id: Uuid::new_v4().to_string(),
        anonymous_id: anonymous_id.to_string(),
        name: name.to_string(),
        catalog_version: CATALOG_VERSION.to_string(),
        timestamp: now_rfc3339_millis(),
        properties,
    })
}

fn require_safe_agent_ref(name: &str, tag: &str) -> Result<(String, String), RigError> {
    match sanitize_agent_ref(&format!("{name}:{tag}")) {
        Some((safe_name, safe_tag)) if safe_name == name && safe_tag == tag => {
            Ok((safe_name, safe_tag))
        }
        _ => Err(RigError::new("agent reference is not safe")),
    }
}

fn failure_count(result: AnalyticsResult) -> i64 {
    match result {
        AnalyticsResult::Failure => 1,
        AnalyticsResult::Success => 0,
    }
}

pub fn command_completed(input: &CommandCompletedInput) -> Result<AnalyticsEvent, RigError> {
    let mut properties = Map::new();
    properties.insert("product".into(), Value::from("rig"));
    properties.insert("command".into(), Value::from(sanitize_command(&input.args)));
    properties.insert("exitCode".into(), Value::from(input.exit_code));
    properties.insert("durationMs".into(), Value::from(input.duration_ms));
    properties.insert(
        "cliVersion".into(),
        Value::from(sanitize_version(Some(&input.cli_version))),
    );
    properties.insert("os".into(), Value::from(input.os.clone()));
    properties.insert("arch".into(), Value::from(input.arch.clone()));
    properties.insert(metric::CLI_COMMAND_COUNT.into(), Value::from(1));
    properties.insert(
        metric::CLI_DURATION_MS.into(),
        Value::from(input.duration_ms),
    );
    create_event(&input.anonymous_id, "cli.command.completed", properties)
}

pub fn agent_pull_completed(input: &AgentPullCompletedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.name, &input.tag)?;
    let mut properties = Map::new();
    properties.insert("name".into(), Value::from(name));
    properties.insert("kind".into(), Value::from(input.kind.as_str()));
    properties.insert("tag".into(), Value::from(tag));
    if let Some(repository) = input.repository {
        properties.insert("repository".into(), Value::from(repository));
    }
    properties.insert("trigger".into(), Value::from(input.trigger.as_str()));
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert(
        "errorCategory".into(),
        Value::from(input.error_category.as_str()),
    );
    properties.insert("durationMs".into(), Value::from(input.duration_ms));
    properties.insert(metric::PULL_COUNT.into(), Value::from(1));
    properties.insert(
        metric::PULL_DURATION_MS.into(),
        Value::from(input.duration_ms),
    );
    properties.insert(
        metric::PULL_FAILURE_COUNT.into(),
        Value::from(failure_count(input.result)),
    );
    if let Some(bytes) = input.bytes {
        properties.insert("bytes".into(), Value::from(bytes));
        properties.insert(metric::PULL_BYTES.into(), Value::from(bytes));
    }
    create_event(&input.anonymous_id, "agent.pull.completed", properties)
}

pub fn agent_build_completed(input: &AgentBuildCompletedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.name, &input.tag)?;
    let mut properties = Map::new();
    properties.insert("name".into(), Value::from(name));
    properties.insert("tag".into(), Value::from(tag));
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert(
        "errorCategory".into(),
        Value::from(input.error_category.as_str()),
    );
    properties.insert("durationMs".into(), Value::from(input.duration_ms));
    properties.insert(metric::BUILD_COUNT.into(), Value::from(1));
    properties.insert(
        metric::BUILD_DURATION_MS.into(),
        Value::from(input.duration_ms),
    );
    properties.insert(
        metric::BUILD_FAILURE_COUNT.into(),
        Value::from(failure_count(input.result)),
    );
    create_event(&input.anonymous_id, "agent.build.completed", properties)
}

pub fn agent_publish_completed(
    input: &AgentPublishCompletedInput,
) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.name, &input.tag)?;
    let mut properties = Map::new();
    properties.insert("name".into(), Value::from(name));
    properties.insert("kind".into(), Value::from(input.kind.as_str()));
    properties.insert("tag".into(), Value::from(tag));
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert(
        "errorCategory".into(),
        Value::from(input.error_category.as_str()),
    );
    properties.insert("durationMs".into(), Value::from(input.duration_ms));
    properties.insert(metric::PUBLISH_COUNT.into(), Value::from(1));
    properties.insert(
        metric::PUBLISH_DURATION_MS.into(),
        Value::from(input.duration_ms),
    );
    properties.insert(
        metric::PUBLISH_FAILURE_COUNT.into(),
        Value::from(failure_count(input.result)),
    );
    create_event(&input.anonymous_id, "agent.publish.completed", properties)
}

pub fn runtime_connected(input: &RuntimeConnectedInput) -> Result<AnalyticsEvent, RigError> {
    let runtime_category = sanitize_runtime_url(input.runtime_url.as_deref())
        .unwrap_or_else(|| sanitize_runtime_location(Some(input.runtime_category.as_str())));
    let mut properties = Map::new();
    properties.insert("runtimeCategory".into(), Value::from(runtime_category));
    properties.insert(
        "runtimeVersion".into(),
        Value::from(sanitize_version(Some(&input.runtime_version))),
    );
    if let Some(backend) = &input.backend {
        properties.insert(
            "backend".into(),
            Value::from(sanitize_backend(Some(backend))),
        );
    }
    if let Some(duration_ms) = input.duration_ms {
        properties.insert("durationMs".into(), Value::from(duration_ms));
        properties.insert(
            metric::RUNTIME_REQUEST_DURATION_MS.into(),
            Value::from(duration_ms),
        );
    }
    create_event(&input.anonymous_id, "runtime.connected", properties)
}

pub fn metric_unit(name: &str) -> &'static str {
    if name.ends_with("_ms") {
        "ms"
    } else if name.ends_with("bytes") {
        "bytes"
    } else {
        "count"
    }
}

fn is_metric_name(name: &str) -> bool {
    ANALYTICS_METRIC_NAMES.contains(&name)
}

pub fn metrics_from_event(event: &AnalyticsEvent) -> Vec<MetricPoint> {
    let mut attributes = Map::new();
    for (key, value) in &event.properties {
        if !is_metric_name(key) {
            attributes.insert(key.clone(), value.clone());
        }
    }
    let mut points = Vec::new();
    for (key, value) in &event.properties {
        if !is_metric_name(key) {
            continue;
        }
        let Some(number) = value.as_f64() else {
            continue;
        };
        if !number.is_finite() {
            continue;
        }
        points.push(MetricPoint {
            name: key.clone(),
            value: number,
            unit: metric_unit(key).to_string(),
            attributes: attributes.clone(),
            time: event.timestamp.clone(),
            message_id: format!("{}:{}", event.event_id, key),
        });
    }
    points
}

// ---- session + trigger builders (runtime) ----

#[derive(Debug, Clone)]
pub struct SessionCreatedInput {
    pub anonymous_id: String,
    pub agent_name: String,
    pub agent_tag: String,
    pub backend: String,
    pub runtime_version: String,
    pub result: AnalyticsResult,
    pub error_category: AnalyticsErrorCategory,
    pub launch_duration_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SessionStartedInput {
    pub anonymous_id: String,
    pub agent_name: String,
    pub agent_tag: String,
    pub backend: String,
    pub runtime_version: String,
    pub result: AnalyticsResult,
    pub start_duration_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SessionCompletedInput {
    pub anonymous_id: String,
    pub agent_name: String,
    pub agent_tag: String,
    pub backend: String,
    pub runtime_version: String,
    pub runtime_location: String,
    pub status: String,
    pub run_duration_ms: i64,
    pub prompt_count: i64,
    pub response_count: i64,
    pub prompt_to_first_response_duration_ms: i64,
    pub response_duration_ms: i64,
    pub idle_duration_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SessionTurnCompletedInput {
    pub anonymous_id: String,
    pub agent_name: String,
    pub agent_tag: String,
    pub backend: String,
    pub result: AnalyticsResult,
    pub prompt_count: i64,
    pub response_count: i64,
    pub prompt_to_first_response_duration_ms: i64,
    pub response_duration_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SessionSuspendedInput {
    pub anonymous_id: String,
    pub agent_name: String,
    pub agent_tag: String,
    pub backend: String,
    pub runtime_version: String,
}

#[derive(Debug, Clone)]
pub struct TriggerHandledInput {
    pub anonymous_id: String,
    pub provider: String,
    pub kind: String,
    pub result: AnalyticsResult,
    pub error_category: AnalyticsErrorCategory,
}

fn session_failure_count(status: &str) -> i64 {
    if status == "failure" || status == "failed" {
        1
    } else {
        0
    }
}

fn agent_props(properties: &mut Map<String, Value>, name: &str, tag: &str, backend: &str) {
    properties.insert("agentName".into(), Value::from(name));
    properties.insert("agentTag".into(), Value::from(tag));
    properties.insert(
        "backend".into(),
        Value::from(sanitize_backend(Some(backend))),
    );
}

pub fn session_created(input: &SessionCreatedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.agent_name, &input.agent_tag)?;
    let mut properties = Map::new();
    agent_props(&mut properties, &name, &tag, &input.backend);
    properties.insert(
        "runtimeVersion".into(),
        Value::from(sanitize_version(Some(&input.runtime_version))),
    );
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert(
        "errorCategory".into(),
        Value::from(input.error_category.as_str()),
    );
    properties.insert(
        "launchDurationMs".into(),
        Value::from(input.launch_duration_ms),
    );
    properties.insert(metric::SESSION_COUNT.into(), Value::from(1));
    properties.insert(
        metric::SESSION_LAUNCH_DURATION_MS.into(),
        Value::from(input.launch_duration_ms),
    );
    properties.insert(
        metric::SESSION_FAILURE_COUNT.into(),
        Value::from(failure_count(input.result)),
    );
    create_event(&input.anonymous_id, "session.created", properties)
}

pub fn session_started(input: &SessionStartedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.agent_name, &input.agent_tag)?;
    let mut properties = Map::new();
    agent_props(&mut properties, &name, &tag, &input.backend);
    properties.insert(
        "runtimeVersion".into(),
        Value::from(sanitize_version(Some(&input.runtime_version))),
    );
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert(
        "startDurationMs".into(),
        Value::from(input.start_duration_ms),
    );
    properties.insert(metric::SESSION_COUNT.into(), Value::from(1));
    properties.insert(
        metric::SESSION_FAILURE_COUNT.into(),
        Value::from(failure_count(input.result)),
    );
    create_event(&input.anonymous_id, "session.started", properties)
}

pub fn session_completed(input: &SessionCompletedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.agent_name, &input.agent_tag)?;
    let mut properties = Map::new();
    agent_props(&mut properties, &name, &tag, &input.backend);
    properties.insert(
        "runtimeVersion".into(),
        Value::from(sanitize_version(Some(&input.runtime_version))),
    );
    properties.insert(
        "runtimeLocation".into(),
        Value::from(sanitize_runtime_location(Some(&input.runtime_location))),
    );
    properties.insert(
        "status".into(),
        Value::from(sanitize_session_status(Some(&input.status))),
    );
    properties.insert("runDurationMs".into(), Value::from(input.run_duration_ms));
    properties.insert("promptCount".into(), Value::from(input.prompt_count));
    properties.insert("responseCount".into(), Value::from(input.response_count));
    properties.insert(
        "promptToFirstResponseDurationMs".into(),
        Value::from(input.prompt_to_first_response_duration_ms),
    );
    properties.insert(
        "responseDurationMs".into(),
        Value::from(input.response_duration_ms),
    );
    properties.insert("idleDurationMs".into(), Value::from(input.idle_duration_ms));
    properties.insert(metric::SESSION_COUNT.into(), Value::from(1));
    properties.insert(
        metric::SESSION_RUN_DURATION_MS.into(),
        Value::from(input.run_duration_ms),
    );
    properties.insert(
        metric::SESSION_PROMPT_COUNT.into(),
        Value::from(input.prompt_count),
    );
    properties.insert(
        metric::SESSION_RESPONSE_COUNT.into(),
        Value::from(input.response_count),
    );
    properties.insert(
        metric::SESSION_PROMPT_TO_FIRST_RESPONSE_DURATION_MS.into(),
        Value::from(input.prompt_to_first_response_duration_ms),
    );
    properties.insert(
        metric::SESSION_RESPONSE_DURATION_MS.into(),
        Value::from(input.response_duration_ms),
    );
    properties.insert(
        metric::SESSION_IDLE_DURATION_MS.into(),
        Value::from(input.idle_duration_ms),
    );
    properties.insert(
        metric::SESSION_FAILURE_COUNT.into(),
        Value::from(session_failure_count(&input.status)),
    );
    create_event(&input.anonymous_id, "session.completed", properties)
}

pub fn session_turn_completed(
    input: &SessionTurnCompletedInput,
) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.agent_name, &input.agent_tag)?;
    let mut properties = Map::new();
    agent_props(&mut properties, &name, &tag, &input.backend);
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert("promptCount".into(), Value::from(input.prompt_count));
    properties.insert("responseCount".into(), Value::from(input.response_count));
    properties.insert(
        "promptToFirstResponseDurationMs".into(),
        Value::from(input.prompt_to_first_response_duration_ms),
    );
    properties.insert(
        "responseDurationMs".into(),
        Value::from(input.response_duration_ms),
    );
    properties.insert(metric::SESSION_TURN_COUNT.into(), Value::from(1));
    properties.insert(
        metric::SESSION_PROMPT_COUNT.into(),
        Value::from(input.prompt_count),
    );
    properties.insert(
        metric::SESSION_RESPONSE_COUNT.into(),
        Value::from(input.response_count),
    );
    properties.insert(
        metric::SESSION_PROMPT_TO_FIRST_RESPONSE_DURATION_MS.into(),
        Value::from(input.prompt_to_first_response_duration_ms),
    );
    properties.insert(
        metric::SESSION_RESPONSE_DURATION_MS.into(),
        Value::from(input.response_duration_ms),
    );
    create_event(&input.anonymous_id, "session.turn.completed", properties)
}

pub fn session_suspended(input: &SessionSuspendedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.agent_name, &input.agent_tag)?;
    let mut properties = Map::new();
    agent_props(&mut properties, &name, &tag, &input.backend);
    properties.insert(
        "runtimeVersion".into(),
        Value::from(sanitize_version(Some(&input.runtime_version))),
    );
    properties.insert(metric::SESSION_SUSPEND_COUNT.into(), Value::from(1));
    create_event(&input.anonymous_id, "session.suspended", properties)
}

pub fn session_resumed(input: &SessionSuspendedInput) -> Result<AnalyticsEvent, RigError> {
    let (name, tag) = require_safe_agent_ref(&input.agent_name, &input.agent_tag)?;
    let mut properties = Map::new();
    agent_props(&mut properties, &name, &tag, &input.backend);
    properties.insert(
        "runtimeVersion".into(),
        Value::from(sanitize_version(Some(&input.runtime_version))),
    );
    properties.insert(metric::SESSION_RESUME_COUNT.into(), Value::from(1));
    create_event(&input.anonymous_id, "session.resumed", properties)
}

pub fn trigger_handled(input: &TriggerHandledInput) -> Result<AnalyticsEvent, RigError> {
    let mut properties = Map::new();
    properties.insert(
        "provider".into(),
        Value::from(sanitize_trigger_token(Some(&input.provider))),
    );
    properties.insert(
        "kind".into(),
        Value::from(sanitize_trigger_token(Some(&input.kind))),
    );
    properties.insert("result".into(), Value::from(input.result.as_str()));
    properties.insert(
        "errorCategory".into(),
        Value::from(input.error_category.as_str()),
    );
    properties.insert(metric::TRIGGER_COUNT.into(), Value::from(1));
    properties.insert(
        metric::TRIGGER_FAILURE_COUNT.into(),
        Value::from(failure_count(input.result)),
    );
    create_event(&input.anonymous_id, "trigger.handled", properties)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anonymous() -> String {
        "11111111-1111-4111-8111-111111111111".to_string()
    }

    fn sample_event() -> AnalyticsEvent {
        AnalyticsEvent {
            event_id: "22222222-2222-4222-8222-222222222222".to_string(),
            anonymous_id: anonymous(),
            name: "cli.command.completed".to_string(),
            catalog_version: CATALOG_VERSION.to_string(),
            timestamp: "2026-10-02T00:00:00.000Z".to_string(),
            properties: Map::new(),
        }
    }

    #[test]
    fn catalog_version_is_one_zero_zero() {
        assert_eq!(CATALOG_VERSION, "1.0.0");
    }

    #[test]
    fn command_completed_uses_exact_event_name_and_metrics() {
        let event = command_completed(&CommandCompletedInput {
            anonymous_id: anonymous(),
            args: vec!["pull".into(), "deepwriter".into(), "--json".into()],
            cli_version: "1.2.3".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            exit_code: 0,
            duration_ms: 42,
        })
        .unwrap();
        assert_eq!(event.name, "cli.command.completed");
        assert_eq!(event.catalog_version, "1.0.0");
        assert_eq!(event.properties["product"], Value::from("rig"));
        assert_eq!(event.properties["command"], Value::from("pull"));
        assert_eq!(event.properties["durationMs"], Value::from(42));
        assert_eq!(event.properties[metric::CLI_COMMAND_COUNT], Value::from(1));
        assert_eq!(event.properties[metric::CLI_DURATION_MS], Value::from(42));
    }

    #[test]
    fn metrics_from_event_splits_known_metric_keys() {
        let mut event = sample_event();
        event
            .properties
            .insert("command".into(), Value::from("pull"));
        event
            .properties
            .insert(metric::PULL_COUNT.into(), Value::from(1));
        event
            .properties
            .insert(metric::PULL_BYTES.into(), Value::from(2048));
        event
            .properties
            .insert(metric::PULL_DURATION_MS.into(), Value::from(1500));

        let points = metrics_from_event(&event);

        assert_eq!(points.len(), 3);
        assert!(!points.iter().any(|p| p.name == "command"));

        let bytes = points
            .iter()
            .find(|p| p.name == metric::PULL_BYTES)
            .expect("bytes point");
        assert_eq!(bytes.value, 2048.0);
        assert_eq!(bytes.unit, "bytes");
        assert_eq!(
            bytes.message_id,
            format!("{}:{}", event.event_id, metric::PULL_BYTES)
        );
        assert_eq!(bytes.attributes["command"], Value::from("pull"));

        let duration = points
            .iter()
            .find(|p| p.name == metric::PULL_DURATION_MS)
            .expect("duration point");
        assert_eq!(duration.unit, "ms");

        let count = points
            .iter()
            .find(|p| p.name == metric::PULL_COUNT)
            .expect("count point");
        assert_eq!(count.unit, "count");
    }

    #[test]
    fn metrics_from_event_ignores_non_number_and_unknown_keys() {
        let mut event = sample_event();
        event
            .properties
            .insert("name".into(), Value::from("deepwriter"));
        event
            .properties
            .insert(metric::PULL_COUNT.into(), Value::from("not-a-number"));
        assert!(metrics_from_event(&event).is_empty());
    }

    #[test]
    fn agent_pull_records_repository_and_trigger() {
        let event = agent_pull_completed(&AgentPullCompletedInput {
            anonymous_id: anonymous(),
            name: "agency-tester".into(),
            kind: AgentKind::Agent,
            tag: "latest".into(),
            repository: Some("repo.slopkit.dev"),
            trigger: PullTrigger::Run,
            result: AnalyticsResult::Success,
            bytes: Some(10),
            error_category: AnalyticsErrorCategory::None,
            duration_ms: 1,
        })
        .unwrap();
        assert_eq!(
            event.properties["repository"],
            Value::from("repo.slopkit.dev")
        );
        assert_eq!(event.properties["trigger"], Value::from("run"));

        let bare = agent_pull_completed(&AgentPullCompletedInput {
            anonymous_id: anonymous(),
            name: "agency-tester".into(),
            kind: AgentKind::Agent,
            tag: "latest".into(),
            repository: None,
            trigger: PullTrigger::Pull,
            result: AnalyticsResult::Success,
            bytes: None,
            error_category: AnalyticsErrorCategory::None,
            duration_ms: 1,
        })
        .unwrap();
        assert!(!bare.properties.contains_key("repository"));
        assert_eq!(bare.properties["trigger"], Value::from("pull"));
    }

    #[test]
    fn agent_pull_rejects_unsafe_refs() {
        let bad = agent_pull_completed(&AgentPullCompletedInput {
            anonymous_id: anonymous(),
            name: "../evil".into(),
            kind: AgentKind::Agent,
            tag: "latest".into(),
            repository: None,
            trigger: PullTrigger::Pull,
            result: AnalyticsResult::Success,
            bytes: None,
            error_category: AnalyticsErrorCategory::None,
            duration_ms: 1,
        });
        assert!(bad.is_err());
    }

    #[test]
    fn runtime_connected_categorizes_local_url() {
        let event = runtime_connected(&RuntimeConnectedInput {
            anonymous_id: anonymous(),
            runtime_category: "unknown".into(),
            runtime_url: Some("https://127.0.0.1:7443".into()),
            runtime_version: "1.0.0".into(),
            backend: Some("nix".into()),
            duration_ms: Some(10),
        })
        .unwrap();
        assert_eq!(event.name, "runtime.connected");
        assert_eq!(event.properties["runtimeCategory"], Value::from("local"));
        assert_eq!(
            event.properties[metric::RUNTIME_REQUEST_DURATION_MS],
            Value::from(10)
        );
    }
}
