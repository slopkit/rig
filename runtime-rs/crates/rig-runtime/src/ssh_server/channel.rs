//! Channel execution: pending session channels, terminal and locale negotiation,
//! `exec` and `shell` jobs, pumps and output grace.

use std::sync::Arc;
use std::time::Duration;

use rig_runtime_core::homes;
use rig_runtime_core::session::{SessionRecord, SessionSpec, SessionStatus};
use rig_runtime_core::tokens::{scope, Token};
use russh::server::{Msg, Session};
use russh::{Channel, ChannelId, ChannelMsg, ChannelWriteHalf};
use tokio::sync::{mpsc, watch};

use super::address::{addressed, reached, RUNNER_USERS};
use super::login::{revoked, Login};
use super::{locked, Connection, Options};
use crate::ws::{self, PtyProcess};
use crate::AppState;

/// How long a channel waits for a `creating` session to settle.
const SETTLE_TIMEOUT_MS: u64 = 15 * 60 * 1000;

/// How long a command's output may stay quiet after it exited before the
/// channel closes. A background process that inherited stdout would otherwise
/// hold the channel open for as long as it runs.
const OUTPUT_GRACE: Duration = Duration::from_millis(250);

/// The terminal a `pty-req` asked for.
#[derive(Debug, Clone)]
struct Terminal {
    term: String,
    cols: u16,
    rows: u16,
}

/// A session channel that has not started anything yet.
pub(super) struct Pending {
    pub(super) channel: Channel<Msg>,
    terminal: Option<Terminal>,
    env: Vec<(String, String)>,
}

/// A terminal dimension from the wire, `fallback` when the client sent none.
fn dimension(value: u32, fallback: u16) -> u16 {
    match u16::try_from(value) {
        Ok(0) => fallback,
        Ok(value) => value,
        Err(_) => u16::MAX,
    }
}

/// What a session channel runs.
#[derive(Debug, Clone)]
pub(super) enum Mode {
    /// The client's command line, through the session shell (`$SHELL -c`).
    Exec(String),
    /// The session shell: interactive under a PTY, else reading stdin.
    Shell,
}

/// What the client sends once the channel runs.
enum Input {
    Data(Vec<u8>),
    Eof,
    Resize(u16, u16),
}

/// Why a channel did not run its command: printed on stderr, then `code` is
/// the exit status.
struct Refusal {
    code: u32,
    message: String,
}

impl Refusal {
    fn usage(unknown: Option<&str>) -> Self {
        let mut message = match unknown {
            Some(name) => format!("rig: no session or agent named '{name}' on this runner\n"),
            None => String::new(),
        };
        message.push_str(
            "This is a rig runner. Log in as a session or an agent:\n\
             \x20 ssh <session>@<host> -p <port>            a shell in the session\n\
             \x20 ssh <session>@<host> -p <port> <command>  run a command there\n\
             \x20 ssh <agent>@<host> -p <port>              start or reuse that agent's session\n\
             or use it from rig: `rig session list --runtime ssh://<host>:<port>`\n",
        );
        Self { code: 2, message }
    }

    fn failed(message: impl Into<String>) -> Self {
        let mut message = message.into();
        if !message.ends_with('\n') {
            message.push('\n');
        }
        Self {
            code: 1,
            message: format!("rig: {message}"),
        }
    }
}

/// One `exec` or `shell` request, from finding its session to its exit status.
struct Job {
    state: AppState,
    options: Arc<Options>,
    token: Token,
    login: Option<Login>,
    /// Turns `true` when the login no longer holds.
    ended: watch::Receiver<bool>,
    user: String,
    mode: Mode,
    terminal: Option<Terminal>,
    env: Vec<(String, String)>,
}

/// The client's end of a channel that runs something.
struct Writer {
    channel: ChannelWriteHalf<Msg>,
    ended: watch::Receiver<bool>,
}

impl Writer {
    /// Write to stream `stream` (0 data, 1 stderr), as fast as the client reads.
    /// `false` when nobody will: the login no longer holds, or the client left.
    async fn send(&self, stream: u32, data: &[u8]) -> bool {
        let write = async {
            match stream {
                0 => self.channel.data(data).await,
                ext => self.channel.extended_data(ext, data).await,
            }
        };
        let mut ended = self.ended.clone();
        tokio::select! {
            sent = write => sent.is_ok(),
            // Ends also with the connection, which wakes no writer.
            _ = ended.wait_for(|ended| *ended) => false,
        }
    }
}

impl Job {
    async fn run(self, channel: Channel<Msg>) {
        let (mut read, write) = channel.split();
        let write = Writer {
            channel: write,
            ended: self.ended.clone(),
        };
        // Drain the channel from the start: the connection stalls while one
        // channel's queue is full, and a client may send its whole stdin
        // before the session is ready.
        let (input_tx, mut input) = mpsc::unbounded_channel::<Input>();
        let ended = self.ended.clone();
        let forward = tokio::spawn(async move {
            loop {
                // A login that ended closes the input, which ends the command.
                let message = tokio::select! {
                    message = read.wait() => message,
                    () = revoked(&ended) => None,
                };
                let Some(message) = message else { break };
                let item = match message {
                    ChannelMsg::Data { data } => Input::Data(data.to_vec()),
                    ChannelMsg::Eof => Input::Eof,
                    ChannelMsg::WindowChange {
                        col_width,
                        row_height,
                        ..
                    } => Input::Resize(dimension(col_width, 80), dimension(row_height, 24)),
                    ChannelMsg::Close => break,
                    _ => continue,
                };
                if input_tx.send(item).is_err() {
                    break;
                }
            }
        });
        let prepared = match self.prepare(&write).await {
            // Preparing can take minutes.
            Ok(session) => self.still_valid().map(|()| session),
            refused => refused,
        };
        let code = match prepared {
            Ok(session) => self.execute(&session, &write, &mut input).await,
            Err(refusal) => {
                self.stderr(&write, &refusal.message).await;
                refusal.code
            }
        };
        let _ = write.channel.exit_status(code).await;
        let _ = write.channel.eof().await;
        let _ = write.channel.close().await;
        forward.abort();
    }

