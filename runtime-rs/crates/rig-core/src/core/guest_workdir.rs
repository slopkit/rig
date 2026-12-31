//! Guest workdir admission: the sandbox's guest layout, and which absolute
//! paths a client workdir may not occupy.
//!
//! The one rule the CLI and the runtime share. Callers keep their own extra
//! rules around it: the runtime checks non-absolute paths, empty and relative
//! segments, the default workdir and home mappings; the CLI keeps its refusal
//! of non-absolute paths.

/// Guest path the session home is bound onto.
pub const GUEST_HOME: &str = "/home/agent";
/// Guest working directory — the bind of the session's workdir.
pub const GUEST_WORKDIR: &str = "/home/agent/workdir";

/// Top-level guest directories a client workdir may not occupy. Each one either
/// carries the sandbox itself or would be replaced wholesale by a tmpfs.
static RESERVED_TOP_LEVEL: [&str; 14] = [
    "etc", "nix", "proc", "dev", "sys", "usr", "bin", "sbin", "lib", "lib64", "tmp", "var", "run",
    "boot",
];

/// The top-level guest directories a client workdir may not occupy.
pub fn reserved_top_level() -> &'static [&'static str] {
    &RESERVED_TOP_LEVEL
}

/// Why an absolute guest workdir path cannot fit the sandbox layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkdirRefusal {
    /// The sandbox root (`/`) itself.
    Root,
    /// A top-level directory the sandbox needs for itself.
    ReservedTopLevel { directory: &'static str },
    /// The agent home or a path inside it, which the sandbox binds separately.
    AgentHome,
}

/// The shared layout decision for an absolute guest workdir path: `Ok(())` when
/// the path may be a workdir, or `Err` with the reason it may not.
///
/// The path is the guest path the client asks for (the runtime passes the
/// session's resolved guest path), not a host directory. Callers word the
/// reasons in their own messages.
pub fn guest_workdir_decision(path: &str) -> Result<(), WorkdirRefusal> {
    if path == "/" {
        return Err(WorkdirRefusal::Root);
    }
    let top = path.split('/').nth(1).unwrap_or("");
    if let Some(directory) = RESERVED_TOP_LEVEL.iter().find(|entry| **entry == top) {
        return Err(WorkdirRefusal::ReservedTopLevel { directory });
    }
    if path == GUEST_HOME || path.starts_with(&format!("{GUEST_HOME}/")) {
        return Err(WorkdirRefusal::AgentHome);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_the_root_every_reserved_top_and_the_home() {
        assert_eq!(guest_workdir_decision("/"), Err(WorkdirRefusal::Root));
        for directory in reserved_top_level() {
            assert_eq!(
                guest_workdir_decision(&format!("/{directory}")),
                Err(WorkdirRefusal::ReservedTopLevel { directory }),
                "/{directory}"
            );
            assert_eq!(
                guest_workdir_decision(&format!("/{directory}/app")),
                Err(WorkdirRefusal::ReservedTopLevel { directory }),
                "/{directory}/app"
            );
        }
        // The default workdir sits inside the home: the runtime admits it with
        // its own exception (the CLI refuses it, as it always has).
        for path in [
            GUEST_HOME,
            "/home/agent/nested",
            "/home/agent/project",
            GUEST_WORKDIR,
        ] {
            assert_eq!(
                guest_workdir_decision(path),
                Err(WorkdirRefusal::AgentHome),
                "{path}"
            );
        }
    }

    #[test]
    fn admits_paths_outside_the_reserved_layout() {
        for path in ["/home/dev/project", "/srv/work", "/opt/work/space"] {
            assert_eq!(guest_workdir_decision(path), Ok(()), "{path}");
        }
    }
}
