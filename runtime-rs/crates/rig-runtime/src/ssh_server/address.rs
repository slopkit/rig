//! Session addressing and forwarding: username targeting, home ownership, reach
//! checks and the loopback forward decision with its served-port rule.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use rig_runtime_core::homes;
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::tokens::Token;
use russh::server::Msg;
use russh::Channel;

use super::login::carry;
use super::Connection;
use crate::ws;
use crate::AppState;

/// Usernames that address the runner rather than a session.
pub(super) const RUNNER_USERS: [&str; 2] = ["", "rig"];

/// The session name `user` addresses for `token`: the user itself, or for a
/// home login ([`homes::HomeLogins`]) the token's home. `None` when such a
/// login has no home (a session-bound token).
pub(super) fn target(state: &AppState, user: &str, token: &Token) -> Option<String> {
    if state.registry.homes().agent(user).is_none() {
        return Some(user.to_string());
    }
    token.owner_id().map(|owner| homes::home_name(user, &owner))
}

/// The session `user` addresses for `token`: the one it names, or for a home
/// login the token's own home and nothing else that has its name.
pub(super) fn reached(
    state: &AppState,
    user: &str,
    token: &Token,
) -> Result<Option<SessionRecord>, String> {
    let Some(name) = target(state, user, token) else {
        return Ok(None);
    };
    let session = addressed(state, &name)?;
    let homes = state.registry.homes();
    match session {
        Some(session) if homes.agent(user).is_some() && !homes.owns(token, &session) => {
            Err(format!(
                "session {name} is not a {user} home of this key's token; ask who runs this \
                 runner to rename or delete it"
            ))
        }
        session => Ok(session),
    }
}

/// The session `user` names, by id or name. One that has no agent yet
/// (`unbound`) has no root to enter, so it does not count.
pub(super) fn addressed(state: &AppState, user: &str) -> Result<Option<SessionRecord>, String> {
    Ok(state
        .registry
        .resolve(user)
        .map_err(|err| err.message)?
        .filter(|session| session.status != SessionStatus::Unbound))
}

/// A forward takes the authority of a command in the session
/// ([`ws::may_enter`]). Without a session in the username only the
/// administrative token forwards, to the runtime's own loopback.
fn may_forward(conn: &Connection, token: &Token) -> Forward {
    let admin = token.is_administrative();
    let fallback = if admin {
        Forward::Runtime
    } else {
        Forward::Refused
    };
    if RUNNER_USERS.contains(&conn.user.as_str()) {
        return fallback;
    }
    match reached(&conn.state, &conn.user, token) {
        Ok(Some(session)) if admin => Forward::Session {
            session: Box::new(session),
            served_only: false,
        },
        Ok(Some(session)) if ws::may_enter(token, &session) => Forward::Session {
            session: Box::new(session),
            // A session with a network of its own has a loopback of its
            // own; on a shared one the port must be this session's.
            served_only: !rig_runtime_core::session_net::enabled(),
        },
        Ok(None) => fallback,
        _ => Forward::Refused,
    }
}

/// Where a forward may go.
enum Forward {
    /// The runtime's own loopback: the administrative token naming no session.
    Runtime,
    /// The loopback `session` sees. With `served_only` (sessions share the
    /// runtime's network, a runtime that is not root), only the ports the
    /// session's own processes listen on
    /// ([`crate::session_listeners::session_serves`]): another holder's server on the
    /// shared loopback is not this session's.
    Session {
        session: Box<SessionRecord>,
        served_only: bool,
    },
    Refused,
}

