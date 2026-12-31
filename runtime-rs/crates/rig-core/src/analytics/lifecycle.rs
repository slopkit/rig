//! Command lifecycle and per-command operation events.
//!
//! Ports the parts of `analytics-lifecycle.ts` the CLI owns: wrap one command
//! with timing to record `cli.command.completed`, and record the pull, build,
//! publish, and runtime events from the commands that produce them.
//!
//! [`client::record_and_dispatch`] deliberately ignores `[analytics] enabled`.
//! Every path here gates on [`config_enabled`] first, so `rig config analytics
//! off` stops all sends. A missing config counts as enabled, one that cannot be
//! read or parsed as disabled: it may be the user's opt-out.

use std::sync::OnceLock;
use std::time::Instant;

use regex::Regex;

use crate::analytics::client::{self, Dispatch};
use crate::analytics::config;
use crate::analytics::event::{
    self, AgentBuildCompletedInput, AgentKind, AgentPublishCompletedInput, AgentPullCompletedInput,
    AnalyticsErrorCategory, AnalyticsEvent, AnalyticsResult, PullTrigger, RuntimeConnectedInput,
};
use crate::analytics::install_id;
use crate::analytics::sanitize::{error_category, ErrorInfo};
use crate::core::error::RigError;

/// Receives a fully-built analytics event. Production posts it over HTTP;
/// tests record in memory so no socket is opened.
pub trait Sink {
    fn record(&self, event: &AnalyticsEvent);
}

/// Production sink: fire-and-forget HTTP through the collector client.
pub struct HttpSink;

impl Sink for HttpSink {
    fn record(&self, event: &AnalyticsEvent) {
        client::record_and_dispatch(event);
    }
}

/// One command invocation, as seen by the lifecycle wrapper.
pub struct Lifecycle<'a> {
    pub args: &'a [String],
    pub cli_version: &'a str,
    pub enabled: bool,
    pub anonymous_id: String,
    pub sink: &'a dyn Sink,
}

/// Commands that never instrument: trivial local output (`version`, `help`,
/// `completion`), pure local config (`config`), and state-destroying `nuke`.
/// Skipping these avoids tokio startup, a network round trip, and recreating a
/// data directory that the command just removed.
pub const SKIPPED_COMMANDS: &[&str] = &["version", "help", "completion", "config", "nuke"];

/// True when `args` names a command that must not touch analytics at all.
/// An empty argv (`rig`) prints help and is skipped too. Leading global flags
/// (`--json`, `--color <when>`, `-v`, `-q`) are stepped over first.
pub fn should_skip(args: &[String]) -> bool {
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "--json" | "-q" | "--quiet" | "-v" | "--verbose" => index += 1,
            "--color" => index += 2,
            _ if arg.starts_with("--color=") => index += 1,
            _ if arg.len() > 1 && arg.starts_with('-') && arg[1..].bytes().all(|b| b == b'v') => {
                index += 1
            }
            _ => break,
        }
    }
    let Some(first) = args.get(index) else {
        return true;
    };
    matches!(first.as_str(), "--version" | "-V" | "--help" | "-h")
        || SKIPPED_COMMANDS.contains(&first.as_str())
}

/// `[analytics] enabled`: `true` without a config, `false` when the config
/// cannot be read or parsed.
/// `DO_NOT_TRACK` and `SLOPKIT_ANALYTICS=off` turn it off, as they do for
/// every SlopKit CLI.
pub fn config_enabled() -> bool {
    if env_opts_out(
        crate::core::env::var("DO_NOT_TRACK").ok().as_deref(),
        crate::core::env::var("SLOPKIT_ANALYTICS").ok().as_deref(),
    ) {
        return false;
    }
    config_file_enabled(&config::config_path())
}

fn config_file_enabled(path: &std::path::Path) -> bool {
    match config::load_from(path) {
        Ok(config) => config.enabled,
        Err(_) => false,
    }
}

/// `DO_NOT_TRACK` set to anything but `0`/`false`, or `SLOPKIT_ANALYTICS`
/// set to `0`/`off`/`false`/`no`. Matches `slopkit_analytics::cli`.
pub fn env_opts_out(do_not_track: Option<&str>, slopkit_analytics: Option<&str>) -> bool {
    let falsy = |value: &str| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        )
    };
    let dnt = do_not_track.filter(|value| !value.trim().is_empty());
    let flag = slopkit_analytics.filter(|value| !value.trim().is_empty());
    dnt.is_some_and(|value| !falsy(value)) || flag.is_some_and(falsy)
}

