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
//! [`Link::attach`] connects it to the outside before any session process
//! runs. Both programs it starts run through the helper's `net-exec`: as the
//! session user, joined to the holder's outer user namespace (the one that
//! owns the network namespace), so they hold every capability over the
//! session's network and none over the pod's. Never as real root: a root
//! `pasta` drops to `nobody`, which may not open the namespace.
//!
//! 1. a firewall in the namespace (`nft`), which the session cannot change:
//!    its processes are in the nested user namespace and hold no capability
//!    over the outer one. Outbound traffic may go anywhere public. It may not go to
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

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use rig_core::core::error::RigError;

use crate::session_ns::{Identity, NetRef};

/// Operator destinations a session may reach although they are blocked, by
/// protocol and port: `CIDR:tcp:443,22;CIDR:udp:5353;CIDR:any`, entries split
/// by `;` or whitespace, IPv6 in brackets (`[2001:db8::/48]:tcp:443`), port
/// ranges as `8000-8099`. A host name (`postgresql.postgresql.svc.cluster.local.:tcp:5432`)
/// stands for the addresses it resolves to when a session's firewall loads,
/// looked up as an absolute name (never through the resolver's search
/// list); one that does not resolve opens nothing. A target alone is
/// refused: name the ports, or `any`.
///
/// `SCOPE=TARGET:…` opens the target only for sessions `SCOPE` names: a
/// [`crate::session_origin::OriginKey`] (`[TENANT|]REPO[@digest]`), matched
/// against the registry pulls that installed the session's layer and the
/// tenant that created it, as the secrets allowlist is. A scoped rule opens
/// when the session's services start ([`grant_session_rules`]); a trigger
/// handler's throwaway sandbox gets only the unscoped rules.
pub const ALLOW_ENV: &str = "RIG_SESSION_NET_ALLOW";

/// Host names sessions resolve through public DNS instead of the pod's
/// resolver, comma- or `;`-separated (`gitlab.example.net,registry.example.net`).
/// A cluster's DNS may point a public name at a private ingress that serves
/// other hosts too: the firewall then blocks it (a private address), and a
/// session that names such a host with `curl --resolve` reaches nothing. These
/// names get their public addresses in the session's `/etc/hosts` instead
/// ([`refresh_public_hosts`]). A name that does not resolve publicly is left
/// out, so it resolves through the pod and stays blocked.
pub const PUBLIC_DNS_ENV: &str = "RIG_SESSION_PUBLIC_DNS";

/// The DNS-over-HTTPS endpoint (JSON API) [`PUBLIC_DNS_ENV`] names are
/// resolved with; `https://cloudflare-dns.com/dns-query` by default.
pub const PUBLIC_DNS_RESOLVER_ENV: &str = "RIG_SESSION_PUBLIC_DNS_RESOLVER";

/// Operator destinations no session reaches although they are public: the
/// node's own addresses (kubelet, API server, NodePorts), other cluster
/// ranges. `CIDR;CIDR`, IPv6 in brackets.
pub const DENY_ENV: &str = "RIG_SESSION_NET_DENY";

