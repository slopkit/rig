//! The `/etc/passwd` and `/etc/group` a session sees.
//!
//! A session's uid is its own and in no image, and a program that asks for
//! the name of its user (`getpwuid`) fails without one: `initdb`, `ssh`,
//! `whoami`, Python's `getpass`. So the session's user is `agent` there, with
//! the guest home. The image's own two files name root and nobody only
//! (`modules/agent/session-root.nix`), and these cover them.

use std::path::{Path, PathBuf};

use super::{identity_at, Identity};

const USER: &str = "agent";

/// The two files, each with the path it covers.
pub type UserFiles = [(PathBuf, &'static str); 2];

fn passwd(id: Identity) -> String {
    format!(
        "root:x:0:0:root:/root:/bin/bash\n\
         {USER}:x:{}:{}:{USER}:{}:/bin/bash\n\
         nobody:x:65534:65534:nobody:/var/empty:/bin/false\n",
        id.uid,
        id.gid,
        crate::bwrap::GUEST_HOME
    )
}

fn group(id: Identity) -> String {
    format!("root:x:0:\n{USER}:x:{}:\nnogroup:x:65534:\n", id.gid)
}

/// The files of the session at `home_dir`, written beside its home when they
/// are missing or name another user. `None` when the image has nothing to
/// cover (bwrap cannot make a mount point in the read-only root), or the
/// files cannot be written: a session without a user name still works.
pub fn user_files(
    root_store_path: &str,
    home_dir: &str,
    workdir_host_path: &str,
) -> Option<UserFiles> {
    let etc = Path::new(root_store_path).join("etc");
    if !["passwd", "group"].iter().all(|name| {
        std::fs::symlink_metadata(etc.join(name)).is_ok_and(|meta| meta.file_type().is_file())
    }) {
        return None;
    }
    let identity = match identity_at(home_dir, workdir_host_path) {
        Ok(Some(identity)) => identity,
        // SAFETY: geteuid and getegid have no preconditions.
        Ok(None) => unsafe {
            Identity {
                uid: libc::geteuid(),
                gid: libc::getegid(),
            }
        },
        // The start itself reports why the session has no user.
        Err(_) => return None,
    };
    let dir = Path::new(home_dir).parent()?;
    let files = [
        (dir.join("etc-passwd"), "/etc/passwd"),
        (dir.join("etc-group"), "/etc/group"),
    ];
    for ((path, _), text) in files.iter().zip([passwd(identity), group(identity)]) {
        if std::fs::read_to_string(path).ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        if let Err(err) = crate::session_net::write_world_readable(path, text.as_bytes()) {
            crate::log::runtime_log(format!(
                "session user: cannot write {}: {err}",
                path.display()
            ));
            return None;
        }
    }
    Some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_sees_its_own_user_and_an_old_image_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let home = dir.path().join("sessions/s1/home");
        std::fs::create_dir_all(root.join("etc")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let (root_s, home_s) = (root.to_string_lossy(), home.to_string_lossy());
        assert_eq!(user_files(&root_s, &home_s, "/w"), None, "nothing to cover");

        for name in ["passwd", "group"] {
            std::fs::write(root.join("etc").join(name), "").unwrap();
        }
        if super::super::runtime_is_root() {
            return; // The uid range belongs to the host the test runs on.
        }
        let [(users, at), (groups, _)] = user_files(&root_s, &home_s, "/w").unwrap();
        assert_eq!(at, "/etc/passwd");
        assert_eq!(users.parent(), home.parent(), "beside the home, not in it");
        // SAFETY: geteuid and getegid have no preconditions.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let text = std::fs::read_to_string(&users).unwrap();
        assert!(
            text.contains(&format!(
                "agent:x:{uid}:{gid}:agent:/home/agent:/bin/bash\n"
            )),
            "{text}"
        );
        let text = std::fs::read_to_string(&groups).unwrap();
        assert!(text.contains(&format!("agent:x:{gid}:\n")), "{text}");
    }
}