/// `Math.max(1, Date.now() - startedAt)` in milliseconds.
pub fn elapsed_ms(started: Instant) -> u64 {
    let millis = started.elapsed().as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX).max(1)
}

/// `process.platform`-style OS name.
fn host_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// `process.arch`-style CPU name.
fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

/// Wrap `run` with analytics timing. `enabled` is read before the command runs,
/// so a command that flips the setting runs under the prior value. `config` is
/// skipped entirely (see [`SKIPPED_COMMANDS`]), so it never records itself.
///
/// The installation id is loaded *after* the command finishes: creating its
/// data directory before the command would make a fresh workspace look
/// non-empty to `rig layer|agent new`.
pub fn with_analytics<F>(args: &[String], cli_version: &str, run: F) -> i32
where
    F: FnOnce() -> i32,
{
    if should_skip(args) {
        return run();
    }
    let enabled = config_enabled();
    let started = Instant::now();
    let exit_code = run();
    if enabled {
        let anonymous_id = install_id::load();
        record_command_completion(
            &HttpSink,
            args,
            cli_version,
            &anonymous_id,
            exit_code,
            started,
        );
    }
    exit_code
}

/// Testable lifecycle core: time `run`, then record one `cli.command.completed`
/// when `enabled`.
pub fn run_lifecycle<F>(lifecycle: &Lifecycle, run: F) -> i32
where
    F: FnOnce() -> i32,
{
    let started = Instant::now();
    let exit_code = run();
    if lifecycle.enabled {
        record_command_completion(
            lifecycle.sink,
            lifecycle.args,
            lifecycle.cli_version,
            &lifecycle.anonymous_id,
            exit_code,
            started,
        );
    }
    exit_code
}

fn record_command_completion(
    sink: &dyn Sink,
    args: &[String],
    cli_version: &str,
    anonymous_id: &str,
    exit_code: i32,
    started: Instant,
) {
    let input = event::CommandCompletedInput {
        anonymous_id: anonymous_id.to_string(),
        args: args.to_vec(),
        cli_version: cli_version.to_string(),
        os: host_os().to_string(),
        arch: host_arch().to_string(),
        exit_code: i64::from(exit_code),
        duration_ms: elapsed_ms(started),
    };
    if let Ok(event) = event::command_completed(&input) {
        sink.record(&event);
    }
}

/// Best-effort dispatch of one already-built operation event. Honors
/// `[analytics] enabled`.
pub fn record_operation(event: &AnalyticsEvent) {
    record_operation_with(&HttpSink, config_enabled(), event);
}

/// Gate + send seam. A disabled setting drops the event; a sink error is the
/// sink's concern.
pub fn record_operation_with(sink: &dyn Sink, enabled: bool, event: &AnalyticsEvent) {
    if enabled {
        sink.record(event);
    }
}

/// A status code after an explicit status word, so stray 401/403/404 digits in
/// byte counts and sizes never misclassify an error.
fn status_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?i)\b(?:http|status|returned|code|error)\s*[:=]?\s*(401|403|404)\b")
            .expect("status regex")
    })
}

fn status_code(message: &str) -> Option<u16> {
    status_re()
        .captures(message)
        .and_then(|caps| caps.get(1))
        .and_then(|code| code.as_str().parse().ok())
}

/// Reduce a [`RigError`] to the same categories `errorCategory(e)` maps from a
/// JavaScript error. Rust errors carry only a message, so classify by content:
/// status words and reason phrases first, then network/input tokens.
pub fn error_category_for(error: &RigError) -> AnalyticsErrorCategory {
    let message = error.message.to_ascii_lowercase();
    let mut info = ErrorInfo {
        name: Some("Error".to_string()),
        ..Default::default()
    };
    let status = status_code(&message);
    if message.contains("timed out") || message.contains("timeout") {
        info.name = Some("TimeoutError".to_string());
    } else if status == Some(401) || message.contains("unauthorized") {
        info.status = Some(401);
    } else if status == Some(403)
        || message.contains("forbidden")
        || message.contains("permission denied")
    {
        info.status = Some(403);
    } else if status == Some(404)
        || message.contains("not found")
        || message.contains("no such file")
    {
        info.status = Some(404);
    } else if message.contains("connection")
        || message.contains("refused")
        || message.contains("network")
        || message.contains("dns")
        || message.contains("sending request")
        || message.contains("connect")
    {
        info.name = Some("NetworkError".to_string());
    } else if message.contains("invalid") || message.contains("usage") {
        info.name = Some("InputError".to_string());
    }
    error_category(Some(&info))
}