/// Serve a `direct-tcpip` request: decide whether the forward is allowed and
/// connect it, or refuse it without a channel.
pub(super) async fn open_forward(
    conn: &Connection,
    channel: Channel<Msg>,
    host_to_connect: &str,
    port_to_connect: u32,
) -> bool {
    let Some(token) = conn.token() else {
        return false;
    };
    let (Some(ip), Ok(port)) = (loopback(host_to_connect), u16::try_from(port_to_connect)) else {
        tracing::info!(
            "ssh: refused a forward to {host_to_connect}:{port_to_connect}: only loopback ports"
        );
        return false;
    };
    let session = match may_forward(conn, &token) {
        Forward::Runtime => None,
        Forward::Session {
            session,
            served_only,
        } => {
            if served_only {
                let serves = conn.options.serves.clone();
                let home = session
                    .fs
                    .as_ref()
                    .map(|fs| fs.home_dir.clone())
                    .unwrap_or_default();
                let served = tokio::task::spawn_blocking(move || serves(&home, ip, port))
                    .await
                    .unwrap_or(false);
                if !served {
                    // The client sees only "administratively prohibited":
                    // russh sends its own reason when the handler declines.
                    tracing::info!(
                        "ssh: refused a forward to {host_to_connect}:{port_to_connect} as {}: \
                         port {port} is not served by this session",
                        conn.user
                    );
                    return false;
                }
            }
            Some(*session)
        }
        Forward::Refused => {
            tracing::info!(
                "ssh: refused a forward to {host_to_connect}:{port_to_connect} as {}: not permitted",
                conn.user
            );
            return false;
        }
    };
    // The forward lands in the addressed session's network: its loopback
    // is the session's, not the runtime's. Only an operator token that
    // names no session reaches the runtime's own.
    let stream = rig_runtime_core::session_net::connect(
        session.as_ref().map(|session| session.id.as_str()),
        std::net::SocketAddr::new(ip, port),
        Duration::from_secs(10),
    )
    .await;
    let stream = match stream {
        Ok(stream) => stream,
        Err(err) => {
            tracing::info!("ssh: forward to {host_to_connect}:{port_to_connect} failed: {err}");
            return false;
        }
    };
    tokio::spawn(carry(channel, stream, conn.ended.subscribe()));
    true
}

