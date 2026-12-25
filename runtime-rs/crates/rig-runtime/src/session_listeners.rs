//! Whether a loopback port is served by one session's processes.
//!
//! Sessions share the pod's network namespace, so every session's servers
//! listen on the same loopback. An SSH forward into a session may reach only
//! the ports that session listens on: the listening sockets for the
//! destination (`/proc/net/tcp` and `tcp6` LISTEN rows) must each be held by a
//! process of the session.
//!
//! A process belongs to a session when its `/home/agent` is that session's
//! home bind (`/proc/<pid>/mountinfo`). bwrap sets that up and the sandboxed
//! process cannot change it for another session's home, which it never sees.
//! The process tree is no guide: a server started with `nohup … &` from an
//! exec channel outlives its shell and is reparented away from it.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use rig_runtime_core::bwrap::GUEST_HOME;

const TCP_LISTEN: &str = "0A";

/// Whether every socket listening for `dest:port` is held by a process whose
/// home is `home_dir` (a session's `fs.home_dir`). No listener is `false`.
pub(crate) fn session_serves(home_dir: &str, dest: IpAddr, port: u16) -> bool {
    session_serves_in(Path::new("/proc"), home_dir, dest, port)
}

pub(crate) fn session_serves_in(proc: &Path, home_dir: &str, dest: IpAddr, port: u16) -> bool {
    let Some(tail) = home_tail(home_dir) else {
        return false;
    };
    let mut wanted: HashSet<u64> = HashSet::new();
    for (table, v6) in [("net/tcp", false), ("net/tcp6", true)] {
        if let Ok(text) = std::fs::read_to_string(proc.join(table)) {
            wanted.extend(listening_inodes(&text, v6, dest, port));
        }
    }
    if wanted.is_empty() {
        return false;
    }
    let holders = socket_holders(proc, &wanted);
    wanted.iter().all(|inode| {
        holders.get(inode).is_some_and(|pids| {
            pids.iter()
                .any(|pid| in_session(&proc.join(pid.to_string()).join("mountinfo"), &tail))
        })
    })
}

/// `sessions/<id>/home`, the part of a home's path every mount of it ends
/// with, whatever filesystem prefix the mount table shows.
fn home_tail(home_dir: &str) -> Option<String> {
    let parts: Vec<&str> = home_dir.trim_end_matches('/').rsplitn(4, '/').collect();
    match parts.as_slice() {
        [home, id, sessions, _] if !id.is_empty() && !home.is_empty() && !sessions.is_empty() => {
            Some(format!("/{sessions}/{id}/{home}"))
        }
        _ => None,
    }
}

/// Socket inodes of the LISTEN rows in one `/proc/net/tcp{,6}` table that
/// accept a connection to `dest:port`: bound to `dest` itself or to the
/// wildcard of its family (`::` also takes IPv4 unless the socket is
/// v6-only, which the table does not show, so it counts).
fn listening_inodes(table: &str, v6: bool, dest: IpAddr, port: u16) -> Vec<u64> {
    let mut out = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 || fields[3] != TCP_LISTEN {
            continue;
        }
        let Some((addr, row_port)) = fields[1].split_once(':') else {
            continue;
        };
        if u16::from_str_radix(row_port, 16).ok() != Some(port) {
            continue;
        }
        let Some(local) = (if v6 { parse_v6(addr) } else { parse_v4(addr) }) else {
            continue;
        };
        if accepts(local, dest) {
            if let Ok(inode) = fields[9].parse::<u64>() {
                if inode != 0 {
                    out.push(inode);
                }
            }
        }
    }
    out
}

fn accepts(local: IpAddr, dest: IpAddr) -> bool {
    let dest = dest.to_canonical();
    match local {
        IpAddr::V4(local) => local.is_unspecified() || IpAddr::V4(local) == dest,
        IpAddr::V6(local) => {
            local.is_unspecified() || IpAddr::V6(local) == dest || local.to_canonical() == dest
        }
    }
}

/// The kernel prints each 32-bit word in host byte order.
fn parse_v4(hex: &str) -> Option<IpAddr> {
    let word = u32::from_str_radix(hex, 16).ok()?;
    Some(IpAddr::V4(Ipv4Addr::from(word.to_ne_bytes())))
}

fn parse_v6(hex: &str) -> Option<IpAddr> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for (index, chunk) in bytes.chunks_mut(4).enumerate() {
        let word = u32::from_str_radix(&hex[index * 8..index * 8 + 8], 16).ok()?;
        chunk.copy_from_slice(&word.to_ne_bytes());
    }
    Some(IpAddr::V6(Ipv6Addr::from(bytes)))
}

/// For each socket inode in `wanted`, the pids holding a descriptor on it.
fn socket_holders(proc: &Path, wanted: &HashSet<u64>) -> HashMap<u64, Vec<u32>> {
    let mut holders: HashMap<u64, Vec<u32>> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(proc) else {
        return holders;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let Some(inode) = target
                .to_str()
                .and_then(|text| text.strip_prefix("socket:["))
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|inode| inode.parse::<u64>().ok())
            else {
                continue;
            };
            if wanted.contains(&inode) {
                let pids = holders.entry(inode).or_default();
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
    }
    holders
}

/// Whether the mount table at `mountinfo` binds a session home ending in
/// `tail` at `/home/agent`.
fn in_session(mountinfo: &Path, tail: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(mountinfo) else {
        return false;
    };
    text.lines().any(|line| {
        let mut fields = line.split(' ');
        let (Some(root), Some(point)) = (fields.nth(3), fields.next()) else {
            return false;
        };
        unescape(point) == GUEST_HOME && unescape(root).ends_with(tail)
    })
}