/// Inputs for an `agent.pull.completed` event, minus the anonymous id.
#[derive(Debug, Clone)]
pub struct PullCompleted {
    pub name: String,
    pub kind: AgentKind,
    pub tag: String,
    pub repository: Option<&'static str>,
    pub trigger: PullTrigger,
    pub result: AnalyticsResult,
    pub bytes: Option<u64>,
    pub error_category: AnalyticsErrorCategory,
    pub duration_ms: u64,
}

/// Inputs for an `agent.build.completed` event, minus the anonymous id.
#[derive(Debug, Clone)]
pub struct BuildCompleted {
    pub name: String,
    pub tag: String,
    pub result: AnalyticsResult,
    pub error_category: AnalyticsErrorCategory,
    pub duration_ms: u64,
}

/// Inputs for an `agent.publish.completed` event, minus the anonymous id.
#[derive(Debug, Clone)]
pub struct PublishCompleted {
    pub name: String,
    pub kind: AgentKind,
    pub tag: String,
    pub result: AnalyticsResult,
    pub error_category: AnalyticsErrorCategory,
    pub duration_ms: u64,
}

/// Inputs for a `runtime.connected` event, minus the anonymous id.
#[derive(Debug, Clone)]
pub struct RuntimeConnected {
    pub runtime_category: String,
    pub runtime_url: Option<String>,
    pub runtime_version: String,
    pub backend: Option<String>,
    pub duration_ms: Option<u64>,
}

fn emit_pull(sink: &dyn Sink, enabled: bool, anonymous_id: &str, input: PullCompleted) {
    if !enabled {
        return;
    }
    let built = event::agent_pull_completed(&AgentPullCompletedInput {
        anonymous_id: anonymous_id.to_string(),
        name: input.name,
        kind: input.kind,
        tag: input.tag,
        repository: input.repository,
        trigger: input.trigger,
        result: input.result,
        bytes: input.bytes,
        error_category: input.error_category,
        duration_ms: input.duration_ms,
    });
    if let Ok(event) = built {
        sink.record(&event);
    }
}

fn emit_build(sink: &dyn Sink, enabled: bool, anonymous_id: &str, input: BuildCompleted) {
    if !enabled {
        return;
    }
    let built = event::agent_build_completed(&AgentBuildCompletedInput {
        anonymous_id: anonymous_id.to_string(),
        name: input.name,
        tag: input.tag,
        result: input.result,
        error_category: input.error_category,
        duration_ms: input.duration_ms,
    });
    if let Ok(event) = built {
        sink.record(&event);
    }
}

fn publish_event(anonymous_id: &str, input: PublishCompleted) -> Option<AnalyticsEvent> {
    event::agent_publish_completed(&AgentPublishCompletedInput {
        anonymous_id: anonymous_id.to_string(),
        name: input.name,
        kind: input.kind,
        tag: input.tag,
        result: input.result,
        error_category: input.error_category,
        duration_ms: input.duration_ms,
    })
    .ok()
}

fn emit_runtime(sink: &dyn Sink, enabled: bool, anonymous_id: &str, input: RuntimeConnected) {
    if !enabled {
        return;
    }
    let built = event::runtime_connected(&RuntimeConnectedInput {
        anonymous_id: anonymous_id.to_string(),
        runtime_category: input.runtime_category,
        runtime_url: input.runtime_url,
        runtime_version: input.runtime_version,
        backend: input.backend,
        duration_ms: input.duration_ms,
    });
    if let Ok(event) = built {
        sink.record(&event);
    }
}

/// Record an `agent.pull.completed`; no-op when analytics is disabled.
pub fn record_pull(input: PullCompleted) {
    if !config_enabled() {
        return;
    }
    emit_pull(&HttpSink, true, &install_id::load(), input);
}

