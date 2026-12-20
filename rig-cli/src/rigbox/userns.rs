//! Whether this host lets an unprivileged user run bubblewrap.
//!
//! Sessions on the `nix` backend run under `bwrap`, which needs unprivileged
//! user namespaces. Three kernel knobs can take them away:
//!
//! - `kernel.unprivileged_userns_clone = 0` (Debian's and older Ubuntu's patch),
//! - `user.max_user_namespaces = 0` (upstream; RHEL-likes and hardened hosts),
//! - `kernel.apparmor_restrict_unprivileged_userns = 1` (Ubuntu 23.10+), which
//!   allows them only to binaries an AppArmor profile marks `userns`.
//!
//! [`diagnose`] reads them as text, so the parsing is tested without a host.

use std::path::{Path, PathBuf};

/// The sysctl values that decide it, as read from `/proc/sys` (`None`: the file
/// does not exist on this kernel).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sysctls {
    pub unprivileged_userns_clone: Option<String>,
    pub max_user_namespaces: Option<String>,
    pub apparmor_restrict_unprivileged_userns: Option<String>,
}

impl Sysctls {
    /// Read the knobs from a `/proc/sys`-shaped directory.
    pub fn read(proc_sys: &Path) -> Self {
        let read = |rel: &str| {
            std::fs::read_to_string(proc_sys.join(rel))
                .ok()
                .map(|text| text.trim().to_string())
        };
        Self {
            unprivileged_userns_clone: read("kernel/unprivileged_userns_clone"),
            max_user_namespaces: read("user/max_user_namespaces"),
            apparmor_restrict_unprivileged_userns: read(
                "kernel/apparmor_restrict_unprivileged_userns",
            ),
        }
    }
}

/// One thing that blocks unprivileged user namespaces, with its fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub what: String,
    pub fix: Vec<String>,
}

/// Every blocker the knobs show. Empty means the kernel allows them.
pub fn diagnose(sysctls: &Sysctls, bwrap: Option<&str>) -> Vec<Blocker> {
    let mut blockers = Vec::new();
    if sysctls.unprivileged_userns_clone.as_deref() == Some("0") {
        blockers.push(Blocker {
            what: "kernel.unprivileged_userns_clone is 0".into(),
            fix: vec![
                "echo 'kernel.unprivileged_userns_clone = 1' | sudo tee /etc/sysctl.d/90-rig-userns.conf"
                    .into(),
                "sudo sysctl --system".into(),
            ],
        });
    }
    if sysctls.max_user_namespaces.as_deref() == Some("0") {
        blockers.push(Blocker {
            what: "user.max_user_namespaces is 0".into(),
            fix: vec![
                "echo 'user.max_user_namespaces = 28633' | sudo tee /etc/sysctl.d/90-rig-userns.conf"
                    .into(),
                "sudo sysctl --system".into(),
            ],
        });
    }
    if sysctls.apparmor_restrict_unprivileged_userns.as_deref() == Some("1") {
        let bwrap = bwrap.unwrap_or("/usr/bin/bwrap");
        blockers.push(Blocker {
            what: "AppArmor restricts unprivileged user namespaces (kernel.apparmor_restrict_unprivileged_userns = 1)"
                .into(),
            fix: vec![
                format!(
                    "printf 'abi <abi/4.0>,\\ninclude <tunables/global>\\nprofile rig-bwrap {bwrap} flags=(unconfined) {{\\n  userns,\\n}}\\n' | sudo tee /etc/apparmor.d/rig-bwrap"
                ),
                "sudo apparmor_parser -r /etc/apparmor.d/rig-bwrap".into(),
                "# or, for every program: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0"
                    .into(),
            ],
        });
    }
    blockers
}

/// The bwrap the runtime would use: `RIG_BWRAP`, `PATH`, then the static
/// bwrap `install.sh` links from nix-portable (mirrors
/// `rig_runtime_core::bwrap::resolve_bwrap`).
pub fn find_bwrap() -> Option<PathBuf> {
    if let Some(value) = crate::core::env::env_first(&["RIG_BWRAP", "KIT_BWRAP"]) {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    if let Some(found) = rig_nix::bin::which_on_path("bwrap") {
        return Some(found);
    }
    let home = PathBuf::from(crate::core::env::env_first(&["HOME"]).unwrap_or_default());
    let np_root = crate::core::env::env_first(&["NP_LOCATION"])
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.clone());
    [
        home.join(".local/bin/bwrap"),
        np_root.join(".nix-portable/bin/bwrap"),
        np_root.join("bin/bwrap"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

/// Run a no-op inside a fresh user namespace. That is the real answer; the
/// sysctls only explain a failure.
pub fn bwrap_works(bwrap: &Path) -> Result<(), String> {
    let output = std::process::Command::new(bwrap)
        .args([
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "true",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|err| format!("cannot run {}: {err}", bwrap.display()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knobs(clone: Option<&str>, max: Option<&str>, apparmor: Option<&str>) -> Sysctls {
        Sysctls {
            unprivileged_userns_clone: clone.map(str::to_string),
            max_user_namespaces: max.map(str::to_string),
            apparmor_restrict_unprivileged_userns: apparmor.map(str::to_string),
        }
    }

    #[test]
    fn an_open_kernel_has_no_blockers() {
        assert!(diagnose(&knobs(Some("1"), Some("63000"), Some("0")), None).is_empty());
        assert!(diagnose(&Sysctls::default(), None).is_empty());
    }

    #[test]
    fn each_knob_names_its_own_fix() {
        let debian = diagnose(&knobs(Some("0"), None, None), None);
        assert_eq!(debian.len(), 1);
        assert!(debian[0].fix[0].contains("kernel.unprivileged_userns_clone = 1"));

        let hardened = diagnose(&knobs(None, Some("0"), None), None);
        assert!(hardened[0].what.contains("max_user_namespaces"));

        let ubuntu = diagnose(
            &knobs(None, Some("63000"), Some("1")),
            Some("/usr/bin/bwrap"),
        );
        assert_eq!(ubuntu.len(), 1);
        assert!(ubuntu[0].fix[0].contains("profile rig-bwrap /usr/bin/bwrap"));
        assert!(ubuntu[0].fix[1].contains("apparmor_parser -r"));
    }

    #[test]
    fn sysctls_are_read_from_a_proc_sys_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("kernel")).unwrap();
        std::fs::write(
            dir.path()
                .join("kernel/apparmor_restrict_unprivileged_userns"),
            "1\n",
        )
        .unwrap();
        let read = Sysctls::read(dir.path());
        assert_eq!(read, knobs(None, None, Some("1")));
    }
}
