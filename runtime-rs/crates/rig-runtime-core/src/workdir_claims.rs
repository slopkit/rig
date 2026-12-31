//! Who may open a persistent workdir.
//!
//! A persistent workdir (`{"kind": "persistent", "name": …}`, and every
//! session's default one, named after the session's id) is a directory under
//! `$RIG_DATA_DIR/workdirs/` that outlives its sessions, and its session uid is
//! keyed by the workdir ([`crate::session_ns`]). Whoever opens a name gets its
//! files and its uid, so the first caller to open a name claims it, and only
//! that caller (the same token, or its replacement) opens it again. The
//! operator (the administrative token, or a runtime without tokens) opens
//! every name, and claims the unclaimed ones it opens.
//!
//! Claims live in `$RIG_DATA_DIR/workdir-owners.json` (name → claimant). A
//! workdir that exists without a claim (created by a runtime before claims) is
//! the operator's: a tenant cannot claim it by guessing its name.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use rig_core::core::error::RigError;

const FILE: &str = "workdir-owners.json";
/// What the operator's claims record.
pub const OPERATOR: &str = "operator";

static LOCK: Mutex<()> = Mutex::new(());

/// The claims on disk, none without a file. A file that cannot be read is an
/// error: the next write would drop every claim in it.
fn read(data_dir: &Path) -> Result<BTreeMap<String, String>, RigError> {
    let path = data_dir.join(FILE);
    let failed = |e: String| RigError::new(format!("cannot read {}: {e}", path.display()));
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| failed(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(failed(e.to_string())),
    }
}

fn write(data_dir: &Path, claims: &BTreeMap<String, String>) -> Result<(), RigError> {
    let path = data_dir.join(FILE);
    let bytes = serde_json::to_vec_pretty(claims).expect("json");
    rig_core::core::atomic::write(&path, bytes)
        .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
}

/// Let `claimant` open the persistent workdir `name`, claiming it when it is
/// free. `None` is the operator. Refused when another claimant holds it, or
/// when it exists from before claims and the caller is not the operator.
pub fn claim(data_dir: &Path, name: &str, claimant: Option<&str>) -> Result<(), RigError> {
    let _guard = LOCK.lock().expect("workdir claims");
    let mut claims = read(data_dir)?;
    let who = claimant.unwrap_or(OPERATOR);
    match claims.get(name) {
        Some(owner) if owner == who || claimant.is_none() => return Ok(()),
        Some(_) => {
            return Err(RigError::new(format!(
                "persistent workdir {name:?} belongs to another token"
            )))
        }
        None => {}
    }
    if claimant.is_some() && data_dir.join("workdirs").join(name).exists() {
        return Err(RigError::new(format!(
            "persistent workdir {name:?} exists and is claimed by no token; only the operator opens it"
        )));
    }
    claims.insert(name.to_string(), who.to_string());
    write(data_dir, &claims)
}

/// Hand every workdir `from` claimed to `to` (a replaced token).
pub fn transfer(data_dir: &Path, from: &str, to: &str) -> Result<(), RigError> {
    let _guard = LOCK.lock().expect("workdir claims");
    let mut claims = read(data_dir)?;
    let mut moved = false;
    for owner in claims.values_mut() {
        if owner == from {
            *owner = to.to_string();
            moved = true;
        }
    }
    if moved {
        write(data_dir, &claims)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_claims_file_is_left_as_it_is() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        claim(data, "shared", Some("jwt:a")).unwrap();
        let damaged = &std::fs::read(data.join(FILE)).unwrap()[1..];
        std::fs::write(data.join(FILE), damaged).unwrap();
        for claimant in [Some("jwt:b"), None] {
            let err = claim(data, "other", claimant).unwrap_err();
            assert!(err.message.contains(FILE), "{}", err.message);
        }
        assert!(transfer(data, "jwt:a", "jwt:c").is_err());
        assert_eq!(std::fs::read(data.join(FILE)).unwrap(), damaged);
    }

    #[test]
    fn a_workdir_name_belongs_to_whoever_opened_it_first() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        claim(data, "shared", Some("jwt:a")).unwrap();
        claim(data, "shared", Some("jwt:a")).unwrap();
        let err = claim(data, "shared", Some("jwt:b")).unwrap_err();
        assert!(err.message.contains("another token"), "{}", err.message);
        // The operator reaches every name.
        claim(data, "shared", None).unwrap();
        // A replaced token's successor keeps them.
        transfer(data, "jwt:a", "jwt:c").unwrap();
        claim(data, "shared", Some("jwt:c")).unwrap();
        assert!(claim(data, "shared", Some("jwt:a")).is_err());
        // A workdir from before claims is the operator's.
        std::fs::create_dir_all(data.join("workdirs/legacy")).unwrap();
        assert!(claim(data, "legacy", Some("jwt:a")).is_err());
        claim(data, "legacy", None).unwrap();
        assert!(claim(data, "legacy", Some("jwt:a")).is_err());
    }
}
