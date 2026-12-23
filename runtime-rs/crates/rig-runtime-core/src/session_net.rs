//! A session's own network on a root runtime.
//!
//! The hosted runtime runs every tenant's sessions in one pod. Sharing the
//! pod's network namespace would let a session reach another session's
//! loopback servers (T3's `t3 serve`, an agent's HTTP services, MCP servers),
//! abstract Unix sockets, the runtime's own ports, sidecars, the Kubernetes
//! API and the cloud metadata service. So each session's holder
//! ([`crate::session_ns`]) gets a network namespace of its own
//! (`--unshare-net`), and every process of the session joins it, secretGuard's
//! privileged ones included (they join the network only).
//!
//! [`Link::attach`] connects it to the outside, as the runtime, before any
//! session process runs:
//!
//! 1. a firewall in the namespace (`nft`, loaded through the helper's
//!    `net-exec`), which the session cannot change: it holds no capability
//!    there. Outbound traffic may go anywhere public. It may not go to
//!    loopback-of-the-pod addresses, private, shared, link-local (the
//!    metadata service at 169.254.169.254), multicast or reserved ranges, or
//!    the IPv6 equivalents (ULA, link-local, mapped). DNS to the pod's
//!    resolvers is the one exception, and `RIG_SESSION_NET_ALLOW` lists the
//!    operator's (comma-separated CIDRs);
//! 2. `pasta` (passt), which gives the namespace the pod's addresses and
//!    routes, and carries its outbound TCP, UDP and ICMP through sockets in
//!    the pod. No port is forwarded in either direction (`-t none -u none -T
//!    none -U none`), and the gateway does not map to the pod's loopback
//!    (`--no-map-gw`).
//!
//! The runtime reaches a session's servers (HTTP work, readiness, SSH
//! `direct-tcpip`) through sockets it creates inside the namespace
//! ([`connect`], [`Relay`]), never through the pod's loopback.
//!
//! A root runtime without `pasta` or `nft` starts no session: it fails closed.
//! A runtime that is not root (one user's machine) keeps sharing its network.

use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;

use crate::session_ns::NetRef;

/// Operator CIDRs a session may reach although they are private.
pub const ALLOW_ENV: &str = "RIG_SESSION_NET_ALLOW";

/// Destinations no session reaches (IPv4).
const BLOCKED_V4: [&str; 13] = [
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.0.0.0/24",
    "192.0.2.0/24",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "198.51.100.0/24",
    "224.0.0.0/4",
    "240.0.0.0/4",
];
/// And IPv6: loopback, unspecified, mapped and translated IPv4, ULA,
/// link-local, multicast, documentation.
const BLOCKED_V6: [&str; 8] = [
    "::1/128",
    "::/128",
    "::ffff:0:0/96",
    "64:ff9b::/96",
    "fc00::/7",
    "fe80::/10",
    "ff00::/8",
    "2001:db8::/32",
];

/// Whether sessions get a network of their own: on a root runtime.
pub fn enabled() -> bool {
    crate::session_ns::runtime_is_root()
}

/// What links one session's namespace to the outside; dropping it cuts it.
pub struct Link {
    pasta: Child,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.pasta.kill();
        let _ = self.pasta.wait();
    }
}

impl Link {
    /// Firewall the namespace, then start `pasta` on it and wait until the
    /// namespace has its route.
    pub fn attach(net: NetRef) -> Result<Self, RigError> {
        load_firewall(net)?;
        let pasta = rig_nix::bin::which_on_path("pasta").ok_or_else(|| {
            RigError::new(
                "pasta (passt) is not installed: a root runtime gives a session a network of its own through it and starts none without",
            )
        })?;
        let mut child = Command::new(&pasta)
            .args(pasta_args(net))
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| RigError::new(format!("cannot start {}: {e}", pasta.display())))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
                }
                return Err(RigError::new(format!(
                    "pasta exited ({status}) before the session's network was up: {}",
                    stderr.trim()
                )));
            }
            // The route appears before pasta finishes starting: it must still
            // run a moment later, or the namespace lost its interface again.
            if has_default_route(net) {
                std::thread::sleep(Duration::from_millis(100));
                if matches!(child.try_wait(), Ok(None)) && has_default_route(net) {
                    // Nothing reads it from here on; pasta is quiet.
                    drop(child.stderr.take());
                    return Ok(Self { pasta: child });
                }
                continue;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RigError::new(
                    "the session's network did not come up within 10s",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn pasta_args(net: NetRef) -> Vec<String> {
    [
        "--config-net",
        "--quiet",
        "--foreground",
        // It cannot watch `/proc/<pid>/ns` once it drops its privileges; the
        // runtime kills it with the holder instead.
        "--no-netns-quit",
        "--no-map-gw",
        "-t",
        "none",
        "-u",
        "none",
        "-T",
        "none",
        "-U",
        "none",
        "--netns",
    ]
    .into_iter()
    .map(str::to_string)
    .chain([format!("/proc/{}/ns/net", net.pid)])
    .collect()
}

/// `/proc/<pid>/net/route` shows the namespace's own table.
fn has_default_route(net: NetRef) -> bool {
    let v4 = std::fs::read_to_string(format!("/proc/{}/net/route", net.pid))
        .map(|text| {
            text.lines()
                .skip(1)
                .any(|line| line.split_whitespace().nth(1) == Some("00000000"))
        })
        .unwrap_or(false);
    let v6 = std::fs::read_to_string(format!("/proc/{}/net/ipv6_route", net.pid))
        .map(|text| {
            text.lines()
                .any(|line| line.starts_with("00000000000000000000000000000000 00"))
        })
        .unwrap_or(false);
    v4 || v6
}

/// Nameservers of the pod's `/etc/resolv.conf`, which sessions get too.
fn resolvers(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut v4, mut v6) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("nameserver") {
            continue;
        }
        match words.next().map(|a| a.parse::<std::net::IpAddr>()) {
            Some(Ok(std::net::IpAddr::V4(a))) => v4.push(a.to_string()),
            Some(Ok(std::net::IpAddr::V6(a))) => v6.push(a.to_string()),
            _ => {}
        }
    }
    (v4, v6)
}

