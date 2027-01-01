//! Fixtures shared by more than one SSH server concern's tests.

use std::sync::Arc;
use std::time::Duration;

use rig_runtime_core::homes;
use rig_runtime_core::session::{SessionSpec, SessionStatus};
use rig_runtime_core::session_fs::SessionFs;
use rig_runtime_core::tokens::{Token, TokenSpec};
use russh::keys::PrivateKeyWithHashAlg;
use russh::{client, Channel, ChannelMsg};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::login::serve_on;
use super::Options;
use crate::test_support::spec_named;
use crate::AppState;

pub(super) struct Client;

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKey,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// `relative` inside the first store path whose name contains `marker`.
pub(super) fn store_path(marker: &str, relative: &str) -> Option<String> {
    let mut entries: Vec<_> = std::fs::read_dir("/nix/store")
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    entries.into_iter().find_map(|path| {
        let name = path.file_name()?.to_string_lossy().into_owned();
        if !name.contains(marker) || name.ends_with(".drv") {
            return None;
        }
        let candidate = path.join(relative);
        candidate
            .exists()
            .then(|| candidate.to_string_lossy().into_owned())
    })
}

/// The host's bash and coreutils, which a fake session root links into
/// `/bin`; `None` (and the test skips) on a host without them or without
/// a working bwrap.
pub(super) fn tools() -> Option<(String, String)> {
    let bash = store_path("-bash-", "bin/bash")?;
    let coreutils = store_path("-coreutils-", "bin/stty")?;
    let coreutils = std::path::Path::new(&coreutils)
        .parent()?
        .to_string_lossy()
        .into_owned();
    let bwrap = rig_runtime_core::bwrap::resolve_bwrap().ok()?;
    let works = std::process::Command::new(bwrap)
        .args(["--ro-bind", "/", "/", &bash, "-c", "true"])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);
    works.then_some((bash, coreutils))
}

/// A session root with `/bin` linked to the host's bash and coreutils.
pub(super) fn fake_root(dir: &std::path::Path, (bash, coreutils): &(String, String)) -> String {
    let root = dir.join("root");
    for path in [
        "home/agent",
        "nix/store",
        "tmp",
        "dev",
        "proc",
        "etc",
        "bin",
        "run",
    ] {
        std::fs::create_dir_all(root.join(path)).unwrap();
    }
    for path in ["etc/resolv.conf", "etc/hosts"] {
        std::fs::write(root.join(path), "").unwrap();
    }
    for entry in std::fs::read_dir(coreutils).unwrap().flatten() {
        std::os::unix::fs::symlink(entry.path(), root.join("bin").join(entry.file_name())).unwrap();
    }
    for name in ["bash", "sh"] {
        std::os::unix::fs::symlink(bash, root.join("bin").join(name)).unwrap();
    }
    root.to_string_lossy().into_owned()
}

/// Mark `port` as one the session `name` (seeded under `dir`) listens on.
pub(super) fn serve(dir: &std::path::Path, name: &str, port: u32) {
    std::fs::write(dir.join(format!("{name}-home/.serves-{port}")), "").unwrap();
}