/// The loopback address `host` names, if it names one.
fn loopback(host: &str) -> Option<IpAddr> {
    if host.eq_ignore_ascii_case("localhost") {
        return Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    let ip: IpAddr = bare.parse().ok()?;
    ip.to_canonical().is_loopback().then_some(ip)
}

#[cfg(test)]
mod tests {
    use super::super::API_SUBSYSTEM;
    use super::*;
    use crate::ssh_server::test_support::*;
    use crate::test_support::spec_named;
    use rig_runtime_core::session::SessionSpec;
    use rig_runtime_core::tokens::scope;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn only_loopback_addresses_are_forwarded() {
        for host in [
            "127.0.0.1",
            "127.1.2.3",
            "::1",
            "[::1]",
            "localhost",
            "::ffff:127.0.0.1",
        ] {
            assert!(loopback(host).is_some(), "{host}");
        }
        for host in [
            "10.0.0.1",
            "0.0.0.0",
            "::",
            "example.com",
            "169.254.169.254",
            "",
        ] {
            assert!(loopback(host).is_none(), "{host}");
        }
    }

    #[tokio::test]
    async fn direct_tcpip_reaches_loopback_listeners_only() {
        let runner = runner().await;
        let port = echo_server().await;
        let handle = runner.connect("rig", &runner.admin_key()).await;

        let channel = handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 40000)
            .await
            .unwrap();
        let mut stream = channel.into_stream();
        stream.write_all(b"hello").await.unwrap();
        let mut answer = String::new();
        tokio::time::timeout(Duration::from_secs(10), stream.read_to_string(&mut answer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(answer, "echo:hello");

        for host in ["10.1.2.3", "example.com", "0.0.0.0"] {
            assert!(
                handle
                    .channel_open_direct_tcpip(host, port as u32, "127.0.0.1", 40000)
                    .await
                    .is_err(),
                "{host}"
            );
        }
        // Nothing listening: the open fails rather than hanging.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", closed_port as u32, "127.0.0.1", 40000)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_forward_takes_exec_authority_on_the_named_session() {
        let runner = runner().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port() as u32;
        tokio::spawn(async move { while listener.accept().await.is_ok() {} });
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        serve(runner.dir.path(), "box", port);
        let acp = runner.creator_key("acp", &[scope::ACP], &[&id]);
        let context = runner.scoped_key("context", &[scope::CONTEXT], None);
        // `acp` on a session another token created forwards nothing.
        let stranger = runner.scoped_key("stranger", &[scope::ACP], None);
        let handle = runner.connect("box", &stranger).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());

        let handle = runner.connect("box", &acp).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_ok());
        let handle = runner.connect("rig", &acp).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
        let handle = runner.connect("box", &context).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_forward_reaches_only_the_ports_the_session_listens_on() {
        let runner = runner().await;
        let port = echo_server().await as u32;
        let mine = seed(
            &runner.state,
            runner.dir.path(),
            "mine",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let theirs = seed(
            &runner.state,
            runner.dir.path(),
            "theirs",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        // Another holder's server on the shared loopback.
        serve(runner.dir.path(), "theirs", port);
        let key = runner.creator_key("holder", &[scope::ACP], &[&mine]);
        let handle = runner.connect("mine", &key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
        serve(runner.dir.path(), "mine", port);
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_ok());
        // The administrative token keeps reaching any loopback port.
        let other = echo_server().await as u32;
        let admin = runner.connect(&theirs, &runner.admin_key()).await;
        assert!(admin
            .channel_open_direct_tcpip("127.0.0.1", other, "127.0.0.1", 1)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn the_username_names_a_session_an_agent_or_the_runner() {
        let runner = runner().await;
        let key = runner.admin_key();

        let handle = runner.connect("rig", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome.stderr.contains("This is a rig runner"),
            "{outcome:?}"
        );

        let handle = runner.connect("nobody-here", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("no session or agent named 'nobody-here'"),
            "{outcome:?}"
        );
        assert!(runner
            .state
            .registry
            .resolve("nobody-here")
            .unwrap()
            .is_none());

        // An agent the runner knows gets a session named after it. This
        // `echo-agent` cannot build here, so the create fails and says so.
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        let session = runner
            .state
            .registry
            .resolve("echo")
            .unwrap()
            .expect("a session named after the agent");
        assert_eq!(session.agent, "echo-agent");
        assert!(
            outcome.stderr.contains("starting echo-agent as echo"),
            "{outcome:?}"
        );
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome.stderr.contains("session echo is failed"),
            "{outcome:?}"
        );

        // The next login finds that session instead of creating another.
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(!outcome.stderr.contains("starting"), "{outcome:?}");
        let named: Vec<_> = runner
            .state
            .registry
            .list()
            .unwrap()
            .into_iter()
            .filter(|s| s.agent == "echo-agent")
            .collect();
        assert_eq!(named.len(), 1);
    }

    #[tokio::test]
    async fn scopes_decide_who_runs_what() {
        let runner = runner().await;
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let other = seed(
            &runner.state,
            runner.dir.path(),
            "other",
            "/nix/store/none",
            SessionStatus::Idle,
        );

        // No `acp`: no command, even in a session the token created.
        let context = runner.creator_key("context", &[scope::CONTEXT], &[&id]);
        let handle = runner.connect("box", &context).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("permission denied"), "{outcome:?}");

        // `acp` bound to no session reaches only what it created: a session
        // another token created reads as unknown (a connect link's token).
        let connect = runner.creator_key("connect", &[scope::ACP], &[&id]);
        let handle = runner.connect("other", &connect).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome.stderr.contains("no session or agent named 'other'"),
            "{outcome:?}"
        );

        // `acp` bound to another session: no command here.
        let bound = runner.scoped_key("bound", &[scope::ACP], Some(&other));
        let handle = runner.connect("box", &bound).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("permission denied"), "{outcome:?}");

        // `acp` on the session passes for a shell as for a command (the fake
        // root has no shell, so it fails past the check).
        let acp = runner.scoped_key("acp", &[scope::ACP], Some(&id));
        let handle = runner.connect("box", &acp).await;
        let mut channel = handle.channel_open_session().await.unwrap();
        channel.request_shell(true).await.unwrap();
        let outcome = collect(&mut channel).await;
        assert!(!outcome.stderr.contains("permission denied"), "{outcome:?}");

        // Starting an agent's session takes `session:create` as well.
        let handle = runner
            .connect("echo", &runner.scoped_key("acp-only", &[scope::ACP], None))
            .await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("session:create"), "{outcome:?}");
        assert!(runner.state.registry.resolve("echo").unwrap().is_none());
    }

    #[tokio::test]
    async fn a_jwt_key_owns_what_it_starts_and_reaches_nothing_else() {
        let runner = runner().await;
        let (jti, key) = jwt_key(
            &runner,
            "laptop",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["echo-agent"]),
        );

        // The agent it may start: a session the JWT owns.
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(
            outcome.stderr.contains("starting echo-agent as echo"),
            "{outcome:?}"
        );
        let started = runner.state.registry.resolve("echo").unwrap().unwrap();
        assert_eq!(started.token_jti.as_deref(), Some(jti.as_str()));

        // A session someone else started reads as unknown.
        seed(
            &runner.state,
            runner.dir.path(),
            "theirs",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let handle = runner.connect("theirs", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("no session or agent named 'theirs'"),
            "{outcome:?}"
        );
        // And forwards follow ownership.
        let port = echo_server().await as u32;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_err());
        let mine = seed(
            &runner.state,
            runner.dir.path(),
            "mine",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let store = rig_runtime_core::store::SessionStore::open(runner.dir.path()).unwrap();
        let mut record = store.get(&mine).unwrap().unwrap();
        record.token_jti = Some(jti.clone());
        store.upsert(&record).unwrap();
        serve(runner.dir.path(), "mine", port);
        let handle = runner.connect("mine", &key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port, "127.0.0.1", 1)
            .await
            .is_ok());

        // The API over SSH carries the same grant: it lists only its own.
        let channel = handle.channel_open_session().await.unwrap();
        channel
            .request_subsystem(true, API_SUBSYSTEM)
            .await
            .unwrap();
        let mut stream = channel.into_stream();
        stream
            .write_all(b"GET /v1/sessions HTTP/1.1\r\nHost: rig\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            stream.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("\"mine\""), "{response}");
        assert!(response.contains("\"echo\""), "{response}");
        assert!(!response.contains("\"theirs\""), "{response}");
    }

    #[tokio::test]
    async fn a_jwt_key_starts_only_the_agents_it_names() {
        let runner = runner().await;
        let (_, key) = jwt_key(
            &runner,
            "narrow",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["other"]),
        );
        let handle = runner.connect("echo", &key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("this token cannot create echo-agent sessions"),
            "{outcome:?}"
        );
        assert!(runner.state.registry.resolve("echo").unwrap().is_none());
    }

    /// `desk` lands in the key's own home, `desk-<owner>`, created on the first
    /// login as an agent login creates its session; another token gets
    /// another home.
    #[tokio::test]
    async fn a_home_login_lands_in_a_home_per_token() {
        let runner = runner().await;
        let (first, first_key) = jwt_key(
            &runner,
            "laptop",
            &[scope::ACP, scope::SESSION_CREATE],
            None,
        );
        let (second, second_key) = jwt_key(
            &runner,
            "desktop",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["desk-env", "claude-code"]),
        );
        for (jti, key) in [(&first, &first_key), (&second, &second_key)] {
            let handle = runner.connect("desk", key).await;
            let outcome = exec(&handle, "true", b"").await;
            let name = homes::home_name("desk", jti);
            assert!(
                outcome
                    .stderr
                    .contains(&format!("starting desk-env as {name}")),
                "{outcome:?}"
            );
            let home = runner.state.registry.resolve(&name).unwrap().unwrap();
            assert_eq!(home.agent, "desk-env");
            assert_eq!(home.token_jti.as_deref(), Some(jti.as_str()));
        }
        assert_ne!(
            homes::home_name("desk", &first),
            homes::home_name("desk", &second)
        );
        // The next login finds the home instead of creating another.
        let handle = runner.connect("desk", &first_key).await;
        let outcome = exec(&handle, "true", b"").await;
        assert!(!outcome.stderr.contains("starting"), "{outcome:?}");
        // Nobody reaches another's home by its name.
        let handle = runner
            .connect(&homes::home_name("desk", &second), &first_key)
            .await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(2), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_home_login_is_refused_without_a_home_to_own() {
        let runner = runner().await;
        let id = seed(
            &runner.state,
            runner.dir.path(),
            "box",
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let bound = runner.scoped_key("bound", &[scope::ACP, scope::SESSION_CREATE], Some(&id));
        let handle = runner.connect("desk", &bound).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome.stderr.contains("bound to one session"),
            "{outcome:?}"
        );

        let (_, narrow) = jwt_key(
            &runner,
            "narrow",
            &[scope::ACP, scope::SESSION_CREATE],
            Some(&["claude-code"]),
        );
        let handle = runner.connect("desk", &narrow).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(
            outcome
                .stderr
                .contains("`agents` claim does not name desk-env"),
            "{outcome:?}"
        );

        let (jti, reader) = jwt_key(&runner, "reader", &[scope::ACP], None);
        let handle = runner.connect("desk", &reader).await;
        let outcome = exec(&handle, "true", b"").await;
        assert_eq!(outcome.code, Some(1), "{outcome:?}");
        assert!(outcome.stderr.contains("session:create"), "{outcome:?}");
        assert!(runner
            .state
            .registry
            .resolve(&homes::home_name("desk", &jti))
            .unwrap()
            .is_none());
    }

    /// A forward as `desk` goes to the caller's home and only to what that
    /// home serves: another holder's `desk` login does not reach it.
    #[tokio::test]
    async fn a_home_forward_reaches_only_the_callers_home() {
        let runner = runner().await;
        let (jti, key) = jwt_key(&runner, "one", &[scope::ACP, scope::SESSION_CREATE], None);
        let (other_jti, other_key) =
            jwt_key(&runner, "two", &[scope::ACP, scope::SESSION_CREATE], None);
        seed_home(&runner, &jti, "/nix/store/none");
        seed_home(&runner, &other_jti, "/nix/store/none");
        let port = echo_server().await;
        let home = runner
            .dir
            .path()
            .join(format!("{}-home", homes::home_name("desk", &jti)));
        std::fs::write(home.join(format!(".serves-{port}")), "").unwrap();

        let handle = runner.connect("desk", &key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
            .await
            .is_ok());
        let handle = runner.connect("desk", &other_key).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
            .await
            .is_err());
    }

    /// Anyone can compute the administrator's home name. A session that has it
    /// and is not the administrator's home is not logged in to.
    #[tokio::test]
    async fn a_home_login_does_not_enter_another_session_of_that_name() {
        let runner = runner().await;
        let name = homes::home_name("desk", rig_runtime_core::tokens::ADMIN_OWNER);
        let mut spec = SessionSpec {
            name: Some(name.clone()),
            ..spec_named("desk-env")
        };
        let err = runner.state.registry.begin_create(&mut spec).unwrap_err();
        assert!(err.message.contains("reserved"), "{}", err.message);
        // Nor by way of the agent's name.
        let agent = format!("repo.example/x/{name}:latest");
        let mut spec = spec_named(&agent);
        let created = runner.state.registry.begin_create(&mut spec).unwrap();
        assert_eq!(created.name, Some(format!("{name}-alpha")));
        let registry = &runner.state.registry;
        registry.begin_unbound("u1", "nix", None, None).unwrap();
        let bound = registry.bind_agent("u1", &agent, None).await.unwrap();
        assert_eq!(bound.name, Some(format!("{name}-bravo")));

        // One from before names were reserved.
        let (jti, _) = jwt_key(&runner, "one", &[scope::ACP, scope::SESSION_CREATE], None);
        let id = seed(
            &runner.state,
            runner.dir.path(),
            &name,
            "/nix/store/none",
            SessionStatus::Idle,
        );
        let store = rig_runtime_core::store::SessionStore::open(runner.dir.path()).unwrap();
        let mut record = store.get(&id).unwrap().unwrap();
        let port = echo_server().await;
        serve(runner.dir.path(), &name, port as u32);
        let admin = runner.admin_key();
        for (agent, owner) in [("echo", None), ("desk-env", Some(jti))] {
            record.agent = agent.into();
            record.token_jti = owner;
            store.upsert(&record).unwrap();
            let handle = runner.connect("desk", &admin).await;
            let outcome = exec(&handle, "true", b"").await;
            assert_eq!(outcome.code, Some(1), "{outcome:?}");
            assert!(outcome.stderr.contains("is not a desk home"), "{outcome:?}");
            assert!(handle
                .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
                .await
                .is_err());
        }
        // The administrator's own home is one that no token owns.
        record.agent = "desk-env".into();
        record.token_jti = None;
        store.upsert(&record).unwrap();
        let handle = runner.connect("desk", &admin).await;
        assert!(handle
            .channel_open_direct_tcpip("127.0.0.1", port as u32, "127.0.0.1", 1)
            .await
            .is_ok());
    }

    #[test]
    fn an_unbound_session_is_not_an_address() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = crate::test_support::test_state(dir.path());
        let record = state
            .registry
            .begin_unbound("u1", "nix", None, None)
            .unwrap();
        assert_eq!(record.status, SessionStatus::Unbound);
        assert!(addressed(&state, "u1").unwrap().is_none());
    }
}