    /// Refuse to go on for a token that was revoked meanwhile.
    fn still_valid(&self) -> Result<(), Refusal> {
        match self.login.as_ref().and_then(|l| l.current(&self.state)) {
            Some(_) => Ok(()),
            None => Err(Refusal::failed("this key's token is no longer valid")),
        }
    }

    /// Text for the client's stderr; a terminal needs carriage returns.
    async fn stderr(&self, write: &Writer, text: &str) {
        let text = if self.terminal.is_some() {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        write.send(1, text.as_bytes()).await;
    }

    async fn progress(&self, write: &Writer, line: &str) {
        self.stderr(write, &format!("{line}\n")).await;
    }

    /// The session the username names, live and authorized: created from
    /// an agent, resumed, or waited for as `rig run` would.
    async fn prepare(&self, write: &Writer) -> Result<SessionRecord, Refusal> {
        if RUNNER_USERS.contains(&self.user.as_str()) {
            return Err(Refusal::usage(None));
        }
        if let Some(agent) = self.state.registry.homes().agent(&self.user) {
            return self.home(agent.to_string(), write).await;
        }
        match addressed(&self.state, &self.user).map_err(Refusal::failed)? {
            Some(session) => {
                self.authorize(&session)?;
                // A key bound to the JWT that created the session carries its
                // bag key: reseal, as the JWT's own request would.
                if let Err(err) =
                    self.state
                        .registry
                        .reseal_from(&self.state.tokens, &self.token, &session.id)
                {
                    tracing::warn!(
                        "session {}: cannot reseal its token bag: {}",
                        session.id,
                        err.message
                    );
                }
                self.ready(session, write).await
            }
            None => {
                let session = self.create(write).await?;
                self.ready(session, write).await
            }
        }
    }

    /// The caller's home behind the login name, running `agent`: created as an
    /// agent login creates its session when it does not exist yet, and started
    /// over when its agent has a new image and nothing runs in it.
    async fn home(&self, agent: String, write: &Writer) -> Result<SessionRecord, Refusal> {
        let Some(owner) = self.token.owner_id() else {
            return Err(Refusal::failed(
                "permission denied: this key's token is bound to one session and cannot own \
                 a home; bind the key to a runner token (`rig runner add`)",
            ));
        };
        if !self.token.admits_agent(&agent) {
            return Err(Refusal::failed(format!(
                "permission denied: this token's `agents` claim does not name {agent}, so it \
                 cannot open a {} home",
                self.user
            )));
        }
        let name = homes::home_name(&self.user, &owner);
        let session =
            match reached(&self.state, &self.user, &self.token).map_err(Refusal::failed)? {
                Some(session) => {
                    self.authorize(&session)?;
                    if let Err(err) = self.state.registry.reseal_from(
                        &self.state.tokens,
                        &self.token,
                        &session.id,
                    ) {
                        tracing::warn!(
                            "session {}: cannot reseal its token bag: {}",
                            session.id,
                            err.message
                        );
                    }
                    self.current(session, write).await?
                }
                None => self.create_as(write, agent, name).await?,
            };
        self.ready(session, write).await
    }

    /// `home` on its agent's current image. A home outlives many versions of
    /// its layers; it takes a new one while nothing runs in it, and at once
    /// when it cannot be used as it is ([`homes::must_start_over`]).
    async fn current(&self, home: SessionRecord, write: &Writer) -> Result<SessionRecord, Refusal> {
        if !crate::homes::is_outdated(&self.state, &home).await {
            return Ok(home);
        }
        self.progress(write, &format!("updating {}", home.address()))
            .await;
        self.still_valid()?;
        crate::homes::update(&self.state, &home)
            .await
            .map_err(|err| Refusal::failed(err.message))
    }

    /// A shell and a command take the same authority, on the WebSockets too:
    /// [`ws::may_enter`]. A session the token may not reach at all (one it
    /// did not create, `Token::reaches_session`) reads as unknown, as on the
    /// ACP transport.
    fn authorize(&self, session: &SessionRecord) -> Result<(), Refusal> {
        if ws::may_enter(&self.token, session) {
            return Ok(());
        }
        let stranger = self.token.session_id.is_none() && !self.token.reaches_session(session);
        if stranger {
            return Err(Refusal::usage(Some(&self.user)));
        }
        Err(Refusal::failed(format!(
            "permission denied: this key cannot enter session {} (needs `acp` on it)",
            session.address()
        )))
    }

    /// A session of the agent the username names, named after it, under the
    /// rules of ACP `session/new`: `session:create`, the token's `agents`
    /// claim, and its bag (a JWT owns the session).
    async fn create(&self, write: &Writer) -> Result<SessionRecord, Refusal> {
        let Some(agent) = (self.options.agents)(self.state.clone(), self.user.clone()).await else {
            return Err(Refusal::usage(Some(&self.user)));
        };
        self.create_as(write, agent, self.user.clone()).await
    }

    /// A session of `agent` named `name`, under the rules of [`Self::create`].
    async fn create_as(
        &self,
        write: &Writer,
        agent: String,
        name: String,
    ) -> Result<SessionRecord, Refusal> {
        let admin = self.token.is_administrative();
        let may_create = admin
            || (self.token.session_id.is_none()
                && self.token.allows(scope::SESSION_CREATE)
                && self.token.allows(scope::ACP));
        if !may_create {
            return Err(Refusal::failed(format!(
                "permission denied: this key cannot start a session of {} (needs `session:create` and `acp`)",
                if self.state.registry.homes().agent(&self.user).is_some() {
                    &agent
                } else {
                    &self.user
                }
            )));
        }
        if !self.token.admits_agent(&agent) {
            return Err(Refusal::failed(format!(
                "permission denied: this token cannot create {agent} sessions"
            )));
        }
        let bag = self
            .state
            .tokens
            .creation_bag(&self.token)
            .map_err(|err| Refusal::failed(err.message))?;
        let mut spec = SessionSpec {
            id: uuid::Uuid::new_v4().to_string(),
            name: Some(name.clone()),
            agent: agent.clone(),
            backend: "nix".to_string(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: Default::default(),
            workspace: None,
            pull: Default::default(),
            home_seed: None,
            bag,
            creator_token: self.token.creator_token(),
            trigger_key: None,
        };
        let registry = &self.state.registry;
        let handing_over = crate::homes::HANDING_OVER.read().await;
        self.still_valid()?;
        let begun = if registry.homes().agent(&self.user).is_some() {
            registry.begin_home(&mut spec)
        } else {
            registry.begin_create(&mut spec)
        };
        drop(handing_over);
        match begun {
            Ok(record) => {
                self.progress(write, &format!("starting {agent} as {name}"))
                    .await;
                let registry = self.state.registry.clone();
                tokio::spawn(async move { registry.run_create(spec).await });
                Ok(record)
            }
            // Another connection created it first.
            Err(err) => match reached(&self.state, &self.user, &self.token) {
                Ok(Some(session)) => {
                    self.authorize(&session)?;
                    Ok(session)
                }
                _ => Err(Refusal::failed(err.message)),
            },
        }
    }

    /// Wait out a create, start a recycled session over under its id (as ACP
    /// `session/load` does), and resume a stopped, suspended or archived one
    /// (as `rig run` and `rig shell .` do).
    async fn ready(
        &self,
        session: SessionRecord,
        write: &Writer,
    ) -> Result<SessionRecord, Refusal> {
        let mut session = session;
        if session.status == SessionStatus::Recycled {
            self.progress(
                write,
                &format!("{} was recycled; starting it over", session.address()),
            )
            .await;
            let (record, spec) = self
                .state
                .registry
                .renew_recycled(&session.id)
                .await
                .map_err(|err| {
                    Refusal::failed(format!(
                        "cannot restart {}: {}",
                        session.address(),
                        err.message
                    ))
                })?;
            let registry = self.state.registry.clone();
            tokio::spawn(async move { registry.run_create(spec).await });
            session = record;
        }
        if session.status == SessionStatus::Creating {
            self.progress(
                write,
                &format!("waiting for {} to start", session.address()),
            )
            .await;
            session = self
                .state
                .registry
                .when_settled(&session.id, SETTLE_TIMEOUT_MS)
                .await;
        }
        self.still_valid()?;
        match session.status {
            SessionStatus::Running | SessionStatus::Idle => Ok(session),
            SessionStatus::Suspended | SessionStatus::Stopped | SessionStatus::Archived => {
                self.progress(write, &format!("resuming {}", session.address()))
                    .await;
                let resumed = self
                    .state
                    .registry
                    .resume(&session.id)
                    .await
                    .map_err(|err| {
                        Refusal::failed(format!(
                            "cannot resume {}: {}",
                            session.address(),
                            err.message
                        ))
                    })?;
                match resumed.status {
                    SessionStatus::Running | SessionStatus::Idle => Ok(resumed),
                    status => Err(unusable(&resumed, status)),
                }
            }
            status => Err(unusable(&session, status)),
        }
    }

    async fn execute(
        &self,
        session: &SessionRecord,
        write: &Writer,
        input: &mut mpsc::UnboundedReceiver<Input>,
    ) -> u32 {
        let shell = self.options.shell.clone();
        let mut env = ws::shell_env(session, &shell);
        if let Some(terminal) = &self.terminal {
            if !terminal.term.is_empty() {
                env.push(("TERM".to_string(), terminal.term.clone()));
            }
        }
        env.extend(self.env.iter().cloned());
        env.extend(crate::homes::runtime_env(&self.state, session));
        let command = match (&self.mode, &self.terminal) {
            (Mode::Exec(line), _) => vec![shell, "-c".into(), line.clone()],
            (Mode::Shell, Some(_)) => {
                vec![shell, "--noprofile".into(), "--norc".into(), "-i".into()]
            }
            (Mode::Shell, None) => {
                vec![shell, "--noprofile".into(), "--norc".into(), "-s".into()]
            }
        };
        let binds = crate::homes::entry_binds(&self.state, session);
        let (argv, guest_workdir) =
            match ws::enter_session(session, command, env, self.terminal.is_some(), binds) {
                Ok(entered) => entered,
                Err(err) => {
                    self.stderr(write, &Refusal::failed(err.message).message)
                        .await;
                    return 1;
                }
            };
        let ran = match &self.terminal {
            Some(terminal) => run_pty(&argv, &guest_workdir, terminal, write, input).await,
            None => run_piped(&argv, write, input).await,
        };
        match ran {
            Ok(code) => code,
            Err(message) => {
                self.stderr(write, &Refusal::failed(message).message).await;
                1
            }
        }
    }
}

fn unusable(session: &SessionRecord, status: SessionStatus) -> Refusal {
    Refusal::failed(format!(
        "session {} is {}{} — start a new one with `rig run <agent> --new`",
        session.address(),
        status.as_str(),
        session
            .error
            .as_deref()
            .map(|error| format!(": {error}"))
            .unwrap_or_default()
    ))
}

/// Run `argv` with pipes: stdout and stderr to the channel, the channel's data
/// to stdin until its EOF. Answers the exit code (`128 + n` for a signal).
async fn run_piped(
    argv: &[String],
    write: &Writer,
    input: &mut mpsc::UnboundedReceiver<Input>,
) -> Result<u32, String> {
    let mut child = ws::spawn_piped(argv).map_err(|err| err.message)?;
    // stdin is written by its own task: a command that writes more than a
    // pipe holds before it reads its input must not stall its output.
    let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let mut stdin_tx = Some(stdin_tx);
    if let Some(stdin) = child.stdin.take() {
        tokio::spawn(feed(stdin, stdin_rx));
    }
    let (tx, mut output) = mpsc::channel::<(u32, Vec<u8>)>(64);
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(pump(stdout, 0, tx.clone()));
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(pump(stderr, 1, tx.clone()));
    }
    drop(tx);
    let mut output_open = true;
    let code = loop {
        tokio::select! {
            chunk = output.recv(), if output_open => match chunk {
                Some((stream, data)) => {
                    if !write.send(stream, &data).await {
                        let _ = child.kill().await;
                        return Ok(255);
                    }
                }
                None => output_open = false,
            },
            item = input.recv() => match item {
                Some(Input::Data(data)) => {
                    if let Some(stdin) = &stdin_tx {
                        let _ = stdin.send(data);
                    }
                }
                // The writer closes the pipe once it has written the rest:
                // the command's EOF.
                Some(Input::Eof) => stdin_tx = None,
                Some(Input::Resize(..)) => {}
                // The client closed the channel or went away.
                None => {
                    let _ = child.kill().await;
                    return Ok(255);
                }
            },
            status = child.wait() => break match status {
                Ok(status) => exit_code(status),
                Err(_) => 255,
            },
        }
    };
    // What the command wrote before it exited is still in the pipes.
    while output_open {
        match tokio::time::timeout(OUTPUT_GRACE, output.recv()).await {
            Ok(Some((stream, data))) => output_open = write.send(stream, &data).await,
            Ok(None) | Err(_) => output_open = false,
        }
    }
    Ok(code)
}

fn exit_code(status: std::process::ExitStatus) -> u32 {
    use std::os::unix::process::ExitStatusExt;
    match status.code() {
        Some(code) => code as u32,
        None => 128 + status.signal().unwrap_or(0) as u32,
    }
}

/// Write what arrives on `rx` to a child's stdin; closing `rx` closes it.
async fn feed(mut stdin: tokio::process::ChildStdin, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    use tokio::io::AsyncWriteExt;
    while let Some(data) = rx.recv().await {
        if stdin.write_all(&data).await.is_err() {
            return;
        }
    }
}

/// Read a child pipe into `tx`, tagged with its SSH stream (0 data, 1 stderr).
async fn pump<R>(mut reader: R, stream: u32, tx: mpsc::Sender<(u32, Vec<u8>)>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = vec![0u8; 32 * 1024];
    while let Ok(read) = reader.read(&mut buf).await {
        if read == 0 || tx.send((stream, buf[..read].to_vec())).await.is_err() {
            return;
        }
    }
}

/// Run `argv` under a PTY sized as the client asked, resized on
/// `window-change`, until its terminal closes.
async fn run_pty(
    argv: &[String],
    guest_workdir: &str,
    terminal: &Terminal,
    write: &Writer,
    input: &mut mpsc::UnboundedReceiver<Input>,
) -> Result<u32, String> {
    let mut pty = PtyProcess::spawn(argv, guest_workdir, terminal.cols, terminal.rows)
        .map_err(|err| format!("no terminal: {err}"))?;
    // Input the program has no room for yet; nothing more is taken until it has.
    let mut typed: Option<Vec<u8>> = None;
    loop {
        tokio::select! {
            room = pty.input.clone().reserve_owned(), if typed.is_some() => {
                if let (Ok(room), Some(data)) = (room, typed.take()) {
                    room.send(data);
                }
            }
            bytes = pty.output.recv() => match bytes {
                Some(bytes) => {
                    if !write.send(0, &bytes).await {
                        pty.kill();
                        return Ok(255);
                    }
                }
                None => break,
            },
            item = input.recv(), if typed.is_none() => match item {
                Some(Input::Data(data)) => typed = Some(data),
                Some(Input::Resize(cols, rows)) => pty.resize(cols, rows),
                // A terminal has no half-close; the shell ends on its own.
                Some(Input::Eof) => {}
                None => {
                    pty.kill();
                    return Ok(255);
                }
            },
        }
    }
    Ok(pty.wait().await)
}

pub(super) fn open_session(conn: &Connection, channel: Channel<Msg>) -> bool {
    if conn.token().is_none() {
        return false;
    }
    locked(&conn.channels).insert(
        channel.id(),
        Pending {
            channel,
            terminal: None,
            env: Vec::new(),
        },
    );
    true
}

pub(super) fn close(conn: &Connection, channel: ChannelId) -> Result<(), russh::Error> {
    locked(&conn.channels).remove(&channel);
    Ok(())
}

pub(super) fn pty_request(
    conn: &Connection,
    channel: ChannelId,
    term: &str,
    col_width: u32,
    row_height: u32,
    session: &mut Session,
) -> Result<(), russh::Error> {
    match locked(&conn.channels).get_mut(&channel) {
        Some(pending) => {
            pending.terminal = Some(Terminal {
                term: term.to_string(),
                cols: dimension(col_width, 80),
                rows: dimension(row_height, 24),
            });
            session.channel_success(channel)?;
        }
        None => session.channel_failure(channel)?,
    }
    Ok(())
}

pub(super) fn env_request(
    conn: &Connection,
    channel: ChannelId,
    variable_name: &str,
    variable_value: &str,
    session: &mut Session,
) -> Result<(), russh::Error> {
    let locale = variable_name == "LANG" || variable_name.starts_with("LC_");
    match locked(&conn.channels).get_mut(&channel) {
        Some(pending) if locale => {
            pending
                .env
                .push((variable_name.to_string(), variable_value.to_string()));
            session.channel_success(channel)?;
        }
        _ => session.channel_failure(channel)?,
    }
    Ok(())
}

pub(super) fn start(
    conn: &Connection,
    id: ChannelId,
    mode: Mode,
    session: &mut Session,
) -> Result<(), russh::Error> {
    let (Some(token), Some(pending)) = (conn.token(), locked(&conn.channels).remove(&id)) else {
        session.channel_failure(id)?;
        return Ok(());
    };
    session.channel_success(id)?;
    let job = Job {
        state: conn.state.clone(),
        options: conn.options.clone(),
        token,
        login: conn.login.clone(),
        ended: conn.ended.subscribe(),
        user: conn.user.clone(),
        mode,
        terminal: pending.terminal,
        env: pending.env,
    };
    tokio::spawn(job.run(pending.channel));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh_server::test_support::*;
    use russh::client;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Read terminal output until it contains `needle`.
    async fn read_until(channel: &mut Channel<client::Msg>, seen: &mut String, needle: &str) {
        let read = async {
            while !seen.contains(needle) {
                match channel.wait().await {
                    Some(ChannelMsg::Data { data }) => {
                        seen.push_str(&String::from_utf8_lossy(&data))
                    }
                    Some(_) => {}
                    None => panic!("the channel closed before {needle:?}; saw {seen:?}"),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), read)
            .await
            .unwrap_or_else(|_| panic!("no {needle:?} in {seen:?}"));
    }

    #[tokio::test]
    async fn exec_runs_in_the_session_with_stdin_and_its_exit_status() {
        let Some(tools) = tools() else { return };
        assert!(
            crate::use_built_sandbox_helper(),
            "no rig-runtime binary beside the tests: run `cargo test -p rig-runtime`"
        );
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Idle,
        );
        let key = runner.admin_key();

        let handle = runner.connect("box", &key).await;
        let outcome = exec(&handle, "pwd; cat; echo oops >&2; exit 7", b"piped\n").await;
        assert_eq!(outcome.code, Some(7), "{outcome:?}");
        assert_eq!(outcome.stdout, "/home/dev/project\npiped\n");
        assert_eq!(outcome.stderr, "oops\n");

        // The id addresses the same session.
        let handle = runner.connect(&id, &key).await;
        let outcome = exec(&handle, "echo $RIG_SESSION_NAME", b"").await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        assert_eq!(outcome.stdout, "box\n");

        // Output larger than the pipes and the channel window all arrives.
        let outcome = exec(&handle, "head -c 300000 /dev/zero | tr '\\0' a", b"").await;
        assert_eq!(outcome.code, Some(0), "{:?}", outcome.stderr);
        assert_eq!(outcome.stdout.len(), 300000);

        // A background process outlives its exec, as T3's `nohup … serve`
        // must, and does not hold the channel open.
        let outcome = exec(
            &handle,
            "nohup sleep 30 >/dev/null 2>&1 </dev/null & echo $!",
            b"",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{:?}", outcome.stderr);
        let pid = outcome.stdout.trim().to_string();
        // Every exec of the session shares one PID namespace, which holds
        // nothing but the session: no runtime, no other session.
        let outcome = exec(
            &handle,
            "n=0; for p in /proc/[0-9]*; do n=$((n+1)); done; echo $n; tr '\\0' ' ' < /proc/1/cmdline",
            b"",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        let mut lines = outcome.stdout.lines();
        let count: usize = lines.next().unwrap_or("0").parse().unwrap_or(0);
        assert!(count <= 8, "{}", outcome.stdout);
        assert!(
            lines.next().unwrap_or("").contains("bwrap"),
            "{}",
            outcome.stdout
        );
        let other = seed(
            &runner.state,
            runner.dir.path(),
            "other",
            &root,
            SessionStatus::Idle,
        );
        let elsewhere = runner.connect(&other, &key).await;
        let outcome = exec(&elsewhere, &format!("kill -0 {pid}"), b"").await;
        assert_ne!(
            outcome.code,
            Some(0),
            "another session sees {pid}: {outcome:?}"
        );
        let outcome = exec(&handle, &format!("kill -0 {pid} && kill {pid}"), b"").await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");

        // T3's launcher: a login shell reading its script from stdin.
        let wrapper = r#"sh -c 'case "${SHELL##*/}" in bash|zsh|ksh|fish|nu) exec "$SHELL" -l -c "exec sh -s -- key" ;; *) exec sh -l -s -- key ;; esac'"#;
        let outcome = exec(
            &handle,
            wrapper,
            b"set -eu\nprintf '{\"arg\":\"%s\"}\\n' \"$1\"\n",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        assert_eq!(outcome.stdout, "{\"arg\":\"key\"}\n");
    }

    #[tokio::test]
    async fn a_stopped_session_is_resumed_first() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        for (name, status) in [
            ("stopped", SessionStatus::Stopped),
            ("archived", SessionStatus::Archived),
        ] {
            seed(&runner.state, runner.dir.path(), name, &root, status);
            let handle = runner.connect(name, &runner.admin_key()).await;
            let outcome = exec(&handle, "echo up", b"").await;
            assert!(
                outcome.stderr.starts_with(&format!("resuming {name}\n")),
                "{outcome:?}"
            );
            assert_eq!(outcome.code, Some(0), "{outcome:?}");
            assert_eq!(outcome.stdout, "up\n");
            let session = runner.state.registry.resolve(name).unwrap().unwrap();
            assert!(session.status.is_live(), "{:?}", session.status);
        }
    }

    /// A free loopback port, released for the caller to bind.
    async fn free_port() -> u16 {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    }

    /// Connect to `port` until something answers, then send `hello` and read
    /// the echo.
    async fn echo_through(port: u16) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                stream.write_all(b"hello").await.unwrap();
                let mut answer = String::new();
                let read = tokio::time::timeout(
                    Duration::from_secs(5),
                    stream.read_to_string(&mut answer),
                )
                .await;
                if matches!(read, Ok(Ok(_))) && !answer.is_empty() {
                    return answer;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "nothing forwarded on {port}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The OpenSSH client the way T3's desktop launcher drives it: a login
    /// shell reading the launch script from stdin, then `-L` forwards both
    /// directly and through a ControlMaster.
    #[tokio::test]
    async fn openssh_drives_the_t3_launcher_shape() {
        let Some(tools) = tools() else { return };
        let has_ssh = std::process::Command::new("ssh")
            .arg("-V")
            .output()
            .is_ok_and(|out| out.status.success());
        if !has_ssh {
            return;
        }
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Idle,
        );
        runner.admin_key();
        let identity = runner.dir.path().join("admin").join("identity");
        let control = runner.dir.path().join("cm");
        let base = |extra: &[&str]| -> tokio::process::Command {
            let mut command = tokio::process::Command::new("ssh");
            command
                .args(["-F", "none", "-i"])
                .arg(&identity)
                .args([
                    "-o",
                    "IdentitiesOnly=yes",
                    "-o",
                    "StrictHostKeyChecking=no",
                    "-o",
                    "UserKnownHostsFile=/dev/null",
                    "-o",
                    "GlobalKnownHostsFile=/dev/null",
                    "-o",
                    "LogLevel=ERROR",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "RemoteCommand=none",
                    "-o",
                    "RequestTTY=no",
                    "-p",
                ])
                .arg(runner.addr.port().to_string())
                .args(extra)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            command
        };

        // The launch: `sh -c '<wrapper>'` with the script on stdin, its last
        // stdout line the answer.
        let wrapper = r#"sh -c 'case "${SHELL##*/}" in bash|zsh|ksh|fish|nu) exec "$SHELL" -l -c "exec sh -s -- key" ;; *) exec sh -l -s -- key ;; esac'"#;
        let mut launch = base(&["--", "box@127.0.0.1", wrapper]).spawn().unwrap();
        let mut stdin = launch.stdin.take().unwrap();
        stdin
            .write_all(b"set -eu\nmkdir -p \"$HOME/.t3\"\nprintf '{\"remotePort\":1,\"key\":\"%s\"}\\n' \"$1\"\n")
            .await
            .unwrap();
        drop(stdin);
        let out = tokio::time::timeout(Duration::from_secs(30), launch.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "{\"remotePort\":1,\"key\":\"key\"}\n"
        );

        // A direct tunnel: `-n -N -L`.
        let remote = echo_server().await;
        let local = free_port().await;
        let forward = format!("{local}:127.0.0.1:{remote}");
        let _direct = base(&[
            "-o",
            "ExitOnForwardFailure=yes",
            "-n",
            "-N",
            "-L",
            &forward,
            "--",
            "box@127.0.0.1",
        ])
        .spawn()
        .unwrap();
        assert_eq!(echo_through(local).await, "echo:hello");

        // Through a ControlMaster: `-O check`, then a mux client holding a
        // `cat` session open beside its forward.
        let control_path = format!("ControlPath={}", control.display());
        let master = base(&[
            "-o",
            &control_path,
            "-o",
            "ControlMaster=yes",
            "-o",
            "ControlPersist=no",
            "-N",
            "--",
            "box@127.0.0.1",
        ])
        .spawn()
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let check = base(&["-o", &control_path, "-O", "check", "--", "box@127.0.0.1"])
                .output()
                .await
                .unwrap();
            if check.status.success() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no master: {check:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let local = free_port().await;
        let forward = format!("127.0.0.1:{local}:127.0.0.1:{remote}");
        let mut mux = base(&[
            "-o",
            &control_path,
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ControlMaster=no",
            "-T",
            "-L",
            &forward,
            "--",
            "box@127.0.0.1",
            "sh -c 'exec cat >/dev/null'",
        ])
        .spawn()
        .unwrap();
        assert_eq!(echo_through(local).await, "echo:hello");
        // Closing the held stdin ends the `cat` session and the mux client.
        drop(mux.stdin.take());
        let status = tokio::time::timeout(Duration::from_secs(15), mux.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "{status:?}");
        drop(master);
    }

    #[tokio::test]
    async fn a_pty_shell_is_interactive_and_follows_window_changes() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Running,
        );
        // `acp` on the session is enough for a shell, as on `/shell/ws`.
        let id = runner.state.registry.resolve("box").unwrap().unwrap().id;
        let acp = runner.scoped_key("acp", &[scope::ACP], Some(&id));
        let handle = runner.connect("box", &acp).await;

        let mut channel = handle.channel_open_session().await.unwrap();
        channel
            .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
            .await
            .unwrap();
        channel.request_shell(true).await.unwrap();
        let mut seen = String::new();
        channel.data(&b"stty size; echo $TERM\n"[..]).await.unwrap();
        read_until(&mut channel, &mut seen, "24 80").await;
        read_until(&mut channel, &mut seen, "xterm-256color").await;
        channel.window_change(100, 30, 0, 0).await.unwrap();
        channel.data(&b"stty size\n"[..]).await.unwrap();
        read_until(&mut channel, &mut seen, "30 100").await;
        channel.data(&b"exit 5\n"[..]).await.unwrap();
        let outcome = collect(&mut channel).await;
        assert_eq!(outcome.code, Some(5), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_shell_without_a_pty_reads_commands_from_stdin() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        seed(
            &runner.state,
            runner.dir.path(),
            "box",
            &root,
            SessionStatus::Idle,
        );
        let handle = runner.connect("box", &runner.admin_key()).await;

        let mut channel = handle.channel_open_session().await.unwrap();
        channel.request_shell(true).await.unwrap();
        channel
            .data(&b"echo $((6 * 7))\nexit 3\n"[..])
            .await
            .unwrap();
        channel.eof().await.unwrap();
        let outcome = collect(&mut channel).await;
        assert_eq!(outcome.code, Some(3), "{outcome:?}");
        assert_eq!(outcome.stdout, "42\n");
    }

    #[tokio::test]
    async fn failed_sessions_are_refused_and_recycled_ones_start_over() {
        let runner = runner().await;
        let key = runner.admin_key();
        seed(
            &runner.state,
            runner.dir.path(),
            "dead",
            "/nix/store/none",
            SessionStatus::Failed,
        );
        let handle = runner.connect("dead", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome.stderr.contains("session dead is failed: boom"),
            "{outcome:?}"
        );

        // A recycled session starts over under its id, as ACP `session/load`
        // does. This one's agent cannot build here, so the restart fails.
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "gone",
            "/nix/store/none",
            SessionStatus::Recycled,
        );
        let handle = runner.connect("gone", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(
            outcome
                .stderr
                .starts_with("gone was recycled; starting it over\n"),
            "{outcome:?}"
        );
        let after = runner.state.registry.get(&id).unwrap().unwrap();
        assert_ne!(after.status, SessionStatus::Recycled);
        assert_eq!(after.name.as_deref(), Some("gone"));
    }

    /// A session a JWT's SSH key starts gets the JWT's bag at once: binding
    /// the key kept the bag key, sealed to the runner. A later value reaches
    /// the session when the key comes back.
    #[tokio::test]
    async fn a_jwt_key_brings_the_bag_into_what_it_starts() {
        let runner = runner().await;
        let bags = runner.state.tokens.jwt().expect("the runtime issues JWTs");
        let request: rig_runtime_core::token_bags::MintRequest =
            serde_json::from_value(serde_json::json!({
                "label": "laptop",
                "scopes": [scope::ACP, scope::SESSION_CREATE],
            }))
            .unwrap();
        let minted = bags.mint(&Token::administrative(), request).unwrap();
        bags.set_secret(
            &Token::administrative(),
            &minted.jti,
            "GITLAB_TOKEN",
            "glpat-ssh",
        )
        .unwrap();
        let key = runner.key("laptop", &minted.token);

        let handle = runner.connect("echo", &key).await;
        exec(&handle, "true", b"").await;
        let started = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert_eq!(started.token_jti.as_deref(), Some(minted.jti.as_str()));
        assert_eq!(started.secret_env()["GITLAB_TOKEN"], "glpat-ssh");

        bags.set_secret(
            &Token::administrative(),
            &minted.jti,
            "GITLAB_TOKEN",
            "glpat-rotated",
        )
        .unwrap();
        let handle = runner.connect("echo", &key).await;
        exec(&handle, "true", b"").await;
        let again = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert_eq!(again.secret_env()["GITLAB_TOKEN"], "glpat-rotated");
    }

    /// An opaque key (a connect link's token) records itself on what it
    /// starts, so it reaches that session and no other.
    #[tokio::test]
    async fn an_opaque_key_reaches_what_it_starts() {
        let runner = runner().await;
        let key = runner.creator_key("connect", &[scope::ACP, scope::SESSION_CREATE], &[]);
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(
            outcome.stderr.contains("starting echo-agent as echo"),
            "{outcome:?}"
        );
        let started = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert!(started.creator_token.is_some());
        assert!(started.token_jti.is_none());
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(!outcome.stderr.contains("no session"), "{outcome:?}");
    }

    /// Every entry into a home gets the home token: a delegate of the owner
    /// that is minted once, reaches the owner's sessions, and never enters
    /// the home itself. What its layers declare as artifacts is there,
    /// read-only, also a version fetched while the entry runs.
    #[tokio::test]
    async fn a_home_entry_gets_the_home_token_and_the_artifacts() {
        let Some(tools) = tools() else { return };
        let runner = runner().await;
        let root = fake_root(runner.dir.path(), &tools);
        let (jti, key) = jwt_key(
            &runner,
            "laptop",
            &[scope::ACP, scope::SESSION_CREATE],
            None,
        );
        let id = seed_home(&runner, &jti, &root);
        let handle = runner.connect("desk", &key).await;
        let outcome = exec(
            &handle,
            "printf '%s\\n' \"$RIG_RUNTIME_URL\" \"$RIG_RUNTIME_TOKEN\"",
            b"",
        )
        .await;
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        let lines: Vec<&str> = outcome.stdout.lines().collect();
        assert!(lines[0].starts_with("http://127.0.0.1:"), "{outcome:?}");
        let home_token = lines[1].to_string();
        let token = runner.state.tokens.validate(&home_token).expect("valid");
        assert_eq!(token.delegate_of(), Some(jti.as_str()));
        let home = runner.state.registry.get(&id).unwrap().unwrap();
        assert_eq!(home.home_token_jti, token.jti);
        assert!(!ws::may_enter(&token, &home), "never into its own home");
        assert!(!token.reaches_session(&home));

        let outcome = exec(&handle, "printf %s \"$RIG_RUNTIME_TOKEN\"", b"").await;
        assert_eq!(outcome.stdout, home_token, "minted once");

        let declared = runner.state.registry.homes().declaration(&home).unwrap();
        let cached = rig_runtime_core::homes::artifacts::ArtifactCache::of(runner.dir.path())
            .source_dir("tool", &declared.artifacts["tool"]);
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            std::fs::create_dir_all(cached.join("1.0.0")).unwrap();
            std::fs::write(cached.join("1.0.0/tool"), "here").unwrap();
        });
        let outcome = exec(
            &handle,
            "f=/run/rig/artifacts/tool/1.0.0/tool; for i in 1 2 3 4 5 6 7 8 9 10; do \
             [ -e $f ] && break; sleep 0.3; done; cat $f; echo x > $f",
            b"",
        )
        .await;
        late.await.unwrap();
        assert_eq!(outcome.stdout, "here", "{outcome:?}");
        assert_ne!(outcome.code, Some(0), "the cache is read-only: {outcome:?}");

        // Only the home's own token asks for a version, and only of what its
        // layers declare.
        let path = "/v1/homes/artifacts/tool";
        let body = r#"{"version":"../1.0.0"}"#;
        let ask = |path: &str, token: &str| {
            crate::test_support::call_raw(
                runner.state.clone(),
                crate::test_support::post(path, Some(token), body),
            )
        };
        let (status, text) = ask(path, &home_token).await;
        assert_eq!(status, axum::http::StatusCode::BAD_GATEWAY, "{text}");
        assert!(text.contains("not a release version"), "{text}");
        let (status, _) = ask("/v1/homes/artifacts/other", &home_token).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
        let (status, _) = ask(path, "global-token").await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);

        // A home whose image lost the declaration gets nothing.
        let agent_dir = home.fs.as_ref().unwrap().materialize_path.clone().unwrap();
        std::fs::write(format!("{agent_dir}/runtime.json"), "{}").unwrap();
        assert!(crate::homes::runtime_env(&runner.state, &home).is_empty());
        assert!(crate::homes::entry_binds(&runner.state, &home)
            .read_only
            .is_empty());

        // A token its home holds stays.
        crate::homes::revoke_unheld_tokens(&runner.state);
        assert!(runner.state.tokens.validate(&home_token).is_some());
        // Deleting the home revokes its token.
        crate::homes::revoke_home_token(&runner.state, &home);
        assert!(runner.state.tokens.validate(&home_token).is_none());
    }
}