/// A session of `echo` named `name` in `status`, rooted at `root`.
pub(super) fn seed(
    state: &AppState,
    dir: &std::path::Path,
    name: &str,
    root: &str,
    status: SessionStatus,
) -> String {
    let mut spec = SessionSpec {
        name: Some(name.to_string()),
        ..spec_named("echo")
    };
    let id = state.registry.begin_home(&mut spec).expect("create").id;
    let home = dir.join(format!("{name}-home"));
    let workdir = dir.join(format!("{name}-workdir"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workdir).unwrap();
    let store = rig_runtime_core::store::SessionStore::open(dir).expect("store");
    let mut record = store.get(&id).expect("get").expect("record");
    record.status = status;
    record.error = (status == SessionStatus::Failed).then(|| "boom".to_string());
    record.fs = Some(SessionFs {
        home_dir: home.to_string_lossy().into_owned(),
        workdir_host_path: workdir.to_string_lossy().into_owned(),
        guest_workdir: "/home/dev/project".to_string(),
        root_store_path: root.to_string(),
        nix_upper: None,
        nix_work: None,
        nix_state: None,
        nix_bin: None,
        materialize_path: None,
    });
    store.upsert(&record).expect("upsert");
    id
}

pub(super) struct Runner {
    pub(super) dir: crate::test_support::TestDir,
    pub(super) state: AppState,
    pub(super) addr: std::net::SocketAddr,
}

/// A server whose only catalog agent is `echo`.
pub(super) async fn runner() -> Runner {
    let dir = crate::test_support::tempdir().unwrap();
    let state = crate::test_support::test_state(dir.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let options = Options {
        shell: "/bin/bash".to_string(),
        agents: Arc::new(|_, name| {
            Box::pin(async move { (name == "echo").then(|| "echo-agent".to_string()) })
        }),
        // No test process is a sandboxed session: a session "listens" on
        // the ports `serve` marks in its home.
        serves: Arc::new(|home, _, port| {
            std::path::Path::new(home)
                .join(format!(".serves-{port}"))
                .exists()
        }),
    };
    tokio::spawn(serve_on(
        listener,
        state.clone(),
        crate::router(state.clone()),
        options,
    ));
    Runner { dir, state, addr }
}

impl Runner {
    /// A client key bound to the token `secret` names.
    pub(super) fn key(&self, label: &str, secret: &str) -> russh::keys::PrivateKey {
        let identity =
            rig_core::runner::RunnerIdentity::load_or_create(&self.dir.path().join(label)).unwrap();
        let pem = identity
            .private_key()
            .to_openssh(ssh_key::LineEnding::LF)
            .unwrap();
        let key = russh::keys::PrivateKey::from_openssh(pem.as_bytes()).unwrap();
        let line = key.public_key().to_openssh().unwrap();
        assert!(self
            .state
            .tokens
            .bind_ssh_key(secret, &line, label)
            .unwrap());
        key
    }

    pub(super) fn admin_key(&self) -> russh::keys::PrivateKey {
        self.key("admin", "global-token")
    }

    /// A key for a durable token of `scopes`, bound to no session, that
    /// created the sessions `created` (`Token::reaches_session`).
    pub(super) fn creator_key(
        &self,
        label: &str,
        scopes: &[&str],
        created: &[&str],
    ) -> russh::keys::PrivateKey {
        let minted = self
            .state
            .tokens
            .mint_durable(
                TokenSpec {
                    session_id: None,
                    scopes: scopes.iter().map(|s| s.to_string()).collect(),
                    ttl_ms: 0,
                    one_time: false,
                },
                label,
            )
            .unwrap();
        let store = rig_runtime_core::store::SessionStore::open(self.dir.path()).unwrap();
        for id in created {
            let mut record = store.get(id).unwrap().unwrap();
            record.creator_token = minted.record.opaque_id.clone();
            store.upsert(&record).unwrap();
        }
        self.key(label, &minted.token)
    }

    /// A key for a durable token of `scopes`, bound to `session` if any.
    pub(super) fn scoped_key(
        &self,
        label: &str,
        scopes: &[&str],
        session: Option<&str>,
    ) -> russh::keys::PrivateKey {
        let minted = self
            .state
            .tokens
            .mint_durable(
                TokenSpec {
                    session_id: session.map(str::to_string),
                    scopes: scopes.iter().map(|s| s.to_string()).collect(),
                    ttl_ms: 0,
                    one_time: false,
                },
                label,
            )
            .unwrap();
        self.key(label, &minted.token)
    }

    pub(super) async fn connect(
        &self,
        user: &str,
        key: &russh::keys::PrivateKey,
    ) -> client::Handle<Client> {
        let config = Arc::new(client::Config::default());
        let mut handle = client::connect(config, self.addr, Client).await.unwrap();
        let auth = handle
            .authenticate_publickey(
                user,
                PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None),
            )
            .await
            .unwrap();
        assert!(auth.success());
        handle
    }
}

#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub(super) code: Option<u32>,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

/// Read a channel to its close.
pub(super) async fn collect(channel: &mut Channel<client::Msg>) -> Outcome {
    let mut outcome = Outcome::default();
    let read = async {
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    outcome.stdout.push_str(&String::from_utf8_lossy(&data))
                }
                ChannelMsg::ExtendedData { data, ext: 1 } => {
                    outcome.stderr.push_str(&String::from_utf8_lossy(&data))
                }
                ChannelMsg::ExitStatus { exit_status } => outcome.code = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(120), read)
        .await
        .expect("the channel closes");
    outcome
}

pub(super) async fn exec(handle: &client::Handle<Client>, command: &str, stdin: &[u8]) -> Outcome {
    let mut channel = handle.channel_open_session().await.unwrap();
    channel.exec(true, command).await.unwrap();
    channel.data(stdin).await.unwrap();
    channel.eof().await.unwrap();
    collect(&mut channel).await
}

/// A loopback server that answers `echo:` and the first five bytes.
pub(super) async fn echo_server() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut line = vec![0u8; 5];
                if socket.read_exact(&mut line).await.is_ok() {
                    let _ = socket.write_all(b"echo:").await;
                    let _ = socket.write_all(&line).await;
                }
            });
        }
    });
    port
}

/// A JWT the administrator minted, and a key bound to it.
pub(super) fn jwt_key(
    runner: &Runner,
    label: &str,
    scopes: &[&str],
    agents: Option<&[&str]>,
) -> (String, russh::keys::PrivateKey) {
    let request: rig_runtime_core::token_bags::MintRequest =
        serde_json::from_value(serde_json::json!({
            "label": label,
            "scopes": scopes,
            "agents": agents,
        }))
        .unwrap();
    let minted = runner
        .state
        .tokens
        .jwt()
        .expect("the runtime issues JWTs")
        .mint(&Token::administrative(), request)
        .expect("mint");
    let key = runner.key(label, &minted.token);
    (minted.jti, key)
}

/// A `desk-env` home owned by the JWT `jti`, rooted at `root`.
pub(super) fn seed_home(runner: &Runner, jti: &str, root: &str) -> String {
    let name = homes::home_name("desk", jti);
    let id = seed(
        &runner.state,
        runner.dir.path(),
        &name,
        root,
        SessionStatus::Idle,
    );
    let store = rig_runtime_core::store::SessionStore::open(runner.dir.path()).unwrap();
    let mut record = store.get(&id).unwrap().unwrap();
    record.agent = "desk-env".into();
    record.token_jti = Some(jti.to_string());
    let agent_dir = runner.dir.path().join(format!("{name}-agent"));
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("runtime.json"),
        r#"{"home":{"runtimeAccess":true,"workspace":true,"artifacts":{"tool":{
            "archive":"https://x.invalid/{version}.tar.gz",
            "checksums":"https://x.invalid/{version}/SUMS",
            "platforms":{},"executable":"tool"}}}}"#,
    )
    .unwrap();
    record.fs.as_mut().unwrap().materialize_path = Some(agent_dir.to_string_lossy().into_owned());
    store.upsert(&record).unwrap();
    id
}