/// Destinations no session reaches (IPv4).
const BLOCKED_V4: [&str; 15] = [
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
    "203.0.113.0/24",
    "192.88.99.0/24",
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
    /// The session's resolver, stopped with the link.
    _dns: crate::session_dns::Stub,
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
    pub fn attach(
        net: NetRef,
        identity: Option<Identity>,
        session_id: &str,
    ) -> Result<Self, RigError> {
        load_firewall(net, identity, Some(session_id))?;
        let dns = crate::session_dns::Stub::start(net, session_id)
            .map_err(|e| RigError::new(format!("cannot start the session's resolver: {e}")))?;
        let pasta = rig_nix::bin::which_on_path("pasta").ok_or_else(|| {
            RigError::new(
                "pasta (passt) is not installed: a root runtime gives a session a network of its own through it and starts none without",
            )
        })?;
        let helper = crate::session_ns::helper()
            .ok_or_else(|| RigError::new("a root runtime has no sandbox helper"))?;
        // As the root of the session's own user namespace, never the pod's:
        // see the helper's `net-exec`.
        let argv = crate::session_ns::net_exec_argv(&helper, net, identity, false);
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .arg(&pasta)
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
                    return Ok(Self {
                        pasta: child,
                        _dns: dns,
                    });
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
        // The helper starts it as uid 0 of the session's user namespace,
        // which is the session user: it stays that, and never turns `nobody`.
        "--runas",
        "0:0",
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
    let table = |name: &str| {
        std::fs::read_to_string(format!("/proc/{}/net/{name}", net.pid)).unwrap_or_default()
    };
    ipv4_default_route(&table("route")) || ipv6_default_route(&table("ipv6_route"))
}

fn ipv4_default_route(table: &str) -> bool {
    table
        .lines()
        .skip(1)
        .any(|line| line.split_whitespace().nth(1) == Some("00000000"))
}

/// Not the unreachable `::/0` through `lo` that the kernel lists in every
/// namespace, also in one with no connection at all.
fn ipv6_default_route(table: &str) -> bool {
    table.lines().any(|line| {
        line.starts_with("00000000000000000000000000000000 00 ")
            && line.split_whitespace().last() != Some("lo")
    })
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

    /// Whether `addr` is in this network.
    pub fn contains(&self, addr: IpAddr) -> bool {
        addr.is_ipv4() == self.addr.is_ipv4() && Self::of(addr, self.prefix).addr == self.addr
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
    /// The sessions it opens for; `None` is every session.
    pub scope: Option<crate::session_origin::OriginKey>,
}

/// An allow rule with its host resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub cidr: Cidr,
    pub ports: Ports,
    /// The operator wrote this CIDR. A host name's address is not explicit:
    /// it goes after the fixed rejects ([`ruleset`]).
    pub explicit: bool,
}

/// Ranges no host name rule opens, whatever it resolves to: everything
/// blocked except the private ranges a cluster's services live in
/// (`10.0.0.0/8`, `172.16.0.0/12`, `fc00::/7`). So the LAN (`192.168.0.0/16`,
/// where the node's ingress is), loopback, link-local (the metadata service),
/// CGNAT and reserved space stay shut even if a name's DNS points there.
const HOST_NEVER_V4: [&str; 13] = [
    "0.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "192.0.0.0/24",
    "192.0.2.0/24",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "198.51.100.0/24",
    "203.0.113.0/24",
    "192.88.99.0/24",
    "224.0.0.0/4",
    "240.0.0.0/4",
];
const HOST_NEVER_V6: [&str; 7] = [
    "::1/128",
    "::/128",
    "::ffff:0:0/96",
    "64:ff9b::/96",
    "fe80::/10",
    "ff00::/8",
    "2001:db8::/32",
];

fn cidrs(list: &[&str]) -> Vec<Cidr> {
    list.iter().filter_map(|c| Cidr::parse(c).ok()).collect()
}

/// Whether `addr` is in a range no session reaches unless an explicit CIDR
/// rule opens it.
pub fn is_blocked(addr: IpAddr) -> bool {
    cidrs(&BLOCKED_V4)
        .iter()
        .chain(cidrs(&BLOCKED_V6).iter())
        .any(|cidr| cidr.contains(addr))
}

/// A cluster-internal name (`*.cluster.local`): the cluster's DNS answers it
/// from its own records, so it may name a private service address.
pub fn is_cluster_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "cluster.local" || host.ends_with(".cluster.local")
}

/// Whether a host rule for `host` may open `addr`: never a blocked address
/// for a public name, and only a cluster service range for a cluster name.
fn host_may_open(host: &str, addr: IpAddr) -> bool {
    if !is_blocked(addr) {
        return true;
    }
    is_cluster_name(host)
        && !cidrs(&HOST_NEVER_V4)
            .iter()
            .chain(cidrs(&HOST_NEVER_V6).iter())
            .any(|cidr| cidr.contains(addr))
}

/// A DNS name, optionally absolute (`name.`).
fn is_host_name(raw: &str) -> bool {
    let raw = raw.strip_suffix('.').unwrap_or(raw);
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
/// resolves to now (none when it does not resolve) that it may open
/// ([`host_may_open`]): a public name never opens a private address, so a
/// DNS answer cannot point a rule at the LAN or the pod.
pub fn resolve_allow(rules: &[Allow], lookup: &dyn Fn(&str) -> Vec<IpAddr>) -> Vec<Opened> {
    let mut out = Vec::new();
    for rule in rules {
        match &rule.target {
            Target::Cidr(cidr) => out.push(Opened {
                cidr: cidr.clone(),
                ports: rule.ports.clone(),
                explicit: true,
            }),
            Target::Host(host) => {
                for addr in lookup(host) {
                    if !host_may_open(host, addr) {
                        crate::log::runtime_log(format!(
                            "session net: {host} resolved to {addr}, which a host rule may not open"
                        ));
                        continue;
                    }
                    out.push(Opened {
                        cidr: Cidr::of(addr, if addr.is_ipv4() { 32 } else { 128 }),
                        ports: rule.ports.clone(),
                        explicit: false,
                    });
                }
            }
        }
    }
    out
}

/// The host names the allow rules of `session_id`'s firewall name
/// (lowercase, no trailing dot), each with the addresses its rules opened
/// when the firewall last loaded: the session's resolver answers these even
/// when they are cluster names, and only with those addresses
/// ([`crate::session_dns`]).
pub fn allowed_host_names(session_id: &str) -> OpenedHosts {
    opened_hosts()
        .lock()
        .expect("opened hosts")
        .get(session_id)
        .cloned()
        .unwrap_or_default()
}

/// The addresses that rules of `session_id`'s firewall open one by one
/// (`192.168.8.100/32:tcp:443`): the session's resolver may answer a name
/// that points at them although they are private. A wider range does not
/// count, or a session could list the names of a whole network.
pub fn opened_addresses(session_id: &str) -> std::collections::HashSet<IpAddr> {
    opened_single()
        .lock()
        .expect("opened addresses")
        .get(session_id)
        .cloned()
        .unwrap_or_default()
}

/// What [`opened_addresses`] answers for `rules`.
fn single_addresses(rules: &[Allow]) -> std::collections::HashSet<IpAddr> {
    rules
        .iter()
        .filter_map(|rule| match &rule.target {
            Target::Cidr(cidr) if cidr.prefix == if cidr.addr.is_ipv4() { 32 } else { 128 } => {
                Some(cidr.addr)
            }
            _ => None,
        })
        .collect()
}

/// [`opened_addresses`] of each namespace at its last firewall load.
fn opened_single() -> &'static Mutex<HashMap<String, std::collections::HashSet<IpAddr>>> {
    static ADDRS: OnceLock<Mutex<HashMap<String, std::collections::HashSet<IpAddr>>>> =
        OnceLock::new();
    ADDRS.get_or_init(Default::default)
}

