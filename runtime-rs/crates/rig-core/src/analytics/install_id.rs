//! Anonymous installation id at `$XDG_DATA_HOME/rig/analytics-install-id`.
//!
//! Ports `analytics-lifecycle.ts`: read the UUID, or create one with mode 0600
//! and print the four-line telemetry notice to stderr on first creation. A
//! read-only data directory must never prevent rig from running.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::core::paths::Paths;

pub fn install_id_path() -> PathBuf {
    Paths::from_env().analytics_install_id_path()
}

pub fn load() -> String {
    load_from(&install_id_path())
}

pub fn load_from(path: &Path) -> String {
    load_with(path, true)
}

/// Load the install id without printing the first-run notice — the runtime
/// server must not emit CLI telemetry prose on startup.
pub fn load_silent() -> String {
    load_silent_from(&install_id_path())
}

pub fn load_silent_from(path: &Path) -> String {
    load_with(path, false)
}

fn load_with(path: &Path, print: bool) -> String {
    if let Ok(existing) = fs::read_to_string(path) {
        let existing = existing.trim();
        if !existing.is_empty() {
            return existing.to_string();
        }
    }

    let value = Uuid::new_v4().to_string();
    if write_install_id(path, &value).is_ok() && print {
        print_notice();
    }
    value
}

fn write_install_id(path: &Path, value: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    writeln!(file, "{value}")
}

/// The four-line first-run notice, in order.
pub fn notice_lines() -> [&'static str; 4] {
    [
        "rig: anonymous telemetry is enabled by default.",
        "Collected: anonymous installation ID; sanitized command path; agent name, tag, and kind; runtime and CLI versions; OS and architecture; backend; timestamps; fixed results and error categories; byte counts; aggregate timings and counts; local or remote runtime.",
        "Never collected: prompts or responses; source code or file contents; paths; raw arguments; environment variables; tokens or secrets; session names; registry credentials; user identity.",
        "Disable with `rig config analytics off`. Aggregates are at https://analytics.slopkit.dev.",
    ]
}

pub fn print_notice() {
    for line in notice_lines() {
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rig-analytics-id-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("analytics-install-id")
    }

    #[test]
    fn notice_is_exactly_four_lines() {
        let lines = notice_lines();
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().all(|line| !line.is_empty()));
        assert!(lines[0].starts_with("rig: anonymous telemetry is enabled"));
        assert!(lines[1].starts_with("Collected:"));
        assert!(lines[2].starts_with("Never collected:"));
        assert!(lines[3].starts_with("Disable with `rig config analytics off`"));
    }

    #[test]
    fn creates_a_uuid_persisted_with_mode_0600() {
        let path = temp_path("create");
        let id = load_from(&path);

        assert!(
            Uuid::parse_str(&id).is_ok(),
            "install id is not a UUID: {id:?}"
        );
        let written = fs::read_to_string(&path).unwrap();
        assert_eq!(written.trim(), id);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "mode was {:o}", mode & 0o777);
        }

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn returns_the_existing_id_on_second_read() {
        let path = temp_path("persist");
        let first = load_from(&path);
        let second = load_from(&path);
        assert_eq!(first, second);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn generated_ids_differ() {
        let a = temp_path("a");
        let b = temp_path("b");
        assert_ne!(load_from(&a), load_from(&b));
        let _ = fs::remove_dir_all(a.parent().unwrap());
        let _ = fs::remove_dir_all(b.parent().unwrap());
    }
}
