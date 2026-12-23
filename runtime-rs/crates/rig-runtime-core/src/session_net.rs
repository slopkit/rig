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

use std::net::{IpAddr, SocketAddr};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;

use crate::session_ns::NetRef;

/// Operator destinations a session may reach although they are blocked, by
/// protocol and port: `CIDR:tcp:443,22;CIDR:udp:5353;CIDR:any`, entries split
/// by `;` or whitespace, IPv6 in brackets (`[2001:db8::/48]:tcp:443`), port
/// ranges as `8000-8099`. A host name (`postgresql.postgresql.svc.cluster.local:tcp:5432`)
/// stands for the addresses it resolves to when a session's firewall loads;
/// one that does not resolve opens nothing. A target alone is refused: name
/// the ports, or `any`.
pub const ALLOW_ENV: &str = "RIG_SESSION_NET_ALLOW";

/// Operator destinations no session reaches although they are public: the
/// node's own addresses (kubelet, API server, NodePorts), other cluster
/// ranges. `CIDR;CIDR`, IPv6 in brackets.
pub const DENY_ENV: &str = "RIG_SESSION_NET_DENY";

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

/// One validated CIDR: the network address (no host bits) and its prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cidr {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Cidr {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let (addr, prefix) = match raw.split_once('/') {
            Some((addr, prefix)) => (addr, Some(prefix)),
            None => (raw, None),
        };
        let addr: IpAddr = addr
            .parse()
            .map_err(|_| format!("'{raw}' is not an IP address or CIDR"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            None => max,
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("'{raw}': the prefix must be 0..={max}"))?,
        };
        let cidr = Self { addr, prefix };
        if cidr.network() != addr {
            return Err(format!(
                "'{raw}' has host bits set; the network is {}/{prefix}",
                cidr.network()
            ));
        }
        Ok(cidr)
    }

    /// `addr` masked to `prefix`.
    pub fn of(addr: IpAddr, prefix: u8) -> Self {
        let cidr = Self { addr, prefix };
        Self {
            addr: cidr.network(),
            prefix,
        }
    }

    fn network(&self) -> IpAddr {
        match self.addr {
            IpAddr::V4(a) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                IpAddr::V4((u32::from(a) & mask).into())
            }
            IpAddr::V6(a) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                IpAddr::V6((u128::from(a) & mask).into())
            }
        }
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.addr, self.prefix)
    }
}

/// What an allow rule opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ports {
    Any,
    Tcp(Vec<(u16, u16)>),
    Udp(Vec<(u16, u16)>),
}

/// Where an allow rule points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Cidr(Cidr),
    Host(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allow {
    pub target: Target,
    pub ports: Ports,
}

/// An allow rule with its host resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub cidr: Cidr,
    pub ports: Ports,
}

fn is_host_name(raw: &str) -> bool {
    let labels: Vec<&str> = raw.split('.').collect();
    labels.len() >= 2
        && raw.len() <= 253
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && !labels
            .last()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
}

/// Each rule's addresses: a CIDR as it is, a host name as every address it
/// resolves to now (none when it does not resolve).
pub fn resolve_allow(rules: &[Allow], lookup: &dyn Fn(&str) -> Vec<IpAddr>) -> Vec<Opened> {
    let mut out = Vec::new();
    for rule in rules {
        match &rule.target {
            Target::Cidr(cidr) => out.push(Opened {
                cidr: cidr.clone(),
                ports: rule.ports.clone(),
            }),
            Target::Host(host) => {
                for addr in lookup(host) {
                    out.push(Opened {
                        cidr: Cidr::of(addr, if addr.is_ipv4() { 32 } else { 128 }),
                        ports: rule.ports.clone(),
                    });
                }
            }
        }
    }
    out
}

fn lookup_host(host: &str) -> Vec<IpAddr> {
    use std::net::ToSocketAddrs as _;
    let mut addrs: Vec<IpAddr> = (host, 0)
        .to_socket_addrs()
        .map(|found| found.map(|sa| sa.ip()).collect())
        .unwrap_or_default();
    addrs.sort();
    addrs.dedup();
    addrs
}

fn entries(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| c == ';' || c.is_whitespace())
        .map(str::trim)
        .filter(|e| !e.is_empty())
}