/// Each host name of a firewall's rules, with the addresses they opened.
pub type OpenedHosts = HashMap<String, std::collections::HashSet<IpAddr>>;

/// What each namespace's host rules resolved to at its last firewall load.
fn opened_hosts() -> &'static Mutex<HashMap<String, OpenedHosts>> {
    static HOSTS: OnceLock<Mutex<HashMap<String, OpenedHosts>>> = OnceLock::new();
    HOSTS.get_or_init(Default::default)
}

/// Resolve `rules`' host names once, for the firewall and the resolver alike.
fn resolve_hosts(rules: &[Allow]) -> OpenedHosts {
    rules
        .iter()
        .filter_map(|rule| match &rule.target {
            Target::Host(host) => Some(host),
            Target::Cidr(_) => None,
        })
        .map(|host| {
            let addrs = lookup_host(host)
                .into_iter()
                .filter(|addr| host_may_open(host, *addr))
                .collect();
            (host.trim_end_matches('.').to_ascii_lowercase(), addrs)
        })
        .collect()
}

/// `host`'s addresses, looked up as an absolute name: with the pod's
/// `ndots:5` a relative name is tried under every search domain first, and
/// one of those could answer instead.
fn lookup_host(host: &str) -> Vec<IpAddr> {
    use std::net::ToSocketAddrs as _;
    let absolute = format!("{}.", host.trim_end_matches('.'));
    let mut addrs: Vec<IpAddr> = (absolute.as_str(), 0)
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

/// Parse [`ALLOW_ENV`]. `root` refuses scopes a shared runtime cannot
/// honour (bare agent names).
pub fn parse_allow(list: &str, root: bool) -> Result<Vec<Allow>, String> {
    entries(list)
        .map(|entry| {
            let (scope, entry) = match entry.split_once('=') {
                Some((scope, rule)) => (
                    Some(
                        crate::session_origin::OriginKey::parse_scope(scope, root)
                            .map_err(|why| format!("'{scope}': {why}"))?,
                    ),
                    rule,
                ),
                None => (None, entry),
            };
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
            Ok(Allow {
                target,
                ports,
                scope,
            })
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
    parse_allow(&allow, true).map_err(|e| RigError::new(format!("{ALLOW_ENV}: {e}")))?;
    public_dns_names().map_err(|e| RigError::new(format!("{PUBLIC_DNS_ENV}: {e}")))?;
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

/// The namespace's nft ruleset. `allow` and `deny` are the operator's
/// (validated: [`check_config`]), `attached` the pod's own networks. In
/// order: loopback (the session's resolver, [`crate::session_dns`], listens
/// there), IPv6 neighbour discovery, the explicit CIDR allows, the deny list
/// and the pod's networks, the ranges no host name opens
/// ([`HOST_NEVER_V4`]), the host-name allows, and every blocked range. So a
/// host rule can never open the LAN, the pod or the metadata service,
/// whatever its name resolves to. No DNS leaves the namespace: the session
/// asks its resolver, which asks the pod's.
pub fn ruleset(allow: &[Opened], deny: &[Cidr], attached: &[Cidr]) -> String {
    let set = |items: &[String]| format!("{{ {} }}", items.join(", "));
    let fixed = |items: &[&str]| set(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let family = |cidr: &Cidr| if cidr.addr.is_ipv4() { "ip" } else { "ip6" };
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
    let accept = |rule: &Opened| {
        let target = format!("    {} daddr {}", family(&rule.cidr), rule.cidr);
        match &rule.ports {
            Ports::Any => format!("{target} accept"),
            Ports::Tcp(list) => format!("{target} tcp dport {} accept", ports(list)),
            Ports::Udp(list) => format!("{target} udp dport {} accept", ports(list)),
        }
    };
    rules.extend(allow.iter().filter(|rule| rule.explicit).map(accept));
    for cidr in deny.iter().chain(attached) {
        rules.push(format!("    {} daddr {cidr} reject", family(cidr)));
    }
    rules.push(format!("    ip daddr {} reject", fixed(&HOST_NEVER_V4)));
    rules.push(format!("    ip6 daddr {} reject", fixed(&HOST_NEVER_V6)));
    rules.extend(allow.iter().filter(|rule| !rule.explicit).map(accept));
    rules.push(format!("    ip daddr {} reject", fixed(&BLOCKED_V4)));
    rules.push(format!("    ip6 daddr {} reject", fixed(&BLOCKED_V6)));
    rules.extend(["  }".to_string(), "}".to_string(), String::new()]);
    rules.join("\n")
}

/// The `/etc/resolv.conf` sessions get on a root runtime, written on first
/// use. `None` elsewhere: a runtime that is not root shares its network and
/// its resolver.
pub fn session_resolv_file() -> Option<PathBuf> {
    if !enabled() {
        return None;
    }
    let path = crate::session_ns::data_dir()?.join("session-resolv.conf");
    let text = format!(
        "nameserver {}\noptions edns0\n",
        crate::session_dns::STUB_ADDR
    );
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        if let Err(err) = write_world_readable(&path, text.as_bytes()) {
            crate::log::runtime_log(format!(
                "session net: cannot write {}: {err}",
                path.display()
            ));
            return None;
        }
    }
    Some(path)
}

/// The pod's first nameserver, which the sessions' resolvers ask.
pub(crate) fn upstream_resolver() -> Option<SocketAddr> {
    let text = std::fs::read_to_string("/etc/resolv.conf").ok()?;
    let (v4, v6) = resolvers(&text);
    v4.into_iter()
        .chain(v6)
        .find_map(|addr| addr.parse::<IpAddr>().ok())
        .map(|ip| SocketAddr::new(ip, 53))
}

/// [`PUBLIC_DNS_ENV`]'s names, checked, lowercase, without a trailing dot.
fn public_dns_names() -> Result<Vec<String>, String> {
    let list = rig_core::core::env::var(PUBLIC_DNS_ENV).unwrap_or_default();
    list.split([',', ';'])
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            if is_host_name(name) {
                Ok(name.trim_end_matches('.').to_ascii_lowercase())
            } else {
                Err(format!("'{name}' is not a host name"))
            }
        })
        .collect()
}

/// Where the sessions' `/etc/hosts` with public addresses lives.
fn public_hosts_path() -> Option<PathBuf> {
    crate::session_ns::data_dir().map(|dir| dir.join("session-hosts"))
}

/// The `/etc/hosts` sessions get instead of the pod's, when
/// [`PUBLIC_DNS_ENV`] names hosts on a root runtime and it was written.
pub fn public_hosts_file() -> Option<PathBuf> {
    if !enabled() || public_dns_names().map_or(true, |names| names.is_empty()) {
        return None;
    }
    public_hosts_path().filter(|path| path.is_file())
}

/// How long a written hosts file is used before it is resolved again.
const PUBLIC_HOSTS_TTL: Duration = Duration::from_secs(600);

/// Resolve [`PUBLIC_DNS_ENV`]'s names through public DNS and write the
/// sessions' hosts file: the pod's `/etc/hosts` without lines naming them,
/// then one line per public IPv4 address. Called before a session starts;
/// a file younger than [`PUBLIC_HOSTS_TTL`] is kept. A name that does not
/// resolve, or resolves only to addresses sessions may not reach, is left
/// out: it then resolves through the pod and the firewall blocks it.
pub async fn refresh_public_hosts(force: bool) {
    let Some(path) = public_hosts_path() else {
        return;
    };
    let names = match public_dns_names() {
        Ok(names) if enabled() && !names.is_empty() => names,
        _ => return,
    };
    let fresh = std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < PUBLIC_HOSTS_TTL);
    if fresh && !force {
        return;
    }
    let resolver = rig_core::core::env::var(PUBLIC_DNS_RESOLVER_ENV)
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| "https://cloudflare-dns.com/dns-query".to_string());
    let client = match rig_core::core::http::client(Duration::from_secs(5)) {
        Ok(client) => client,
        Err(err) => {
            crate::log::runtime_log(format!("{PUBLIC_DNS_ENV}: {}", err.message));
            return;
        }
    };
    let mut resolved = Vec::new();
    for name in &names {
        match doh_lookup(&client, &resolver, name).await {
            Ok(addrs) if !addrs.is_empty() => resolved.push((name.clone(), addrs)),
            Ok(_) => crate::log::runtime_log(format!(
                "{PUBLIC_DNS_ENV}: {name} has no public IPv4 address; sessions resolve it through the pod"
            )),
            Err(why) => crate::log::runtime_log(format!(
                "{PUBLIC_DNS_ENV}: cannot resolve {name}: {why}; sessions resolve it through the pod"
            )),
        }
    }
    let pod = std::fs::read_to_string("/etc/hosts").unwrap_or_default();
    let text = public_hosts_text(&pod, &resolved);
    if let Err(err) = write_world_readable(&path, text.as_bytes()) {
        crate::log::runtime_log(format!(
            "{PUBLIC_DNS_ENV}: cannot write {}: {err}",
            path.display()
        ));
    }
}

