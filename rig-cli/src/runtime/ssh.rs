//! SSH runners, as a local HTTP endpoint.
//!
//! A runner at `ssh://[user@]host[:port]` is reached through `ssh`, one
//! process per HTTP connection (multiplexed over one `ControlMaster`
//! connection), behind a loopback listener: every client call, WebSocket and
//! upload works unchanged against `http://127.0.0.1:<port>`. Two server sides
//! answer: the runner's built-in SSH server (`ssh -s host rig-api`), where the
//! key's bound scopes apply, or the host's own sshd running
//! `rig runner dial-stdio`, which bridges to the runtime's Unix socket as its
//! owner. The first connection probes for the built-in server, then sshd.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::core::error::RigError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
}

impl SshTarget {
    /// `ssh://[user@]host[:port]` (or `rig+ssh://`).
    pub fn parse(url: &str) -> Option<Self> {
        let rest = url
            .strip_prefix("ssh://")
            .or_else(|| url.strip_prefix("rig+ssh://"))?;
        let rest = rest.trim_end_matches('/');
        let (user, hostport) = match rest.rsplit_once('@') {
            Some((user, rest)) => (Some(user.to_string()), rest),
            None => (None, rest),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((host, port)) => (host, Some(port.parse().ok()?)),
            None => (hostport, None),
        };
        (!host.is_empty()).then(|| Self {
            user,
            host: host.to_string(),
            port,
        })
    }

    pub fn url(&self) -> String {
        let mut url = String::from("ssh://");
        if let Some(user) = &self.user {
            url.push_str(user);
            url.push('@');
        }
        url.push_str(&self.host);
        if let Some(port) = self.port {
            url.push_str(&format!(":{port}"));
        }
        url
    }

    fn destination(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }
}

pub fn is_ssh_url(url: &str) -> bool {
    url.starts_with("ssh://") || url.starts_with("rig+ssh://")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// The runner's own SSH server: `rig-api` subsystem.
    BuiltIn,
    /// The host's sshd: `rig runner dial-stdio`.
    HostSshd,
}

fn tunnels() -> &'static Mutex<HashMap<String, String>> {
    static TUNNELS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    TUNNELS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether `base_url` is a tunnel this process opened (so not the local runtime).
pub fn is_tunnel(base_url: &str) -> bool {
    tunnels()
        .lock()
        .expect("tunnels")
        .values()
        .any(|tunnel| tunnel == base_url.trim_end_matches('/'))
}

/// The loopback endpoint for an SSH runner, opening the tunnel on first use.
pub fn tunnel(target: &SshTarget) -> Result<String, RigError> {
    let key = target.url();
    if let Some(base) = tunnels().lock().expect("tunnels").get(&key) {
        return Ok(base.clone());
    }
    start_master(target);
    let side = probe(target)?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| RigError::new(format!("cannot open a local tunnel: {e}")))?;
    let base = format!(
        "http://{}",
        listener
            .local_addr()
            .map_err(|e| RigError::new(format!("cannot open a local tunnel: {e}")))?
    );
    let target = target.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let target = target.clone();
            std::thread::spawn(move || {
                if let Err(err) = relay(stream, &target, side) {
                    eprintln!("rig: ssh tunnel to {}: {}", target.host, err.message);
                }
            });
        }
    });
    tunnels().lock().expect("tunnels").insert(key, base.clone());
    Ok(base)
}

fn ssh_binary() -> String {
    std::env::var("RIG_SSH").unwrap_or_else(|_| "ssh".to_string())
}

/// `ssh` argv for one connection to `target` on `side`.
fn ssh_args(target: &SshTarget, side: Side) -> Vec<String> {
    // `LogLevel=ERROR`: a warning ssh prints on every connection (a host key
    // added, a classical key exchange) would land on every rig command.
    let mut args: Vec<String> = vec![
        "-T".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-o".into(),
        "LogLevel=ERROR".into(),
    ];
    // Use the master `start_master` left behind, never become one: a master
    // that persists keeps the stderr it was started with, and a pipeline
    // reading rig's stderr would wait a minute for it.
    if let Some(path) = control_path() {
        args.extend(["-o".into(), "ControlMaster=no".into(), "-o".into(), path]);
    }
    if let Some(port) = target.port {
        args.extend(["-p".into(), port.to_string()]);
    }
    match side {
        Side::BuiltIn => {
            args.extend([
                "-s".into(),
                "--".into(),
                target.destination(),
                "rig-api".into(),
            ]);
        }
        Side::HostSshd => {
            let rig = std::env::var("RIG_REMOTE_RIG").unwrap_or_else(|_| "rig".to_string());
            args.extend([
                "--".into(),
                target.destination(),
                rig,
                "runner".into(),
                "dial-stdio".into(),
            ]);
        }
    }
    args
}

fn control_path() -> Option<String> {
    control_dir().map(|dir| format!("ControlPath={}/rig-%C", dir.display()))
}

/// One shared connection per target, so each tunnelled HTTP connection skips
/// the key exchange and the login. `-f` backgrounds it after the login, with
/// every descriptor pointed at /dev/null. Best effort: without it each
/// connection logs in on its own.
fn start_master(target: &SshTarget) {
    let Some(path) = control_path() else {
        return;
    };
    let mut args: Vec<String> = vec![
        "-o".into(),
        "ControlMaster=auto".into(),
        "-o".into(),
        path,
        "-o".into(),
        "ControlPersist=60".into(),
        "-o".into(),
        "ConnectTimeout=15".into(),
        "-N".into(),
        "-f".into(),
    ];
    if let Some(port) = target.port {
        args.extend(["-p".into(), port.to_string()]);
    }
    args.extend(["--".into(), target.destination()]);
    let _ = Command::new(ssh_binary())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn control_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")?;
    let dir = std::path::PathBuf::from(base).join("rig-ssh");
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

fn spawn(target: &SshTarget, side: Side, quiet: bool) -> Result<Child, RigError> {
    Command::new(ssh_binary())
        .args(ssh_args(target, side))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if quiet {
            Stdio::piped()
        } else {
            Stdio::inherit()
        })
        .spawn()
        .map_err(|e| RigError::new(format!("cannot run {}: {e}", ssh_binary())))
}

