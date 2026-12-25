//! `rig attach` and `rig shell`.

use std::io::{IsTerminal, Write};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::attach::{self, AttachOptions, Surface};
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::{is_local_url, resolve_flag};
use crate::runtime::supervisor;
use rig_core::session_wire::AttachInfo;

/// Resolve `--runtime` (a URL or a saved name, like every other command) and
/// auto-start the local runtime when no runtime was named.
fn endpoint_and_client(
    out: &Output,
    runtime: Option<&str>,
) -> Result<(crate::runtime::endpoint::RuntimeEndpoint, RuntimeClient), i32> {
    let paths = Paths::from_env();
    let endpoint = match resolve_flag(&paths, runtime) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            out.error(&err);
            return Err(1);
        }
    };
    if runtime.is_none() && is_local_url(&endpoint.base_url) {
        if let Err(err) = supervisor::background(&paths, None, None) {
            out.error(&err);
            return Err(1);
        }
    }
    match RuntimeClient::new(endpoint.clone()) {
        Ok(client) => Ok((endpoint, client)),
        Err(err) => {
            out.error(&err);
            Err(1)
        }
    }
}

pub fn attach(out: &Output, target: &str, runtime: Option<&str>) -> i32 {
    let (endpoint, client) = match endpoint_and_client(out, runtime) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let info = match block_on(client.attach_info(target)) {
        Ok(info) => info,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if !std::io::stdin().is_terminal() {
        out.print_json(&info);
        eprintln!("hint: run in a TTY for interactive attach");
        return 0;
    }
    let info = match surface_for(&info) {
        AttachTarget::Terminal(info) => info,
        AttachTarget::Transcript => {
            eprintln!(
                "rig: {} has no terminal; following its transcript (Ctrl-C leaves, the session keeps running)",
                info.name.as_deref().unwrap_or(&info.session_id)
            );
            return super::run::logs(out, target, true, false, runtime);
        }
        AttachTarget::Process => info,
    };
    let opts = AttachOptions {
        surface: Surface::Attach,
        script_lines: None,
        timeout_ms: 24 * 60 * 60 * 1000,
        raw_secrets: false,
    };
    report(
        out,
        block_on(attach::run(&endpoint, &info, opts)).map(|_| ()),
    )
}

pub fn shell(
    out: &Output,
    target: &str,
    script: Option<&str>,
    raw_secrets: bool,
    runtime: Option<&str>,
) -> i32 {
    let (endpoint, client) = match endpoint_and_client(out, runtime) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let resolved;
    let target = if is_path_target(target) {
        resolved = match block_on(session_for_path(&client, target)) {
            Ok(id) => id,
            Err(code) => return code,
        };
        resolved.as_str()
    } else {
        target
    };
    let info = match block_on(client.shell_info(target)) {
        Ok(info) => info,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };

    if let Some(script) = script {
        let mut lines: Vec<String> = script
            .split(';')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        lines.push("exit".to_string());
        let opts = AttachOptions {
            surface: Surface::Shell,
            script_lines: Some(lines),
            timeout_ms: 15_000,
            raw_secrets,
        };
        return match block_on(attach::run(&endpoint, &info, opts)) {
            Ok(output) => {
                let stdout = std::io::stdout();
                let mut lock = stdout.lock();
                let _ = lock.write_all(output.as_bytes());
                let _ = lock.flush();
                0
            }
            Err(err) => {
                out.error(&err);
                1
            }
        };
    }

    if !std::io::stdin().is_terminal() {
        out.print_json(&info);
        eprintln!("hint: run in a TTY to attach the session shell");
        return 0;
    }
    let opts = AttachOptions {
        surface: Surface::Shell,
        script_lines: None,
        timeout_ms: 24 * 60 * 60 * 1000,
        raw_secrets,
    };
    report(
        out,
        block_on(attach::run(&endpoint, &info, opts)).map(|_| ()),
    )
}

/// `rig shell .` and `rig shell <path>` name a workdir, not a session: `.`,
/// `..`, or a path that starts at `/`, `./` or `../`. Anything else is a
/// session name or id.
fn is_path_target(target: &str) -> bool {
    matches!(target, "." | "..")
        || target.starts_with('/')
        || target.starts_with("./")
        || target.starts_with("../")
}

/// The session whose workdir is `target`, resumed when it is stopped or
/// parked. Errors are printed here; the `Err` is the exit code.
async fn session_for_path(client: &RuntimeClient, target: &str) -> Result<String, i32> {
    let path = absolute_path(target);
    let sessions = match client.list_include(Some("archived")).await {
        Ok(sessions) => sessions,
        Err(err) => {
            eprintln!("rig: {}", err.message);
            return Err(1);
        }
    };
    let session = match pick_by_workdir(&sessions, &path) {
        WorkdirPick::One(session) => session,
        WorkdirPick::None => {
            eprintln!(
                "rig: no live or resumable session works in {}",
                path.display()
            );
            return Err(1);
        }
        WorkdirPick::Several(matches) => {
            eprintln!(
                "rig: {} sessions work in {}; pick one with `rig shell <session>`:",
                matches.len(),
                path.display()
            );
            for session in matches {
                eprintln!(
                    "  {}  {}  {}  {}",
                    session.label(),
                    session.status,
                    session.agent,
                    session.created_at.as_deref().unwrap_or("")
                );
            }
            return Err(2);
        }
    };
    if !matches!(session.status.as_str(), "creating" | "running" | "idle") {
        eprintln!("rig: resuming {} ({})", session.label(), session.status);
        if let Err(err) = client.resume(&session.id).await {
            eprintln!("rig: {}", err.message);
            return Err(1);
        }
    }
    Ok(session.id.clone())
}

/// `target` as an absolute path, symlinks resolved when it exists, so `.` in a
/// T3 worktree matches the path the editor sent as `cwd`.
fn absolute_path(target: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(target);
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug)]
enum WorkdirPick<'a> {
    None,
    One(&'a crate::runtime::session::RuntimeSession),
    /// Newest first.
    Several(Vec<&'a crate::runtime::session::RuntimeSession>),
}

/// Pick the session working in `path`: its guest workdir, or the host path a
/// `host` workdir binds. Failed and recycled sessions cannot be entered, and
/// an unbound one (no agent picked yet) has no files or processes to enter. A
/// live session wins over a stopped or archived one; within the winning group
/// exactly one match is taken, several are listed newest first.
fn pick_by_workdir<'a>(
    sessions: &'a [crate::runtime::session::RuntimeSession],
    path: &std::path::Path,
) -> WorkdirPick<'a> {
    use crate::runtime::session::WorkdirSpec;
    let works_in = |session: &crate::runtime::session::RuntimeSession| {
        let guest = session
            .fs
            .as_ref()
            .and_then(|fs| fs.guest_workdir.as_deref())
            .is_some_and(|guest| std::path::Path::new(guest) == path);
        let host = matches!(&session.workdir, Some(WorkdirSpec::Host { path: host })
            if std::path::Path::new(host) == path);
        guest || host
    };
    let mut matches: Vec<_> = sessions
        .iter()
        .filter(|session| !matches!(session.status.as_str(), "failed" | "recycled" | "unbound"))
        .filter(|session| works_in(session))
        .collect();
    // RFC 3339 timestamps from one runtime sort as strings.
    matches.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let live: Vec<_> = matches
        .iter()
        .copied()
        .filter(|session| matches!(session.status.as_str(), "creating" | "running" | "idle"))
        .collect();
    let group = if live.is_empty() { matches } else { live };
    match group.len() {
        0 => WorkdirPick::None,
        1 => WorkdirPick::One(group[0]),
        _ => WorkdirPick::Several(group),
    }
}

