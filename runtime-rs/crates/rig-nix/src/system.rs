//! The Nix system triples rig can build for.
//!
//! The list, its parse, and the host mapping are pure: they name no card and no
//! image. The card-shaped half of the table — which closure a card carries for a
//! system, and how a publish merges a new closure in — stays in `rig-core`, which
//! owns the card format.

use std::fmt;

use crate::Error;

/// Nix `system` triples we can cross-build. Running a foreign ELF is not supported.
pub const NIX_SYSTEMS: [&str; 4] = [
    "x86_64-linux",
    "aarch64-linux",
    "aarch64-darwin",
    "x86_64-darwin",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NixSystem {
    X86_64Linux,
    Aarch64Linux,
    Aarch64Darwin,
    X86_64Darwin,
}

impl NixSystem {
    pub fn as_str(self) -> &'static str {
        match self {
            NixSystem::X86_64Linux => "x86_64-linux",
            NixSystem::Aarch64Linux => "aarch64-linux",
            NixSystem::Aarch64Darwin => "aarch64-darwin",
            NixSystem::X86_64Darwin => "x86_64-darwin",
        }
    }
}

impl fmt::Display for NixSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn parse_nix_system(raw: &str) -> Result<NixSystem, Error> {
    match raw {
        "x86_64-linux" => Ok(NixSystem::X86_64Linux),
        "aarch64-linux" => Ok(NixSystem::Aarch64Linux),
        "aarch64-darwin" => Ok(NixSystem::Aarch64Darwin),
        "x86_64-darwin" => Ok(NixSystem::X86_64Darwin),
        _ => Err(Error::new(format!(
            "unknown Nix system '{raw}' (supported: {})",
            NIX_SYSTEMS.join(", ")
        ))),
    }
}

/// Host flake/output system from `std::env::consts::OS`/`ARCH`.
pub fn host_nix_system() -> Result<NixSystem, Error> {
    host_nix_system_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn host_nix_system_for(os: &str, arch: &str) -> Result<NixSystem, Error> {
    match (os, arch) {
        ("linux", "aarch64") => Ok(NixSystem::Aarch64Linux),
        ("linux", "x86_64") => Ok(NixSystem::X86_64Linux),
        ("macos", "aarch64") => Ok(NixSystem::Aarch64Darwin),
        ("macos", "x86_64") => Ok(NixSystem::X86_64Darwin),
        _ => Err(Error::new(format!("unsupported host {os}/{arch}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rejects() {
        assert_eq!(
            parse_nix_system("aarch64-linux").unwrap(),
            NixSystem::Aarch64Linux
        );
        assert!(parse_nix_system("x86_64-freebsd")
            .unwrap_err()
            .message
            .contains("unknown Nix system"));
    }

    #[test]
    fn all_systems_round_trip() {
        for name in NIX_SYSTEMS {
            let parsed = parse_nix_system(name).unwrap();
            assert_eq!(parsed.as_str(), name);
        }
    }

    #[test]
    fn unknown_system_message_is_exact() {
        let e = parse_nix_system("x86_64-freebsd").unwrap_err();
        assert_eq!(
            e.message,
            "unknown Nix system 'x86_64-freebsd' (supported: x86_64-linux, aarch64-linux, aarch64-darwin, x86_64-darwin)"
        );
    }

    #[test]
    fn maps_host_os_and_arch() {
        assert_eq!(
            host_nix_system_for("linux", "aarch64").unwrap(),
            NixSystem::Aarch64Linux
        );
        assert_eq!(
            host_nix_system_for("linux", "x86_64").unwrap(),
            NixSystem::X86_64Linux
        );
        assert_eq!(
            host_nix_system_for("macos", "aarch64").unwrap(),
            NixSystem::Aarch64Darwin
        );
        assert_eq!(
            host_nix_system_for("macos", "x86_64").unwrap(),
            NixSystem::X86_64Darwin
        );
        let e = host_nix_system_for("freebsd", "x86_64").unwrap_err();
        assert_eq!(e.message, "unsupported host freebsd/x86_64");
    }
}
