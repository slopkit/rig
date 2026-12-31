//! The resolver a session's network namespace gets on a root runtime.
//!
//! The pod's resolver (the cluster's CoreDNS) answers every
//! `*.cluster.local` name, so a session that could ask it would list the
//! cluster's services and their addresses, and a public name with split DNS
//! would tell it the LAN's. Each session asks this stub instead: a UDP and a
//! TCP socket on [`STUB_ADDR`]`:53` inside its namespace (made by a thread
//! that enters the namespace, then served from the runtime's own network),
//! which `/etc/resolv.conf` names ([`crate::session_net::session_resolv_file`]).
//! It forwards to the pod's resolver, except:
//!
//! - a cluster or other internal name (`*.cluster.local`, `*.local`,
//!   `*.internal`, `*.svc`, a single label) and any reverse lookup
//!   (`*.arpa`) gets `NXDOMAIN`, unless an allow rule of the session names
//!   it (`postgresql.postgresql.svc.cluster.local.`);
//! - an answer that holds a blocked address
//!   ([`crate::session_net::is_blocked`]: private, loopback, link-local…)
//!   for a name no allow rule names gets `NXDOMAIN` too, unless rules of the
//!   session open each such address by itself (`192.168.8.100/32:tcp:443`):
//!   the operator let the session go there, so it may learn that a name
//!   points there.
//!
//! The firewall lets no DNS out of the namespace, so this is the only
//! resolver a session reaches.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::session_ns::NetRef;

/// Where the stub listens inside each session's namespace.
pub const STUB_ADDR: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 53);

/// Queries (UDP) and connections (TCP) one session's stub serves at once.
const MAX_IN_FLIGHT: usize = 32;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);

/// A running stub; dropping it stops it within half a second.
pub struct Stub {
    stop: Arc<AtomicBool>,
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Stub {
    /// Bring up the namespace's loopback and serve `session_id`'s resolver
    /// on it.
    pub fn start(net: NetRef, session_id: &str) -> std::io::Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("session-dns-bind".into())
            .spawn(move || {
                let result = net.enter().and_then(|()| {
                    loopback_up()?;
                    let udp = UdpSocket::bind((STUB_ADDR, 53))?;
                    let tcp = TcpListener::bind((STUB_ADDR, 53))?;
                    Ok((udp, tcp))
                });
                let _ = tx.send(result);
            })?;
        let (udp, tcp) = rx
            .recv()
            .map_err(|_| std::io::Error::other("the session-dns thread ended"))??;
        let stop = Arc::new(AtomicBool::new(false));
        let policy = Arc::new(Policy {
            session_id: session_id.to_string(),
        });
        udp.set_read_timeout(Some(Duration::from_millis(500)))?;
        tcp.set_nonblocking(true)?;
        {
            let (stop, policy) = (stop.clone(), policy.clone());
            std::thread::Builder::new()
                .name("session-dns-udp".into())
                .spawn(move || serve_udp(udp, &stop, policy))?;
        }
        {
            let (stop, policy) = (stop.clone(), policy.clone());
            std::thread::Builder::new()
                .name("session-dns-tcp".into())
                .spawn(move || serve_tcp(tcp, &stop, policy))?;
        }
        Ok(Self { stop })
    }
}

struct Policy {
    session_id: String,
}

impl Policy {
    fn allowed(&self) -> HashMap<String, HashSet<IpAddr>> {
        crate::session_net::allowed_host_names(&self.session_id)
    }

    fn opened(&self) -> HashSet<IpAddr> {
        crate::session_net::opened_addresses(&self.session_id)
    }
}