/// Record an `agent.build.completed`; no-op when analytics is disabled.
pub fn record_build(input: BuildCompleted) {
    if !config_enabled() {
        return;
    }
    emit_build(&HttpSink, true, &install_id::load(), input);
}

/// Start sending an `agent.publish.completed` for each image, in the background;
/// no-op when analytics is disabled.
pub fn start_publishes(inputs: Vec<PublishCompleted>) -> Dispatch {
    if inputs.is_empty() || !config_enabled() {
        return Dispatch::none();
    }
    let anonymous_id = install_id::load();
    client::dispatch_in_background(
        inputs
            .into_iter()
            .filter_map(|input| publish_event(&anonymous_id, input))
            .collect(),
    )
}

/// Record a `runtime.connected`; no-op when analytics is disabled.
pub fn record_runtime(input: RuntimeConnected) {
    if !config_enabled() {
        return;
    }
    emit_runtime(&HttpSink, true, &install_id::load(), input);
}

#[cfg(test)]
mod tests {
    #[test]
    fn do_not_track_and_slopkit_analytics_opt_out() {
        use super::env_opts_out;
        assert!(!env_opts_out(None, None));
        assert!(env_opts_out(Some("1"), None));
        assert!(!env_opts_out(Some("0"), None));
        assert!(!env_opts_out(Some(""), None));
        assert!(env_opts_out(None, Some("off")));
        assert!(!env_opts_out(None, Some("on")));
    }

