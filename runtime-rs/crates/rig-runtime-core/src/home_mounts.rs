//! Which session a process belongs to, read from its mount table.
//!
//! The kernel prints a mount's root relative to its filesystem (`/@/…` on
//! btrfs, `/k3s/storage/pvc-…` on a hostPath volume), so a session's home is
//! known by the end of its path, not by the whole of it.

use std::collections::HashSet;

use crate::bwrap::GUEST_HOME;

/// `sessions/<id>/home`, the part of a home's path every mount of it ends
/// with, whatever filesystem prefix the mount table shows.
pub fn home_tail(home_dir: &str) -> Option<String> {
    let parts: Vec<&str> = home_dir.trim_end_matches('/').rsplitn(4, '/').collect();
    match parts.as_slice() {
        [home, id, sessions, _] if !id.is_empty() && !home.is_empty() && !sessions.is_empty() => {
            Some(format!("/{sessions}/{id}/{home}"))
        }
        _ => None,
    }
}

/// The [`home_tail`] of every session home that `mountinfo` (the text of a
/// `/proc/<pid>/mountinfo`) binds at `/home/agent`.
pub fn mounted_homes(mountinfo: &str) -> HashSet<String> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let (root, point) = (fields.nth(3)?, fields.next()?);
            if unescape(point) != GUEST_HOME {
                return None;
            }
            home_tail(&unescape(root))
        })
        .collect()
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

    #[test]
    fn the_home_tail_is_the_last_three_components() {
        assert_eq!(
            home_tail("/data/sessions/aaaa/home").as_deref(),
            Some("/sessions/aaaa/home")
        );
        assert_eq!(home_tail("home").as_deref(), None);
    }
}
