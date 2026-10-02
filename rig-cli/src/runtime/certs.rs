use std::path::{Path, PathBuf};

use crate::core::error::RigError;

#[derive(Debug, Clone)]
pub struct CertPaths {
    pub cert: PathBuf,
    pub key: PathBuf,
    pub dir: PathBuf,
}

/// Write a self-signed localhost cert pair, reusing an existing pair unless `force`.
pub fn generate_dev_certs(dir: &Path, force: bool) -> Result<CertPaths, RigError> {
    let cert = dir.join("dev.crt");
    let key = dir.join("dev.key");
    if !force && cert.exists() && key.exists() {
        return Ok(CertPaths {
            cert,
            key,
            dir: dir.to_path_buf(),
        });
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;

    let names = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    let generated = rcgen::generate_simple_self_signed(names)
        .map_err(|e| RigError::new(format!("cannot generate cert: {e}")))?;

    std::fs::write(&cert, generated.cert.pem())
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", cert.display())))?;
    std::fs::write(&key, generated.key_pair.serialize_pem())
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", key.display())))?;
    Ok(CertPaths {
        cert,
        key,
        dir: dir.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_reuses_dev_certs() {
        let dir = std::env::temp_dir().join(format!("rig-certs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = generate_dev_certs(&dir, false).expect("generate");
        let cert_pem = std::fs::read_to_string(&first.cert).unwrap();
        let key_pem = std::fs::read_to_string(&first.key).unwrap();
        assert!(cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(key_pem.contains("PRIVATE KEY"));

        let second = generate_dev_certs(&dir, false).expect("reuse");
        assert_eq!(
            std::fs::read_to_string(&second.cert).unwrap(),
            cert_pem,
            "existing certs must be reused"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