/// `ioctl(SIOCSIFFLAGS)` `lo` up in the calling thread's namespace.
fn loopback_up() -> std::io::Result<()> {
    // SAFETY: a plain socket for the ioctl, closed below.
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned `fd`.
    let sock = unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) };
    // SAFETY: ifreq is plain data; zeroed is a valid value.
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    for (dst, src) in req.ifr_name.iter_mut().zip(b"lo\0") {
        *dst = *src as libc::c_char;
    }
    // SAFETY: SIOCGIFFLAGS fills the flags of the named interface.
    if unsafe { libc::ioctl(sock.as_raw_fd(), libc::SIOCGIFFLAGS as _, &mut req) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the union member the previous call set.
    unsafe {
        req.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
    }
    // SAFETY: SIOCSIFFLAGS with the flags just read plus IFF_UP.
    if unsafe { libc::ioctl(sock.as_raw_fd(), libc::SIOCSIFFLAGS as _, &req) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn serve_udp(sock: UdpSocket, stop: &AtomicBool, policy: Arc<Policy>) {
    let sock = Arc::new(sock);
    let busy = Arc::new(AtomicUsize::new(0));
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        let (len, peer) = match sock.recv_from(&mut buf) {
            Ok(got) => got,
            Err(_) => continue,
        };
        if busy.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            busy.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let query = buf[..len].to_vec();
        let (sock, done, policy) = (sock.clone(), busy.clone(), policy.clone());
        let spawned = std::thread::Builder::new()
            .name("session-dns-q".into())
            .spawn(move || {
                if let Some(reply) = answer(&query, &policy, forward_udp) {
                    let _ = sock.send_to(&reply, peer);
                }
                done.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            busy.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn serve_tcp(listener: TcpListener, stop: &AtomicBool, policy: Arc<Policy>) {
    let busy = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::SeqCst) {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if busy.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            busy.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (done, policy) = (busy.clone(), policy.clone());
        let spawned = std::thread::Builder::new()
            .name("session-dns-c".into())
            .spawn(move || {
                let _ = serve_tcp_conn(stream, &policy);
                done.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            busy.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn serve_tcp_conn(mut stream: TcpStream, policy: &Policy) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    loop {
        let query = read_framed(&mut stream)?;
        let Some(reply) = answer(&query, policy, forward_tcp) else {
            return Ok(());
        };
        write_framed(&mut stream, &reply)?;
    }
}

fn read_framed(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 2];
    stream.read_exact(&mut len)?;
    let mut msg = vec![0u8; u16::from_be_bytes(len) as usize];
    stream.read_exact(&mut msg)?;
    Ok(msg)
}

fn write_framed(stream: &mut TcpStream, msg: &[u8]) -> std::io::Result<()> {
    let len = u16::try_from(msg.len()).map_err(|_| std::io::Error::other("too long"))?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(msg)
}

fn forward_udp(query: &[u8]) -> Option<Vec<u8>> {
    let upstream = crate::session_net::upstream_resolver()?;
    let bind: SocketAddr = if upstream.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let sock = UdpSocket::bind(bind).ok()?;
    sock.set_read_timeout(Some(UPSTREAM_TIMEOUT)).ok()?;
    sock.connect(upstream).ok()?;
    sock.send(query).ok()?;
    let mut buf = vec![0u8; 65535];
    loop {
        let len = sock.recv(&mut buf).ok()?;
        if len >= 2 && buf[..2] == query[..2] {
            buf.truncate(len);
            return Some(buf);
        }
    }
}

fn forward_tcp(query: &[u8]) -> Option<Vec<u8>> {
    let upstream = crate::session_net::upstream_resolver()?;
    let mut stream = TcpStream::connect_timeout(&upstream, UPSTREAM_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(UPSTREAM_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(UPSTREAM_TIMEOUT)).ok()?;
    write_framed(&mut stream, query).ok()?;
    read_framed(&mut stream).ok()
}

/// What the stub answers `query`; `None` drops it (not a query it can
/// parse, or the pod's resolver did not answer).
fn answer(query: &[u8], policy: &Policy, forward: fn(&[u8]) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let question = parse_question(query)?;
    let allowed = policy.allowed();
    decide(query, &question, &allowed, &policy.opened(), forward)
}

/// [`answer`] with the allowed names and the addresses opened one by one.
fn decide(
    query: &[u8],
    question: &Question,
    allowed: &HashMap<String, HashSet<IpAddr>>,
    opened: &HashSet<IpAddr>,
    forward: impl Fn(&[u8]) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    const NXDOMAIN: u8 = 3;
    if let Some(opened) = allowed.get(&question.name) {
        // A name an allow rule names may resolve to what that rule opened,
        // and nothing else: the resolver never tells the session an address
        // its firewall did not open for the name.
        let reply = forward(query)?;
        return match answer_addresses(&reply) {
            Some(addrs) if addrs.iter().all(|addr| opened.contains(addr)) => Some(reply),
            _ => Some(refusal(query, question, NXDOMAIN)),
        };
    }
    if is_internal_name(&question.name) {
        return Some(refusal(query, question, NXDOMAIN));
    }
    let reply = forward(query)?;
    match answer_addresses(&reply) {
        Some(addrs)
            if addrs
                .iter()
                .all(|addr| opened.contains(addr) || !crate::session_net::is_blocked(*addr)) =>
        {
            Some(reply)
        }
        // A private answer, or one the stub cannot read through.
        _ => Some(refusal(query, question, NXDOMAIN)),
    }
}

/// Names the pod's resolver answers from the cluster or the LAN, never the
/// public DNS.
fn is_internal_name(name: &str) -> bool {
    !name.contains('.')
        || [
            "local",
            "internal",
            "svc",
            "arpa",
            "localhost",
            "lan",
            "home.arpa",
        ]
        .iter()
        .any(|tld| name == *tld || name.ends_with(&format!(".{tld}")))
}

#[derive(Debug, PartialEq, Eq)]
struct Question {
    /// Lowercase, dot-separated, no trailing dot.
    name: String,
    /// Where the question section ends.
    end: usize,
}

/// The first question of a query: one, with an uncompressed name.
fn parse_question(msg: &[u8]) -> Option<Question> {
    if msg.len() < 12 || msg[2] & 0x80 != 0 {
        return None;
    }
    if u16::from_be_bytes([msg[4], msg[5]]) != 1 {
        return None;
    }
    let mut at = 12;
    let mut labels = Vec::new();
    loop {
        let len = *msg.get(at)? as usize;
        at += 1;
        if len == 0 {
            break;
        }
        if len > 63 {
            return None;
        }
        let label = msg.get(at..at + len)?;
        labels.push(String::from_utf8_lossy(label).to_ascii_lowercase());
        at += len;
    }
    let end = at + 4;
    if end > msg.len() {
        return None;
    }
    Some(Question {
        name: labels.join("."),
        end,
    })
}

/// Skip a possibly compressed name at `at`; where it ends.
fn skip_name(msg: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *msg.get(at)?;
        if len & 0xC0 == 0xC0 {
            msg.get(at + 1)?;
            return Some(at + 2);
        }
        if len & 0xC0 != 0 {
            return None;
        }
        at += 1;
        if len == 0 {
            return Some(at);
        }
        at += len as usize;
    }
}

/// Every A and AAAA address in a reply's answer, authority and additional
/// sections; `None` when it does not parse.
fn answer_addresses(msg: &[u8]) -> Option<Vec<IpAddr>> {
    if msg.len() < 12 {
        return None;
    }
    let count = |i: usize| u16::from_be_bytes([msg[i], msg[i + 1]]) as usize;
    let (qd, records) = (count(4), count(6) + count(8) + count(10));
    let mut at = 12;
    for _ in 0..qd {
        at = skip_name(msg, at)? + 4;
    }
    let mut out = Vec::new();
    for _ in 0..records {
        at = skip_name(msg, at)?;
        let head = msg.get(at..at + 10)?;
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let len = u16::from_be_bytes([head[8], head[9]]) as usize;
        at += 10;
        let data = msg.get(at..at + len)?;
        match (kind, len) {
            (1, 4) => out.push(IpAddr::from(<[u8; 4]>::try_from(data).ok()?)),
            (28, 16) => out.push(IpAddr::from(<[u8; 16]>::try_from(data).ok()?)),
            _ => {}
        }
        at += len;
    }
    Some(out)
}

/// A reply to `query` with `rcode`, its question and nothing else.
fn refusal(query: &[u8], question: &Question, rcode: u8) -> Vec<u8> {
    let mut out = query[..question.end].to_vec();
    out[2] = 0x80 | (query[2] & 0x01); // QR, keep RD
    out[3] = 0x80 | (rcode & 0x0F); // RA
    out[6..12].fill(0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(name: &str) -> Vec<u8> {
        let mut msg = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            msg.push(label.len() as u8);
            msg.extend_from_slice(label.as_bytes());
        }
        msg.extend_from_slice(&[0, 0, 1, 0, 1]);
        msg
    }

    fn reply_with(query: &[u8], addr: [u8; 4]) -> Vec<u8> {
        let mut msg = query.to_vec();
        msg[2] = 0x81;
        msg[3] = 0x80;
        msg[7] = 1;
        msg.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        msg.extend_from_slice(&addr);
        msg
    }

    fn rcode(msg: &[u8]) -> u8 {
        msg[3] & 0x0F
    }

    fn run(name: &str, upstream: [u8; 4], allowed: &[(&str, [u8; 4])]) -> (Vec<u8>, bool) {
        run_opened(name, upstream, allowed, &[])
    }

    fn run_opened(
        name: &str,
        upstream: [u8; 4],
        allowed: &[(&str, [u8; 4])],
        opened: &[[u8; 4]],
    ) -> (Vec<u8>, bool) {
        let opened = opened.iter().map(|addr| IpAddr::from(*addr)).collect();
        let q = query(name);
        let question = parse_question(&q).unwrap();
        let allowed: HashMap<String, HashSet<IpAddr>> = allowed
            .iter()
            .map(|(name, addr)| {
                (
                    name.to_string(),
                    [IpAddr::from(*addr)].into_iter().collect(),
                )
            })
            .collect();
        let asked = std::cell::Cell::new(false);
        let reply = decide(&q, &question, &allowed, &opened, |q| {
            asked.set(true);
            Some(reply_with(q, upstream))
        })
        .unwrap();
        (reply, asked.get())
    }

    #[test]
    fn a_cluster_name_is_not_answered_or_forwarded() {
        let (reply, asked) = run("kubernetes.default.svc.cluster.local", [10, 43, 0, 1], &[]);
        assert_eq!(rcode(&reply), 3);
        assert!(!asked, "the pod's resolver is never asked");
        assert_eq!(&reply[..2], &[0x12, 0x34]);
        let (reply, _) = run("1.0.43.10.in-addr.arpa", [10, 43, 0, 1], &[]);
        assert_eq!(rcode(&reply), 3);
        let (reply, asked) = run("redis", [10, 43, 0, 1], &[]);
        assert!(rcode(&reply) == 3 && !asked);
    }

    #[test]
    fn a_name_an_allow_rule_names_resolves_even_in_the_cluster() {
        let (reply, asked) = run(
            "postgresql.postgresql.svc.cluster.local",
            [10, 43, 12, 7],
            &[("postgresql.postgresql.svc.cluster.local", [10, 43, 12, 7])],
        );
        assert!(asked);
        assert_eq!(rcode(&reply), 0);
        assert_eq!(
            answer_addresses(&reply).unwrap(),
            vec![IpAddr::from([10, 43, 12, 7])]
        );
    }

    #[test]
    fn an_allowed_name_answers_only_what_its_rule_opened() {
        let (reply, asked) = run(
            "postgresql.postgresql.svc.cluster.local",
            [10, 43, 99, 1],
            &[("postgresql.postgresql.svc.cluster.local", [10, 43, 12, 7])],
        );
        assert!(asked);
        assert_eq!(rcode(&reply), 3);
    }

    #[test]
    fn a_public_name_with_a_private_answer_is_refused() {
        let (reply, _) = run("gitlab.example.net", [192, 168, 8, 100], &[]);
        assert_eq!(rcode(&reply), 3);
        assert!(answer_addresses(&reply).unwrap().is_empty());
        let (reply, _) = run("example.com", [93, 184, 215, 14], &[]);
        assert_eq!(rcode(&reply), 0);
    }

    #[test]
    fn a_name_may_point_at_an_address_a_rule_opened() {
        let omega = [192, 168, 8, 100];
        let (reply, _) = run_opened("cache.example.net", omega, &[], &[omega]);
        assert_eq!(rcode(&reply), 0);
        assert_eq!(answer_addresses(&reply).unwrap(), vec![IpAddr::from(omega)]);
        // Its neighbour stays unknown, and so does every internal name.
        let (reply, _) = run_opened("nas.example.net", [192, 168, 8, 101], &[], &[omega]);
        assert_eq!(rcode(&reply), 3);
        let (reply, asked) = run_opened("cache.svc.cluster.local", omega, &[], &[omega]);
        assert!(rcode(&reply) == 3 && !asked);
    }

    #[test]
    fn a_malformed_message_is_dropped() {
        assert!(parse_question(&[0; 5]).is_none());
        let mut q = query("example.com");
        q[2] |= 0x80; // a response, not a query
        assert!(parse_question(&q).is_none());
        assert!(answer_addresses(&[0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0xC0]).is_none());
    }
}
