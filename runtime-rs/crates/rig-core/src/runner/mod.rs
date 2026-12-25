//! Runners: the identity a runtime proves itself with, and what it publishes
//! about itself at `/.well-known/rig`.

pub mod identity;

pub use identity::{did_ssh_public_key, RunnerIdentity, WellKnown};

/// The runtime's Unix socket for a data directory: `RIG_RUNTIME_SOCKET`, else
/// `<data>/runtime.sock`, unless that path is too long for a socket address
/// (108 bytes), then a name under `$XDG_RUNTIME_DIR` (or `/tmp`) derived from
/// the data directory. `rig runner dial-stdio` and the runtime both call this,
/// so they agree without configuration.
pub fn runtime_socket_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    if let Some(path) = crate::core::env::var_os("RIG_RUNTIME_SOCKET").filter(|p| !p.is_empty()) {
        return path.into();
    }
    let direct = data_dir.join("runtime.sock");
    if direct.as_os_str().len() < 100 {
        return direct;
    }
    use sha2::Digest;
    let digest = sha2::Sha256::digest(data_dir.as_os_str().as_encoded_bytes());
    let tag: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    let base = crate::core::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("rig-runtime-{tag}.sock"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_data_dir_gets_a_short_socket() {
        let long = std::path::PathBuf::from(format!("/tmp/{}", "x".repeat(150)));
        let path = super::runtime_socket_path(&long);
        assert!(path.as_os_str().len() < 108, "{}", path.display());
        assert_eq!(path, super::runtime_socket_path(&long));
        assert_eq!(
            super::runtime_socket_path(std::path::Path::new("/data")),
            std::path::PathBuf::from("/data/runtime.sock")
        );
    }
}