/// What `rig attach` connects to.
#[derive(Debug, PartialEq)]
enum AttachTarget {
    /// The harness's own terminal (`tty`), under a PTY.
    Terminal(AttachInfo),
    /// The agent process's stdio.
    Process,
    /// Nothing interactive: follow the transcript read-only.
    Transcript,
}

fn surface_for(info: &AttachInfo) -> AttachTarget {
    if let Some(path) = &info.tty {
        let mut terminal = info.clone();
        terminal.websocket_path = path.clone();
        return AttachTarget::Terminal(terminal);
    }
    if info.note.is_some() {
        return AttachTarget::Transcript;
    }
    AttachTarget::Process
}

fn report(out: &Output, result: Result<(), RigError>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(tty: Option<&str>, note: Option<&str>) -> AttachInfo {
        AttachInfo {
            session_id: "s1".into(),
            websocket_path: "/v1/sessions/s1/attach/ws".into(),
            live: true,
            tty: tty.map(str::to_string),
            note: note.map(str::to_string),
            ..Default::default()
        }
    }

    fn session(
        id: &str,
        status: &str,
        guest: &str,
        created_at: &str,
    ) -> crate::runtime::session::RuntimeSession {
        crate::runtime::session::RuntimeSession {
            id: id.into(),
            status: status.into(),
            fs: Some(crate::runtime::session::SessionFs {
                guest_workdir: Some(guest.into()),
                ..Default::default()
            }),
            created_at: Some(created_at.into()),
            ..Default::default()
        }
    }

    /// An ACP session nobody picked an agent for: no files, but its `host`
    /// workdir already names the editor's directory.
    fn unbound(id: &str, path: &str, created_at: &str) -> crate::runtime::session::RuntimeSession {
        crate::runtime::session::RuntimeSession {
            id: id.into(),
            status: "unbound".into(),
            workdir: Some(crate::runtime::session::WorkdirSpec::Host { path: path.into() }),
            created_at: Some(created_at.into()),
            ..Default::default()
        }
    }

    fn picked(pick: WorkdirPick<'_>) -> Vec<String> {
        match pick {
            WorkdirPick::None => vec![],
            WorkdirPick::One(session) => vec![session.id.clone()],
            WorkdirPick::Several(sessions) => sessions.iter().map(|s| s.id.clone()).collect(),
        }
    }

    #[test]
    fn a_path_target_is_dot_or_starts_a_path() {
        assert!(is_path_target("."));
        assert!(is_path_target(".."));
        assert!(is_path_target("./repo"));
        assert!(is_path_target("/home/dev/repo"));
        assert!(!is_path_target("review-mr-42"));
        assert!(!is_path_target("slack-team/general"));
    }

    #[test]
    fn shell_by_path_picks_the_session_working_there() {
        let sessions = vec![
            session(
                "other",
                "idle",
                "/home/dev/other",
                "2026-12-19T10:00:00.000Z",
            ),
            session("mine", "idle", "/home/dev/repo", "2026-12-19T09:00:00.000Z"),
            session(
                "dead",
                "failed",
                "/home/dev/repo",
                "2026-12-19T11:00:00.000Z",
            ),
            session(
                "gone",
                "recycled",
                "/home/dev/repo",
                "2026-12-19T12:00:00.000Z",
            ),
            unbound("probe", "/home/dev/repo", "2026-12-19T13:00:00.000Z"),
        ];
        let path = std::path::Path::new("/home/dev/repo");
        assert_eq!(picked(pick_by_workdir(&sessions, path)), ["mine"]);
        assert_eq!(
            picked(pick_by_workdir(&sessions, std::path::Path::new("/nowhere"))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn shell_by_path_prefers_a_live_session_and_lists_ties_newest_first() {
        let path = std::path::Path::new("/home/dev/repo");
        let sessions = vec![
            session(
                "stopped",
                "stopped",
                "/home/dev/repo",
                "2026-12-19T12:00:00.000Z",
            ),
            session("live", "idle", "/home/dev/repo", "2026-12-19T09:00:00.000Z"),
        ];
        assert!(matches!(
            pick_by_workdir(&sessions, path),
            WorkdirPick::One(s) if s.id == "live"
        ));

        let sessions = vec![
            session(
                "older",
                "stopped",
                "/home/dev/repo",
                "2026-12-18T09:00:00.000Z",
            ),
            session(
                "newer",
                "archived",
                "/home/dev/repo",
                "2026-12-19T09:00:00.000Z",
            ),
        ];
        match pick_by_workdir(&sessions, path) {
            WorkdirPick::Several(list) => assert_eq!(
                list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                ["newer", "older"]
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shell_by_path_matches_a_host_bind() {
        let mut host = session("host", "idle", "/home/agent/workdir", "t");
        host.workdir = Some(crate::runtime::session::WorkdirSpec::Host {
            path: "/home/dev/repo".into(),
        });
        let sessions = vec![host];
        assert!(matches!(
            pick_by_workdir(&sessions, std::path::Path::new("/home/dev/repo")),
            WorkdirPick::One(_)
        ));
    }

    #[test]
    fn attach_prefers_the_terminal_then_the_process_then_the_transcript() {
        match surface_for(&info(
            Some("/v1/sessions/s1/tty/ws"),
            Some("no agent process"),
        )) {
            AttachTarget::Terminal(t) => assert_eq!(t.websocket_path, "/v1/sessions/s1/tty/ws"),
            other => panic!("{other:?}"),
        }
        assert_eq!(surface_for(&info(None, None)), AttachTarget::Process);
        assert_eq!(
            surface_for(&info(None, Some("no agent process"))),
            AttachTarget::Transcript
        );
    }

    #[test]
    fn attach_info_parses_an_older_body_that_omits_optional_keys() {
        let parsed: AttachInfo = serde_json::from_value(serde_json::json!({
            "mode": "tty",
            "status": "idle",
            "sessionId": "s1",
            "websocketPath": "/v1/sessions/s1/attach/ws",
            "live": true
        }))
        .unwrap();
        assert_eq!(
            parsed,
            AttachInfo {
                mode: "tty".into(),
                status: "idle".into(),
                session_id: "s1".into(),
                name: None,
                websocket_path: "/v1/sessions/s1/attach/ws".into(),
                live: true,
                note: None,
                tty: None,
            }
        );
        assert_eq!(surface_for(&parsed), AttachTarget::Process);
    }
}