/// `[v6]rest` or `v4rest` → (address part, rest after it).
fn split_addr(entry: &str) -> Result<(&str, &str), String> {
    if let Some(inner) = entry.strip_prefix('[') {
        let close = inner
            .find(']')
            .ok_or_else(|| format!("'{entry}': an unclosed '['"))?;
        return Ok((&inner[..close], &inner[close + 1..]));
    }
    Ok(match entry.find(':') {
        Some(at) => (&entry[..at], &entry[at..]),
        None => (entry, ""),
    })
}

fn parse_ports(raw: &str) -> Result<Vec<(u16, u16)>, String> {
    raw.split(',')
        .map(|item| {
            let item = item.trim();
            let (lo, hi) = item.split_once('-').unwrap_or((item, item));
            let port = |p: &str| {
                p.parse::<u16>()
                    .ok()
                    .filter(|p| *p > 0)
                    .ok_or_else(|| format!("'{item}' is not a port (1-65535)"))
            };
            let (lo, hi) = (port(lo)?, port(hi)?);
            if lo > hi {
                return Err(format!("'{item}': the range runs backwards"));
            }
            Ok((lo, hi))
        })
        .collect()
}

/// Parse [`ALLOW_ENV`].
pub fn parse_allow(list: &str) -> Result<Vec<Allow>, String> {
    entries(list)
        .map(|entry| {
            let (addr, rest) = split_addr(entry)?;
            let target = if !entry.starts_with('[') && is_host_name(addr) {
                Target::Host(addr.to_ascii_lowercase())
            } else {
                Target::Cidr(Cidr::parse(addr)?)
            };
            let rest = rest.strip_prefix(':').unwrap_or(rest);
            let ports = match rest.split_once(':') {
                _ if rest == "any" => Ports::Any,
                Some(("tcp", ports)) => Ports::Tcp(parse_ports(ports)?),
                Some(("udp", ports)) => Ports::Udp(parse_ports(ports)?),
                _ if rest.is_empty() => {
                    return Err(format!(
                        "'{entry}' names no ports: add :tcp:<ports>, :udp:<ports> or :any"
                    ))
                }
                _ => {
                    return Err(format!(
                        "'{entry}': expected CIDR:tcp:<ports>, CIDR:udp:<ports> or CIDR:any"
                    ))
                }
            };
            Ok(Allow { target, ports })
        })
        .collect()
}

/// Parse [`DENY_ENV`].
pub fn parse_deny(list: &str) -> Result<Vec<Cidr>, String> {
    entries(list)
        .map(|entry| {
            let (addr, rest) = split_addr(entry)?;
            if !rest.is_empty() {
                return Err(format!("'{entry}': a deny entry is a CIDR only"));
            }
            Cidr::parse(addr)
        })
        .collect()
}

/// Refuse an [`ALLOW_ENV`] or [`DENY_ENV`] that does not parse, at start: a
/// root runtime does not guess what an operator meant to open.
pub fn check_config() -> Result<(), RigError> {
    let allow = rig_core::core::env::var(ALLOW_ENV).unwrap_or_default();
    parse_allow(&allow).map_err(|e| RigError::new(format!("{ALLOW_ENV}: {e}")))?;
    let deny = rig_core::core::env::var(DENY_ENV).unwrap_or_default();
    parse_deny(&deny).map_err(|e| RigError::new(format!("{DENY_ENV}: {e}")))?;
    Ok(())
}

/// The pod's own networks: every interface address's network and the
/// default gateways. A session reaches none of them (the pod network, the
/// node's bridge, whatever the CNI attached), public or not.
fn attached_networks() -> Vec<Cidr> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs fills a list freed with freeifaddrs; each entry's
    // address and netmask point at sockaddrs of the family they name.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) == 0 {
            let mut entry = list;
            while !entry.is_null() {
                let ifa = &*entry;
                if let (Some(addr), Some(mask)) =
                    (sockaddr_ip(ifa.ifa_addr), sockaddr_ip(ifa.ifa_netmask))
                {
                    let prefix = match mask {
                        IpAddr::V4(m) => u32::from(m).count_ones() as u8,
                        IpAddr::V6(m) => u128::from(m).count_ones() as u8,
                    };
                    if !addr.is_loopback() {
                        out.push(Cidr::of(addr, prefix));
                        out.push(Cidr::of(addr, if addr.is_ipv4() { 32 } else { 128 }));
                    }
                }
                entry = ifa.ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    out.extend(default_gateways());
    out.retain(|cidr| match cidr.addr {
        // Link-local and multicast are blocked already; a default route's
        // `::/0` would block everything.
        IpAddr::V6(a) => cidr.prefix > 0 && (u128::from(a) >> 118) != 0x3fa,
        IpAddr::V4(_) => cidr.prefix > 0,
    });
    out.sort_by_key(|c| c.to_string());
    out.dedup();
    out
}