/// Ask each side for `/healthz` and keep the first that answers like HTTP.
fn probe(target: &SshTarget) -> Result<Side, RigError> {
    let mut reasons = Vec::new();
    for side in [Side::BuiltIn, Side::HostSshd] {
        match probe_side(target, side) {
            Ok(()) => return Ok(side),
            Err(reason) => reasons.push(reason),
        }
    }
    Err(RigError::with_hint(
        format!("cannot reach a runner over SSH at {}", target.url()),
        format!(
            "the built-in server said: {}; the host's sshd said: {}. A runner behind sshd needs `rig` on that host's PATH (or RIG_REMOTE_RIG)",
            reasons[0], reasons[1]
        ),
    ))
}

fn probe_side(target: &SshTarget, side: Side) -> Result<(), String> {
    let mut child = spawn(target, side, true).map_err(|e| e.message)?;
    let mut stdin = child.stdin.take().expect("piped");
    let _ = stdin.write_all(b"GET /healthz HTTP/1.1\r\nHost: rig\r\nConnection: close\r\n\r\n");
    let mut stdout = child.stdout.take().expect("piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut head = [0u8; 12];
        let read = stdout.read_exact(&mut head).map(|()| head);
        let _ = tx.send(read);
    });
    let answer = rx.recv_timeout(Duration::from_secs(30));
    drop(stdin);
    let _ = child.kill();
    let output = child.wait_with_output().ok();
    match answer {
        Ok(Ok(head)) if head.starts_with(b"HTTP/1.") => Ok(()),
        Ok(_) | Err(_) => Err(output
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "no HTTP answer".to_string())),
    }
}

/// One loopback connection ↔ one `ssh` process.
fn relay(stream: TcpStream, target: &SshTarget, side: Side) -> Result<(), RigError> {
    // The runtime's own listeners do the same (`no_delay`): a small frame must
    // not wait for the reader to acknowledge the one before it.
    let _ = stream.set_nodelay(true);
    let mut child = spawn(target, side, false)?;
    let mut to_ssh = child.stdin.take().expect("piped");
    let mut from_ssh = child.stdout.take().expect("piped");
    let mut inbound = stream
        .try_clone()
        .map_err(|e| RigError::new(e.to_string()))?;
    let mut outbound = stream;
    let up = std::thread::spawn(move || {
        let _ = pump(&mut inbound, &mut to_ssh);
        // Closing ssh's stdin ends the remote side's read half.
        drop(to_ssh);
    });
    let _ = pump(&mut from_ssh, &mut outbound);
    let _ = outbound.shutdown(std::net::Shutdown::Both);
    let _ = up.join();
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}

/// Move bytes as they arrive. `io::copy` between two descriptors takes the
/// kernel's splice/sendfile path on Linux, which holds a request in the pipe
/// until the writer closes: the far side then answers only at EOF.
fn pump(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        to.write_all(&buf[..n])?;
        to.flush()?;
    }
}

/// `rig runner dial-stdio`: stdin/stdout ↔ the local runtime's Unix socket.
#[cfg(unix)]
pub fn dial_stdio(socket: &std::path::Path) -> Result<(), RigError> {
    use std::os::unix::net::UnixStream;
    let stream = UnixStream::connect(socket)
        .map_err(|e| RigError::new(format!("no runtime listens at {}: {e}", socket.display())))?;
    let mut to_runtime = stream
        .try_clone()
        .map_err(|e| RigError::new(e.to_string()))?;
    let mut from_runtime = stream;
    let up = std::thread::spawn(move || {
        let _ = pump(&mut std::io::stdin(), &mut to_runtime);
        let _ = to_runtime.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = std::io::stdout().lock();
    let _ = pump(&mut from_runtime, &mut stdout);
    let _ = stdout.flush();
    drop(up);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_runner_urls() {
        let t = SshTarget::parse("ssh://me@box.example.com:2222").unwrap();
        assert_eq!(t.user.as_deref(), Some("me"));
        assert_eq!(t.host, "box.example.com");
        assert_eq!(t.port, Some(2222));
        assert_eq!(t.url(), "ssh://me@box.example.com:2222");
        assert_eq!(
            SshTarget::parse("rig+ssh://box").unwrap().url(),
            "ssh://box"
        );
        assert!(SshTarget::parse("https://box").is_none());
        assert!(SshTarget::parse("ssh://me@").is_none());
    }

    #[test]
    fn each_side_gets_its_own_command() {
        let t = SshTarget::parse("ssh://me@box:2222").unwrap();
        let builtin = ssh_args(&t, Side::BuiltIn);
        assert!(builtin.ends_with(&["-s".into(), "--".into(), "me@box".into(), "rig-api".into()]));
        assert!(builtin.windows(2).any(|w| w == ["-p", "2222"]));
        let sshd = ssh_args(&t, Side::HostSshd);
        assert!(sshd.ends_with(&["runner".into(), "dial-stdio".into()]));
        // A destination can never be read as an option.
        assert!(sshd.contains(&"--".to_string()));
    }
}