    #[test]
    fn a_config_that_cannot_be_read_sends_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(super::config_file_enabled(&path), "no file is the default");
        for (text, enabled) in [
            ("[analytics]\nenabled = true\n", true),
            ("[analytics]\nenabled = false\n", false),
            ("[analytics]\nenabled = \"false\"\n", false),
            ("[analytics\n", false),
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(super::config_file_enabled(&path), enabled, "{text}");
        }
    }

    use std::cell::RefCell;

    use serde_json::Value;

    use super::*;

    const ANONYMOUS_ID: &str = "11111111-1111-4111-8111-111111111111";

    #[derive(Default)]
    struct Recording {
        events: RefCell<Vec<AnalyticsEvent>>,
    }

    impl Sink for Recording {
        fn record(&self, event: &AnalyticsEvent) {
            self.events.borrow_mut().push(event.clone());
        }
    }

    fn words(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn should_skip_covers_trivial_and_state_destroying_commands() {
        for args in [
            vec!["version"],
            vec!["help"],
            vec!["help", "layer"],
            vec!["completion", "bash"],
            vec!["config", "analytics", "on"],
            vec!["nuke", "--confirm"],
            vec!["--version"],
            vec!["-V"],
            vec!["--help"],
            vec!["-h"],
            vec!["--json", "version"],
            vec!["--color", "never", "version"],
            vec!["--color=never", "help"],
            vec!["-q", "completion", "bash"],
        ] {
            let args = words(&args);
            assert!(should_skip(&args), "should skip: {args:?}");
        }
        assert!(should_skip(&[]), "bare rig prints help and should skip");
        for args in [
            vec!["pull", "deepwriter"],
            vec!["agent", "build", "x"],
            vec!["inspect", "x"],
            vec!["update"],
        ] {
            let args = words(&args);
            assert!(!should_skip(&args), "should not skip: {args:?}");
        }
    }

    #[test]
    fn disabled_lifecycle_does_not_record_or_dispatch() {
        let sink = Recording::default();
        let args = words(&["help"]);
        let lifecycle = Lifecycle {
            args: &args,
            cli_version: "1.2.3",
            enabled: false,
            anonymous_id: ANONYMOUS_ID.to_string(),
            sink: &sink,
        };

        let code = run_lifecycle(&lifecycle, || 7);

        assert_eq!(code, 7);
        assert!(sink.events.borrow().is_empty());
    }

    #[test]
    fn enabled_lifecycle_records_one_sanitized_command_completion() {
        let sink = Recording::default();
        let args = words(&["pull", "deepwriter", "--json"]);
        let lifecycle = Lifecycle {
            args: &args,
            cli_version: "1.2.3",
            enabled: true,
            anonymous_id: ANONYMOUS_ID.to_string(),
            sink: &sink,
        };

        let code = run_lifecycle(&lifecycle, || 0);

        assert_eq!(code, 0);
        let events = sink.events.borrow();
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.name, "cli.command.completed");
        assert_eq!(event.properties["command"], Value::from("pull"));
        assert_eq!(event.properties["exitCode"], Value::from(0));
        assert_eq!(event.properties["cliVersion"], Value::from("1.2.3"));
        assert!(event.properties["durationMs"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn failed_lifecycle_records_the_exit_code() {
        let sink = Recording::default();
        let args = words(&["inspect", "x"]);
        let lifecycle = Lifecycle {
            args: &args,
            cli_version: "1.2.3",
            enabled: true,
            anonymous_id: ANONYMOUS_ID.to_string(),
            sink: &sink,
        };

        assert_eq!(run_lifecycle(&lifecycle, || 1), 1);

        let events = sink.events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].properties["command"], Value::from("inspect"));
        assert_eq!(events[0].properties["exitCode"], Value::from(1));
    }

    #[test]
    fn pull_failure_records_failure_and_category() {
        let sink = Recording::default();
        emit_pull(
            &sink,
            true,
            ANONYMOUS_ID,
            PullCompleted {
                name: "deepwriter".to_string(),
                kind: AgentKind::Agent,
                tag: "latest".to_string(),
                repository: None,
                trigger: PullTrigger::Pull,
                result: AnalyticsResult::Failure,
                bytes: None,
                error_category: AnalyticsErrorCategory::Network,
                duration_ms: 12,
            },
        );

        let events = sink.events.borrow();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].name, "agent.pull.completed");
        assert_eq!(events[0].properties["result"], Value::from("failure"));
        assert_eq!(
            events[0].properties["errorCategory"],
            Value::from("network")
        );
        assert_eq!(events[0].properties["name"], Value::from("deepwriter"));
    }

    #[test]
    fn disabled_operation_event_is_dropped() {
        let sink = Recording::default();
        emit_pull(
            &sink,
            false,
            ANONYMOUS_ID,
            PullCompleted {
                name: "deepwriter".to_string(),
                kind: AgentKind::Agent,
                tag: "latest".to_string(),
                repository: None,
                trigger: PullTrigger::Pull,
                result: AnalyticsResult::Success,
                bytes: Some(10),
                error_category: AnalyticsErrorCategory::None,
                duration_ms: 3,
            },
        );
        assert!(sink.events.borrow().is_empty());
    }

    #[test]
    fn record_operation_with_gates_on_enabled() {
        let sink = Recording::default();
        let event = event::command_completed(&event::CommandCompletedInput {
            anonymous_id: ANONYMOUS_ID.to_string(),
            args: words(&["pull"]),
            cli_version: "1.2.3".to_string(),
            os: "linux".to_string(),
            arch: "x64".to_string(),
            exit_code: 0,
            duration_ms: 5,
        })
        .unwrap();

        record_operation_with(&sink, false, &event);
        assert!(sink.events.borrow().is_empty());

        record_operation_with(&sink, true, &event);
        assert_eq!(sink.events.borrow().len(), 1);
    }

    #[test]
    fn error_categories_map_from_messages() {
        assert_eq!(
            error_category_for(&RigError::new("request timed out")),
            AnalyticsErrorCategory::Timeout
        );
        assert_eq!(
            error_category_for(&RigError::new("server returned 404")),
            AnalyticsErrorCategory::NotFound
        );
        assert_eq!(
            error_category_for(&RigError::new("connection refused")),
            AnalyticsErrorCategory::Network
        );
        assert_eq!(
            error_category_for(&RigError::new("invalid argument")),
            AnalyticsErrorCategory::InvalidInput
        );
        assert_eq!(
            error_category_for(&RigError::new("boom")),
            AnalyticsErrorCategory::Internal
        );
    }

    #[test]
    fn error_categories_ignore_stray_digits() {
        for message in [
            "downloaded 1404 bytes",
            "wrote 404 bytes",
            "size 1401 and 1403",
        ] {
            assert_eq!(
                error_category_for(&RigError::new(message)),
                AnalyticsErrorCategory::Internal,
                "{message:?} must not look like a status"
            );
        }
        assert_eq!(
            error_category_for(&RigError::new("HTTP 404 Not Found")),
            AnalyticsErrorCategory::NotFound
        );
    }
}