fn split_cidrs(list: &str) -> (Vec<String>, Vec<String>) {
    let (mut v4, mut v6) = (Vec::new(), Vec::new());
    for cidr in list.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        let addr = cidr.split('/').next().unwrap_or(cidr);
        match addr.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(_)) => v4.push(cidr.to_string()),
            Ok(std::net::IpAddr::V6(_)) => v6.push(cidr.to_string()),
            Err(_) => {}
        }
    }
    (v4, v6)
}

/// The namespace's nft ruleset. `resolv` is `/etc/resolv.conf`, `allow` the
/// operator's [`ALLOW_ENV`].
pub fn ruleset(resolv: &str, allow: &str) -> String {
    let set = |items: &[String]| format!("{{ {} }}", items.join(", "));
    let fixed = |items: &[&str]| set(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let (dns4, dns6) = resolvers(resolv);
    let (allow4, allow6) = split_cidrs(allow);
    let mut rules = vec![
        "flush ruleset".to_string(),
        "table inet rig_session {".to_string(),
        "  chain output {".to_string(),
        "    type filter hook output priority filter; policy accept;".to_string(),
        "    oifname \"lo\" accept".to_string(),
    ];
    if !dns4.is_empty() {
        rules.push(format!(
            "    ip daddr {} meta l4proto {{ tcp, udp }} th dport 53 accept",
            set(&dns4)
        ));
    }
    if !dns6.is_empty() {
        rules.push(format!(
            "    ip6 daddr {} meta l4proto {{ tcp, udp }} th dport 53 accept",
            set(&dns6)
        ));
    }
    if !allow4.is_empty() {
        rules.push(format!("    ip daddr {} accept", set(&allow4)));
    }
    if !allow6.is_empty() {
        rules.push(format!("    ip6 daddr {} accept", set(&allow6)));
    }
    rules.push(format!("    ip daddr {} reject", fixed(&BLOCKED_V4)));
    rules.push(format!("    ip6 daddr {} reject", fixed(&BLOCKED_V6)));
    rules.extend(["  }".to_string(), "}".to_string(), String::new()]);
    rules.join("\n")
}

fn load_firewall(net: NetRef) -> Result<(), RigError> {
    use std::io::Write as _;
    let nft = rig_nix::bin::which_on_path("nft").ok_or_else(|| {
        RigError::new(
            "nft (nftables) is not installed: a root runtime firewalls every session's network with it and starts none without",
        )
    })?;
    let helper = crate::session_ns::helper()
        .ok_or_else(|| RigError::new("a root runtime has no sandbox helper"))?;
    let resolv = std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
    let allow = rig_core::core::env::var(ALLOW_ENV).unwrap_or_default();
    let rules = ruleset(&resolv, &allow);
    let mut child = Command::new(&helper)
        .args([
            crate::session_ns::HELPER_ARG,
            "net-exec",
            &format!("{}:{}", net.pid, net.ino),
            "--",
        ])
        .arg(&nft)
        .args(["-f", "-"])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| RigError::new(format!("cannot start the session firewall: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(rules.as_bytes())
            .map_err(|e| RigError::new(format!("cannot load the session firewall: {e}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| RigError::new(format!("the session firewall did not load: {e}")))?;
    if !output.status.success() {
        return Err(RigError::new(format!(
            "the session firewall did not load: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Whether the runtime must reach `session_id`'s servers inside its own
/// network: it has one.
fn net_of(session_id: Option<&str>) -> std::io::Result<Option<NetRef>> {
    let Some(id) = session_id else {
        return Ok(None);
    };
    match crate::session_ns::session_net(id) {
        Some(net) => Ok(Some(net)),
        None if enabled() => Err(std::io::Error::new(
            std::io::ErrorKind::NotConnected,
            format!("session {id} has no network namespace running"),
        )),
        None => Ok(None),
    }
}

/// Connect to `addr` as seen from inside `session_id`'s network (the pod's
/// own when the session has none). The socket is created on a thread of its
/// own that enters the namespace and ends, so no runtime thread changes
/// namespace.
pub async fn connect(
    session_id: Option<&str>,
    addr: SocketAddr,
    timeout: Duration,
) -> std::io::Result<tokio::net::TcpStream> {
    let Some(net) = net_of(session_id)? else {
        return tokio::time::timeout(timeout, tokio::net::TcpStream::connect(addr))
            .await
            .map_err(|_| std::io::ErrorKind::TimedOut)?;
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("session-net".into())
        .spawn(move || {
            let result = net.enter().and_then(|()| {
                let stream = std::net::TcpStream::connect_timeout(&addr, timeout)?;
                stream.set_nonblocking(true)?;
                Ok(stream)
            });
            let _ = tx.send(result);
        })?;
    let stream = rx
        .await
        .map_err(|_| std::io::Error::other("the session-net thread ended"))??;
    tokio::net::TcpStream::from_std(stream)
}

/// A loopback port in the runtime's network that forwards every connection to
/// `target` inside a session's network, while it lives. For clients that
/// cannot take a socket (reqwest). Only the runtime is in its network: no
/// session process can reach the port.
pub struct Relay {
    pub addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    /// `None` when the session shares the runtime's network: connect to
    /// `target` directly.
    pub async fn open(
        session_id: Option<&str>,
        target: SocketAddr,
    ) -> std::io::Result<Option<Self>> {
        let Some(_) = net_of(session_id)? else {
            return Ok(None);
        };
        let id = session_id.expect("a session").to_string();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let id = id.clone();
                tokio::spawn(async move {
                    if let Ok(mut outbound) =
                        connect(Some(&id), target, Duration::from_secs(30)).await
                    {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        });
        Ok(Some(Self { addr, task }))
    }
}

/// `host:port` (a name resolves in the runtime: only loopback and literal
/// addresses make sense inside a session) as one address.
pub fn socket_addr(host: &str, port: u16) -> Option<SocketAddr> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return Some(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    host.parse::<std::net::IpAddr>()
        .ok()
        .map(|ip| SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_firewall_blocks_the_pod_and_metadata_but_not_dns() {
        let rules = ruleset(
            "search svc.cluster.local\nnameserver 10.43.0.10\nnameserver fd00::a\n",
            "10.9.0.0/16, bogus, 2001:db8:1::/48",
        );
        assert!(rules.starts_with("flush ruleset\n"));
        assert!(
            rules.contains("ip daddr { 10.43.0.10 } meta l4proto { tcp, udp } th dport 53 accept")
        );
        assert!(rules.contains("ip6 daddr { fd00::a } meta l4proto"));
        assert!(rules.contains("ip daddr { 10.9.0.0/16 } accept"));
        assert!(rules.contains("ip6 daddr { 2001:db8:1::/48 } accept"));
        assert!(!rules.contains("bogus"));
        for blocked in [
            "169.254.0.0/16",
            "10.0.0.0/8",
            "127.0.0.0/8",
            "172.16.0.0/12",
        ] {
            assert!(rules.contains(blocked), "{blocked}");
        }
        // DNS and the operator's list come before the blocks.
        let dns = rules.find("dport 53").unwrap();
        let block = rules.find("10.0.0.0/8").unwrap();
        assert!(dns < block);
        let bare = ruleset("", "");
        assert!(!bare.contains("dport 53") && bare.contains("reject"));
    }

    #[test]
    fn pasta_forwards_no_port_and_no_gateway() {
        let args = pasta_args(NetRef { pid: 42, ino: 7 }).join(" ");
        for flag in [
            "-t none",
            "-u none",
            "-T none",
            "-U none",
            "--no-map-gw",
            "--config-net",
        ] {
            assert!(args.contains(flag), "{flag}: {args}");
        }
        assert!(args.ends_with("--netns /proc/42/ns/net"));
    }

    #[test]
    fn only_literal_and_loopback_hosts_are_addresses() {
        assert_eq!(
            socket_addr("localhost", 80),
            Some(SocketAddr::from(([127, 0, 0, 1], 80)))
        );
        assert_eq!(socket_addr("[::1]", 9).map(|a| a.port()), Some(9));
        assert_eq!(socket_addr("example.com", 80), None);
    }
}