/// The pod's hosts file without lines naming `resolved`'s hosts, then theirs.
pub fn public_hosts_text(pod: &str, resolved: &[(String, Vec<std::net::Ipv4Addr>)]) -> String {
    let named = |line: &str| {
        line.split('#')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .skip(1)
            .any(|host| {
                let host = host.trim_end_matches('.').to_ascii_lowercase();
                resolved.iter().any(|(name, _)| *name == host)
            })
    };
    let mut out: Vec<String> = pod
        .lines()
        .filter(|line| !named(line))
        .map(str::to_string)
        .collect();
    out.push(format!(
        "# {PUBLIC_DNS_ENV}: public addresses, not the pod's DNS"
    ));
    for (name, addrs) in resolved {
        for addr in addrs {
            out.push(format!("{addr} {name}"));
        }
    }
    out.push(String::new());
    out.join("\n")
}

/// Public IPv4 addresses of `name` from a DNS-over-HTTPS JSON endpoint
/// (CNAMEs followed by the resolver). Blocked ranges are dropped.
async fn doh_lookup(
    client: &reqwest::Client,
    resolver: &str,
    name: &str,
) -> Result<Vec<std::net::Ipv4Addr>, String> {
    let response = client
        .get(resolver)
        .query(&[("name", format!("{name}.")), ("type", "A".to_string())])
        .header("accept", "application/dns-json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("{resolver} answered {}", response.status()));
    }
    let body: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
    Ok(doh_addresses(&body))
}