unsafe fn sockaddr_ip(sa: *const libc::sockaddr) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    match i32::from((*sa).sa_family) {
        libc::AF_INET => {
            let sin = &*(sa as *const libc::sockaddr_in);
            Some(IpAddr::V4(u32::from_be(sin.sin_addr.s_addr).into()))
        }
        libc::AF_INET6 => {
            let sin6 = &*(sa as *const libc::sockaddr_in6);
            Some(IpAddr::V6(sin6.sin6_addr.s6_addr.into()))
        }
        _ => None,
    }
}

/// The next hops of the pod's default routes (`/proc/net/route`,
/// `/proc/net/ipv6_route`).
fn default_gateways() -> Vec<Cidr> {
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string("/proc/net/route") {
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 2 && cols[1] == "00000000" {
                if let Ok(gw) = u32::from_str_radix(cols[2], 16) {
                    if gw != 0 {
                        out.push(Cidr::of(IpAddr::V4(u32::from_be(gw).into()), 32));
                    }
                }
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string("/proc/net/ipv6_route") {
        for line in text.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 4 && cols[0] == "0".repeat(32) && cols[1] == "00" {
                if let Ok(gw) = u128::from_str_radix(cols[4], 16) {
                    if gw != 0 {
                        out.push(Cidr::of(IpAddr::V6(gw.into()), 128));
                    }
                }
            }
        }
    }
    out
}

/// The namespace's nft ruleset. `resolv` is `/etc/resolv.conf`, `allow` and
/// `deny` the operator's (validated: [`check_config`]), `attached` the pod's
/// own networks.
pub fn ruleset(resolv: &str, allow: &[Opened], deny: &[Cidr], attached: &[Cidr]) -> String {
    let set = |items: &[String]| format!("{{ {} }}", items.join(", "));
    let fixed = |items: &[&str]| set(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let family = |cidr: &Cidr| if cidr.addr.is_ipv4() { "ip" } else { "ip6" };
    let (dns4, dns6) = resolvers(resolv);
    let mut rules = vec![
        "flush ruleset".to_string(),
        "table inet rig_session {".to_string(),
        "  chain output {".to_string(),
        "    type filter hook output priority filter; policy accept;".to_string(),
        "    oifname \"lo\" accept".to_string(),
        // IPv6 finds its neighbours and router through multicast, which the
        // blocks below drop: without these, no IPv6 packet leaves.
        "    icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-solicit } accept"
            .to_string(),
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
    let ports = |list: &[(u16, u16)]| {
        set(&list
            .iter()
            .map(|(lo, hi)| {
                if lo == hi {
                    lo.to_string()
                } else {
                    format!("{lo}-{hi}")
                }
            })
            .collect::<Vec<_>>())
    };
    for rule in allow {
        let target = format!("    {} daddr {}", family(&rule.cidr), rule.cidr);
        rules.push(match &rule.ports {
            Ports::Any => format!("{target} accept"),
            Ports::Tcp(list) => format!("{target} tcp dport {} accept", ports(list)),
            Ports::Udp(list) => format!("{target} udp dport {} accept", ports(list)),
        });
    }
    for cidr in deny.iter().chain(attached) {
        rules.push(format!("    {} daddr {cidr} reject", family(cidr)));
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
    let allow = parse_allow(&rig_core::core::env::var(ALLOW_ENV).unwrap_or_default())
        .map_err(|e| RigError::new(format!("{ALLOW_ENV}: {e}")))?;
    let deny = parse_deny(&rig_core::core::env::var(DENY_ENV).unwrap_or_default())
        .map_err(|e| RigError::new(format!("{DENY_ENV}: {e}")))?;
    let allow = resolve_allow(&allow, &lookup_host);
    let rules = ruleset(&resolv, &allow, &deny, &attached_networks());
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
        let allow = parse_allow(
            "192.168.8.100/32:tcp:443,22 [2001:db8:1::/48]:udp:5000-5010;10.9.0.0/16:any postgresql.postgresql.svc.cluster.local:tcp:5432 nowhere.invalid:tcp:1",
        )
        .unwrap();
        let allow = resolve_allow(&allow, &|host| match host {
            "postgresql.postgresql.svc.cluster.local" => vec!["10.43.12.7".parse().unwrap()],
            _ => vec![],
        });
        let deny = parse_deny("51.255.95.233;[2001:41d0:1004:25e9::/64]").unwrap();
        let attached = [Cidr::parse("10.42.0.0/24").unwrap()];
        let rules = ruleset(
            "search svc.cluster.local\nnameserver 10.43.0.10\nnameserver fd00::a\n",
            &allow,
            &deny,
            &attached,
        );
        assert!(rules.starts_with("flush ruleset\n"));
        assert!(
            rules.contains("ip daddr { 10.43.0.10 } meta l4proto { tcp, udp } th dport 53 accept")
        );
        assert!(rules.contains("ip6 daddr { fd00::a } meta l4proto"));
        assert!(rules.contains("ip daddr 192.168.8.100/32 tcp dport { 443, 22 } accept"));
        assert!(rules.contains("ip6 daddr 2001:db8:1::/48 udp dport { 5000-5010 } accept"));
        assert!(rules.contains("ip daddr 10.9.0.0/16 accept"));
        assert!(rules.contains("ip daddr 10.43.12.7/32 tcp dport { 5432 } accept"));
        assert!(
            !rules.contains("dport { 1 }"),
            "an unresolved host opens nothing"
        );
        assert!(rules.contains("ip daddr 51.255.95.233/32 reject"));
        assert!(rules.contains("ip6 daddr 2001:41d0:1004:25e9::/64 reject"));
        assert!(rules.contains("ip daddr 10.42.0.0/24 reject"));
        assert!(rules.contains("nd-neighbor-solicit"));
        // The runtime image has no /etc/protocols: nft resolves no protocol
        // names beyond its own keywords.
        assert!(!rules.contains("ipv6-icmp"));
        for blocked in [
            "169.254.0.0/16",
            "10.0.0.0/8",
            "127.0.0.0/8",
            "172.16.0.0/12",
        ] {
            assert!(rules.contains(blocked), "{blocked}");
        }
        // Neighbour discovery, DNS and the operator's allows come before every
        // block, and the node's addresses before the fixed ones.
        let at = |needle: &str| rules.find(needle).unwrap();
        assert!(at("nd-neighbor-solicit") < at("ff00::/8"));
        assert!(at("dport 53") < at("51.255.95.233"));
        assert!(at("192.168.8.100") < at("51.255.95.233"));
        assert!(at("51.255.95.233") < at("10.0.0.0/8"));
        let bare = ruleset("", &[], &[], &[]);
        assert!(!bare.contains("dport 53") && bare.contains("reject"));
    }

    #[test]
    fn the_operator_lists_are_validated_in_full() {
        for bad in [
            "192.168.8.100",
            "192.168.8.100/33:tcp:443",
            "192.168.8.1/24:tcp:443",
            "192.168.8.100/32:tcp:0",
            "192.168.8.100/32:tcp:70000",
            "192.168.8.100/32:tcp:443-80",
            "192.168.8.100/32:icmp:1",
            "bogus:tcp:443",
            "gitlab.example.com",
            "-bad-.example.com:tcp:443",
            "1.2.3.400:tcp:443",
            "[2001:db8::/48:tcp:443",
        ] {
            assert!(parse_allow(bad).is_err(), "{bad}");
        }
        // What deploy.nix sets for production parses.
        assert_eq!(parse_allow("51.255.95.233/32:tcp:80,443;[2001:41d0:1004:25e9::1/128]:tcp:80,443;192.168.8.100/32:tcp:443;postgresql.postgresql.svc.cluster.local:tcp:5432").unwrap().len(), 4);
        assert_eq!(
            parse_deny("51.255.95.233/32;[2001:41d0:1004:25e9::/64]")
                .unwrap()
                .len(),
            2
        );
        assert!(parse_deny("10.0.0.0/8:tcp:443").is_err());
        assert!(parse_deny("10.0.0.1/8").is_err());
        assert_eq!(parse_deny("").unwrap(), vec![]);
        assert_eq!(
            Cidr::of("10.42.0.7".parse().unwrap(), 24).to_string(),
            "10.42.0.0/24"
        );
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