/// Undo the octal escapes the mount table uses for space, tab, newline and
/// backslash.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let code = bytes
            .get(index + 1..index + 4)
            .filter(|_| bytes[index] == b'\\')
            .filter(|digits| digits.iter().all(|digit| (b'0'..=b'7').contains(digit)))
            .map(|digits| {
                digits
                    .iter()
                    .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'))
            })
            .and_then(|value| u8::try_from(value).ok());
        match code {
            Some(value) => {
                out.push(value);
                index += 4;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake `/proc`: the two tables and, per pid, its sockets and the
    /// home its `/home/agent` binds.
    struct FakeProc {
        dir: tempfile::TempDir,
    }

    impl FakeProc {
        fn new(tcp: &[&str], tcp6: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("net")).unwrap();
            let header = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
            for (name, rows) in [("net/tcp", tcp), ("net/tcp6", tcp6)] {
                let mut text = header.to_string();
                for row in rows {
                    text.push_str(row);
                    text.push('\n');
                }
                std::fs::write(dir.path().join(name), text).unwrap();
            }
            Self { dir }
        }

        fn process(&self, pid: u32, home: &str, sockets: &[u64]) {
            let root = self.dir.path().join(pid.to_string());
            std::fs::create_dir_all(root.join("fd")).unwrap();
            for (fd, inode) in sockets.iter().enumerate() {
                std::os::unix::fs::symlink(
                    format!("socket:[{inode}]"),
                    root.join("fd").join((fd + 3).to_string()),
                )
                .unwrap();
            }
            std::os::unix::fs::symlink("/dev/null", root.join("fd/0")).unwrap();
            let escaped = home.replace(' ', "\\040");
            std::fs::write(
                root.join("mountinfo"),
                format!(
                    "1958 1957 0:97 / /home rw,nosuid - tmpfs tmpfs rw\n\
                     1959 1958 0:38 /@{escaped} /home/agent rw,noatime master:1 - btrfs /dev/dm-0 rw\n"
                ),
            )
            .unwrap();
        }

        fn serves(&self, home: &str, dest: &str, port: u16) -> bool {
            session_serves_in(self.dir.path(), home, dest.parse().unwrap(), port)
        }
    }

    /// A LISTEN row (`0A`) for `addr` (the table's hex) and `port`.
    fn row(addr: &str, port: u16, inode: u64) -> String {
        format!(
            "   0: {addr}:{port:04X} 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 {inode} 1 0000000000000000 100 0 0 10 0"
        )
    }

    const A: &str = "/data/sessions/aaaa/home";
    const B: &str = "/data/sessions/bbbb/home";

    #[cfg(target_endian = "little")]
    const LOOPBACK_V4: &str = "0100007F";
    #[cfg(target_endian = "little")]
    const ANY_V6: &str = "00000000000000000000000000000000";
    #[cfg(target_endian = "little")]
    const LOOPBACK_V6: &str = "00000000000000000000000001000000";

    #[cfg(target_endian = "little")]
    #[test]
    fn a_port_the_addressed_session_listens_on_is_served() {
        let proc = FakeProc::new(&[&row(LOOPBACK_V4, 3773, 11)], &[]);
        proc.process(100, A, &[11]);
        assert!(proc.serves(A, "127.0.0.1", 3773));
        assert!(!proc.serves(A, "127.0.0.1", 3774), "nobody listens there");
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn a_port_another_session_listens_on_is_refused() {
        let proc = FakeProc::new(&[&row(LOOPBACK_V4, 3773, 11)], &[]);
        proc.process(100, B, &[11]);
        proc.process(101, A, &[]);
        assert!(!proc.serves(A, "127.0.0.1", 3773));
        assert!(proc.serves(B, "127.0.0.1", 3773));
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn a_shared_port_is_refused_unless_every_listener_is_the_sessions() {
        // `::` (dual-stack) by A and 127.0.0.1 by B, both on the port: the
        // kernel may hand the connection to either.
        let proc = FakeProc::new(&[&row(LOOPBACK_V4, 8080, 11)], &[&row(ANY_V6, 8080, 12)]);
        proc.process(100, B, &[11]);
        proc.process(101, A, &[12]);
        assert!(!proc.serves(A, "127.0.0.1", 8080));
        // Over IPv6 only A's socket takes `::1`.
        assert!(proc.serves(A, "::1", 8080));
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn ipv6_loopback_and_wildcards_count() {
        let proc = FakeProc::new(
            &[&row("00000000", 9000, 21)],
            &[&row(LOOPBACK_V6, 9001, 22)],
        );
        proc.process(100, A, &[21, 22]);
        assert!(proc.serves(A, "127.0.0.1", 9000), "0.0.0.0 takes loopback");
        assert!(proc.serves(A, "::1", 9001));
        assert!(!proc.serves(A, "127.0.0.1", 9001), "::1 does not take IPv4");
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn a_home_path_with_spaces_matches_through_the_escapes() {
        let home = "/srv/rig data/sessions/cccc/home";
        let proc = FakeProc::new(&[&row(LOOPBACK_V4, 4000, 31)], &[]);
        proc.process(100, home, &[31]);
        assert!(proc.serves(home, "127.0.0.1", 4000));
    }

    #[test]
    fn a_non_listening_row_is_not_a_listener() {
        let established = "   0: 0100007F:0EBD 0100007F:D431 01 00000000:00000000 00:00000000 00000000  1001        0 41 1 0";
        assert!(listening_inodes(
            &format!("header\n{established}\n"),
            false,
            "127.0.0.1".parse().unwrap(),
            3773
        )
        .is_empty());
    }

    #[test]
    fn the_home_tail_is_the_last_three_components() {
        assert_eq!(home_tail(A).as_deref(), Some("/sessions/aaaa/home"));
        assert_eq!(home_tail("home").as_deref(), None);
    }
}