/// The `A` records of a DNS JSON answer that a session may reach.
pub fn doh_addresses(body: &serde_json::Value) -> Vec<std::net::Ipv4Addr> {
    if body.get("Status").and_then(|s| s.as_u64()) != Some(0) {
        return Vec::new();
    }
    let blocked = cidrs(&BLOCKED_V4);
    let mut out: Vec<std::net::Ipv4Addr> = body
        .get("Answer")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter(|record| record.get("type").and_then(|t| t.as_u64()) == Some(1))
        .filter_map(|record| record.get("data")?.as_str()?.parse().ok())
        .filter(|addr: &std::net::Ipv4Addr| {
            !blocked.iter().any(|cidr| cidr.contains(IpAddr::V4(*addr)))
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Write a file that sessions have mounted over one of their own (`/etc/hosts`,
/// `/etc/resolv.conf`, `/etc/passwd`). An existing file is written in place and
/// never replaced: behind a mount, a replaced file is a deleted one, and the
/// kernel refuses to mount that again. In such a session every sandbox that
/// takes `/etc/hosts` along failed, so Nix could download nothing ("bind mount
/// from "/etc/hosts" … failed: No such file or directory").
pub(crate) fn write_world_readable(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    if let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(path) {
        // The new text first, then the rest of a longer old one goes: a reader
        // never sees an empty file.
        file.write_all(bytes)?;
        return file.set_len(bytes.len() as u64);
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&tmp, path)
}

/// Scoped allow rules each session's firewall carries, by session id: set
/// when its services start, read whenever its namespace (re)loads.
fn scoped_rules() -> &'static Mutex<HashMap<String, Vec<Allow>>> {
    static RULES: OnceLock<Mutex<HashMap<String, Vec<Allow>>>> = OnceLock::new();
    RULES.get_or_init(Default::default)
}

/// Open the scoped [`ALLOW_ENV`] rules that name `origin` for `session_id`:
/// now, when its namespace runs, and whenever it starts again. A session
/// whose origin no scope names keeps only the unscoped rules.
pub fn grant_session_rules(
    session_id: &str,
    origin: &crate::session_origin::LayerOrigin,
) -> Result<(), RigError> {
    if !enabled() {
        return Ok(());
    }
    let rules = parse_allow(
        &rig_core::core::env::var(ALLOW_ENV).unwrap_or_default(),
        true,
    )
    .map_err(|e| RigError::new(format!("{ALLOW_ENV}: {e}")))?;
    let scoped: Vec<Allow> = rules
        .into_iter()
        .filter(|rule| {
            rule.scope
                .as_ref()
                .is_some_and(|key| key.matches(origin, true))
        })
        .collect();
    let changed = scoped_rules()
        .lock()
        .expect("scoped rules")
        .insert(session_id.to_string(), scoped.clone())
        .is_none_or(|before| before != scoped);
    if changed {
        if let Some((net, identity)) = crate::session_ns::session_net_owner(session_id) {
            load_firewall(net, identity, Some(session_id))?;
        }
    }
    Ok(())
}

/// Forget `session_id`'s scoped rules (it was deleted).
pub fn forget_session_rules(session_id: &str) {
    scoped_rules()
        .lock()
        .expect("scoped rules")
        .remove(session_id);
    opened_hosts()
        .lock()
        .expect("opened hosts")
        .remove(session_id);
    opened_single()
        .lock()
        .expect("opened addresses")
        .remove(session_id);
}

/// Load (or reload, atomically: `flush ruleset` and the table are one
/// transaction) the namespace's firewall: the unscoped rules, and
/// `session_id`'s scoped ones.
pub(crate) fn load_firewall(
    net: NetRef,
    identity: Option<Identity>,
    session_id: Option<&str>,
) -> Result<(), RigError> {
    use std::io::Write as _;
    let nft = rig_nix::bin::which_on_path("nft").ok_or_else(|| {
        RigError::new(
            "nft (nftables) is not installed: a root runtime firewalls every session's network with it and starts none without",
        )
    })?;
    let helper = crate::session_ns::helper()
        .ok_or_else(|| RigError::new("a root runtime has no sandbox helper"))?;
    let mut allow: Vec<Allow> = parse_allow(
        &rig_core::core::env::var(ALLOW_ENV).unwrap_or_default(),
        true,
    )
    .map_err(|e| RigError::new(format!("{ALLOW_ENV}: {e}")))?
    .into_iter()
    .filter(|rule| rule.scope.is_none())
    .collect();
    if let Some(id) = session_id {
        if let Some(scoped) = scoped_rules().lock().expect("scoped rules").get(id) {
            allow.extend(scoped.iter().cloned());
        }
    }
    let deny = parse_deny(&rig_core::core::env::var(DENY_ENV).unwrap_or_default())
        .map_err(|e| RigError::new(format!("{DENY_ENV}: {e}")))?;
    opened_single().lock().expect("opened addresses").insert(
        session_id.unwrap_or_default().to_string(),
        single_addresses(&allow),
    );
    let hosts = resolve_hosts(&allow);
    let allow = resolve_allow(&allow, &|host| {
        hosts
            .get(&host.trim_end_matches('.').to_ascii_lowercase())
            .map(|addrs| addrs.iter().copied().collect())
            .unwrap_or_default()
    });
    opened_hosts()
        .lock()
        .expect("opened hosts")
        .insert(session_id.unwrap_or_default().to_string(), hosts);
    let rules = ruleset(&allow, &deny, &attached_networks());
    // As the root of the session's user namespace, inside its network: the
    // session's processes, in the nested namespace, hold no capability there.
    let argv = crate::session_ns::net_exec_argv(&helper, net, identity, true);
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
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

/// A TCP listener on `addr` inside `session_id`'s own network, made on a
/// thread of its own that enters the namespace and ends, as [`connect`] does.
/// Answers it with the namespace's inode, or `None` when the session shares
/// the runtime's network (bind in the runtime's then). The listener keeps the
/// namespace alive: drop it once that inode is not the session's any more.
pub fn listen_in(
    session_id: &str,
    addr: SocketAddr,
) -> std::io::Result<Option<(std::net::TcpListener, u64)>> {
    let Some(net) = net_of(Some(session_id))? else {
        return Ok(None);
    };
    let thread = std::thread::Builder::new()
        .name("session-net".into())
        .spawn(move || {
            net.enter()?;
            let listener = std::net::TcpListener::bind(addr)?;
            listener.set_nonblocking(true)?;
            Ok::<_, std::io::Error>(listener)
        })?;
    let listener = thread
        .join()
        .map_err(|_| std::io::Error::other("the session-net thread panicked"))??;
    Ok(Some((listener, net.ino)))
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

    /// As `unshare -rn` and pasta show them (Linux 7.3).
    #[test]
    fn only_a_rule_for_one_address_lets_its_names_be_known() {
        let rules = parse_allow(
            "192.168.8.100/32:tcp:443;10.0.0.0/8:tcp:80;[fd00::1/128]:tcp:443;db.example.net:tcp:5432",
            true,
        )
        .unwrap();
        let known = single_addresses(&rules);
        let expected: std::collections::HashSet<IpAddr> = ["192.168.8.100", "fd00::1"]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect();
        assert_eq!(known, expected);
    }

    #[test]
    fn a_namespace_without_a_connection_has_no_default_route() {
        let empty = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200       lo\n";
        let routed = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 fe800000000000000000000000000001 00000400 00000002 00000000 00000003     tap0\n";
        let near = "fe800000000000000000000000000000 40 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001     tap0\n";
        assert!(!ipv6_default_route(empty));
        assert!(!ipv6_default_route(&format!("{near}{empty}{empty}")));
        assert!(ipv6_default_route(&format!("{near}{routed}{empty}")));

        let head =
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n";
        let near = "tap0\t0000FEA9\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
        let routed = "tap0\t00000000\t0202FEA9\t0003\t0\t0\t0\t00000000\t0\t0\t0\n";
        assert!(!ipv4_default_route(head));
        assert!(!ipv4_default_route(&format!("{head}{near}")));
        assert!(ipv4_default_route(&format!("{head}{routed}{near}")));
    }

    #[test]
    fn the_firewall_blocks_the_pod_and_metadata_and_dns() {
        let allow = parse_allow(
            "192.168.8.100/32:tcp:443,22 [2001:db8:1::/48]:udp:5000-5010;10.9.0.0/16:any postgresql.postgresql.svc.cluster.local:tcp:5432 nowhere.invalid:tcp:1 cache.example.net:tcp:443 sneaky.svc.cluster.local:tcp:80",
            true,
        )
        .unwrap();
        let allow = resolve_allow(&allow, &|host| match host {
            "postgresql.postgresql.svc.cluster.local" => vec!["10.43.12.7".parse().unwrap()],
            // A public name whose DNS points at the LAN ingress, and a
            // cluster name pointing there or at the metadata service.
            "cache.example.net" => vec![
                "192.168.8.100".parse().unwrap(),
                "10.1.2.3".parse().unwrap(),
                "51.255.95.1".parse().unwrap(),
            ],
            "sneaky.svc.cluster.local" => vec![
                "192.168.8.100".parse().unwrap(),
                "169.254.169.254".parse().unwrap(),
            ],
            _ => vec![],
        });
        let deny = parse_deny("51.255.95.233;[2001:41d0:1004:25e9::/64]").unwrap();
        let attached = [Cidr::parse("10.42.0.0/24").unwrap()];
        let rules = ruleset(&allow, &deny, &attached);
        assert!(rules.starts_with("flush ruleset\n"));
        assert!(
            !rules.contains("dport 53"),
            "DNS goes to the session's resolver on loopback, never out"
        );
        assert!(rules.contains("ip daddr 192.168.8.100/32 tcp dport { 443, 22 } accept"));
        assert!(rules.contains("ip6 daddr 2001:db8:1::/48 udp dport { 5000-5010 } accept"));
        assert!(rules.contains("ip daddr 10.9.0.0/16 accept"));
        assert!(rules.contains("ip daddr 10.43.12.7/32 tcp dport { 5432 } accept"));
        assert!(rules.contains("ip daddr 51.255.95.1/32 tcp dport { 443 } accept"));
        assert!(
            !rules.contains("dport { 1 }"),
            "an unresolved host opens nothing"
        );
        for refused in [
            "192.168.8.100/32 tcp dport { 443 }",
            "10.1.2.3",
            "169.254.169.254",
            "dport { 80 }",
        ] {
            assert!(!rules.contains(refused), "a host rule opened {refused}");
        }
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
        // Neighbour discovery and the explicit CIDRs come before every block;
        // the deny list, the pod's networks and the LAN before any host
        // rule; host rules before the remaining private ranges.
        let at = |needle: &str| rules.find(needle).unwrap();
        assert!(at("nd-neighbor-solicit") < at("ff00::/8"));
        assert!(at("192.168.8.100") < at("51.255.95.233"));
        assert!(at("51.255.95.233/32 reject") < at("192.168.0.0/16"));
        assert!(at("10.42.0.0/24") < at("10.43.12.7"));
        assert!(at("192.168.0.0/16") < at("10.43.12.7"));
        assert!(at("169.254.0.0/16") < at("10.43.12.7"));
        assert!(at("10.43.12.7") < at("10.0.0.0/8"));
        let bare = ruleset(&[], &[], &[]);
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
            assert!(parse_allow(bad, true).is_err(), "{bad}");
        }
        for bad in [
            "echo=10.0.0.1/32:tcp:1",
            "operator|repo.slopkit.dev/agency-x/../y=10.0.0.1/32:tcp:1",
            "nobody|repo.slopkit.dev/x=10.0.0.1/32:tcp:1",
            "operator|repo.slopkit.dev/x=",
        ] {
            assert!(parse_allow(bad, true).is_err(), "{bad}");
        }
        // What deploy.nix sets for production parses (`nix-instantiate --eval
        // -E '(import ./deploy.nix { variables = {}; }).app.env.RIG_SESSION_NET_ALLOW'`).
        let production = "operator|repo.slopkit.dev/agency-*=51.255.95.233/32:tcp:80,443;label:agency|repo.slopkit.dev/agency-*=51.255.95.233/32:tcp:80,443;operator|repo.slopkit.dev/agency-*=[2001:41d0:1004:25e9::1/128]:tcp:80,443;label:agency|repo.slopkit.dev/agency-*=[2001:41d0:1004:25e9::1/128]:tcp:80,443;operator|repo.slopkit.dev/agency-developer=postgresql.postgresql.svc.cluster.local.:tcp:5432;label:agency|repo.slopkit.dev/agency-developer=postgresql.postgresql.svc.cluster.local.:tcp:5432";
        let rules = parse_allow(production, true).unwrap();
        assert_eq!(rules.len(), 6);
        assert!(rules.iter().all(|rule| rule.scope.is_some()));
        assert_eq!(
            rules[5].target,
            Target::Host("postgresql.postgresql.svc.cluster.local.".into())
        );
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
    fn a_scoped_rule_opens_only_for_the_sessions_it_names() {
        use crate::session_origin::LayerOrigin;
        use rig_core::registry::local_images::PulledFrom;
        let rules = parse_allow(
            "label:agency|repo.slopkit.dev/agency-developer=db.cluster.local.:tcp:5432;repo.slopkit.dev/agency-*=51.255.95.233/32:tcp:443;1.2.3.4/32:tcp:22",
            true,
        )
        .unwrap();
        let origin = |repo: &str, tenants: &[&str]| LayerOrigin {
            pulls: vec![PulledFrom {
                repository: repo.into(),
                digests: vec![],
            }],
            agent: None,
            tenants: tenants.iter().map(|t| t.to_string()).collect(),
        };
        let opened = |origin: &LayerOrigin| {
            rules
                .iter()
                .filter(|rule| rule.scope.as_ref().is_some_and(|k| k.matches(origin, true)))
                .count()
        };
        assert_eq!(
            opened(&origin(
                "repo.slopkit.dev/agency-developer",
                &["label:agency"]
            )),
            2
        );
        // Another tenant on the same image: the image rule, not the tenant's.
        assert_eq!(
            opened(&origin("repo.slopkit.dev/agency-developer", &["jwt:b"])),
            1
        );
        assert_eq!(
            opened(&origin("repo.slopkit.dev/slack-agent", &["operator"])),
            0
        );
        assert!(rules[2].scope.is_none());
    }

    #[test]
    fn a_host_name_may_be_absolute() {
        assert!(is_host_name("postgresql.postgresql.svc.cluster.local."));
        assert!(is_host_name("gitlab.example.net"));
        assert!(!is_host_name("gitlab..example.net"));
        assert!(!is_host_name("."));
    }

    #[test]
    fn public_names_replace_the_pods_entries() {
        let body = serde_json::json!({
            "Status": 0,
            "Answer": [
                {"name": "registry.example.net", "type": 5, "data": "fly.example.net."},
                {"name": "fly.example.net", "type": 1, "data": "104.21.32.1"},
                {"name": "fly.example.net", "type": 1, "data": "192.168.8.100"},
                {"name": "fly.example.net", "type": 1, "data": "104.21.16.1"}
            ]
        });
        let addrs = doh_addresses(&body);
        // A private answer is dropped: sessions could not reach it anyway.
        assert_eq!(
            addrs,
            [
                "104.21.16.1".parse::<std::net::Ipv4Addr>().unwrap(),
                "104.21.32.1".parse().unwrap()
            ]
        );
        assert!(doh_addresses(&serde_json::json!({"Status": 3})).is_empty());
        let text = public_hosts_text(
            "127.0.0.1 localhost\n192.168.8.100 registry.example.net other.example.net\n",
            &[("registry.example.net".into(), addrs)],
        );
        assert!(text.contains("127.0.0.1 localhost"));
        assert!(!text.contains("192.168.8.100"));
        assert!(text.contains("104.21.32.1 registry.example.net"));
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
            "--runas 0:0",
        ] {
            assert!(args.contains(flag), "{flag}: {args}");
        }
        // Only the network: the helper already put it in the session's user
        // namespace, whose `/proc` link would be the nested one.
        assert!(!args.contains("--userns"), "{args}");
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

    #[test]
    fn a_file_sessions_have_mounted_is_never_replaced() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-hosts");
        write_world_readable(&path, b"192.0.2.1 a\n192.0.2.2 b\n").unwrap();
        let first = std::fs::metadata(&path).unwrap();
        assert_eq!(first.permissions().mode() & 0o777, 0o644);
        write_world_readable(&path, b"192.0.2.3 a\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"192.0.2.3 a\n");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), first.ino());
    }
}
