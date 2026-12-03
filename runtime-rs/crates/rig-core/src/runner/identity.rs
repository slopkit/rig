//! A runner's one ed25519 key.
//!
//! The same key is the runner's `did:key` (its name in canonical addresses),
//! its SSH host key, and an age recipient: `--to @prod` encrypts an overlay to
//! the `ssh-ed25519` form of the key, which the runner opens with the private
//! half. It lives in OpenSSH format so every one of those uses reads the same
//! file.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ssh_key::private::Ed25519Keypair;
use ssh_key::public::{Ed25519PublicKey, KeyData};
use ssh_key::{LineEnding, PrivateKey, PublicKey};

use crate::core::error::RigError;

/// The multicodec prefix of an ed25519 public key (`0xed`, varint-encoded).
const ED25519_MULTICODEC: [u8; 2] = [0xed, 0x01];
const DID_KEY_PREFIX: &str = "did:key:z";

/// What `GET /.well-known/rig` answers: enough for a client to pin the runner
/// and to encrypt to it, nothing a session could leak.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WellKnown {
    /// Format marker, `rig1`.
    pub v: String,
    pub did: String,
    /// The same key as an `ssh-ed25519` line: the SSH host key and the age
    /// recipient.
    pub ssh_public_key: String,
    pub service: String,
    pub version: String,
    /// The public HTTPS origin, when the operator configured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<String>,
    /// The built-in SSH server, `host:port`, once one listens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
}

pub struct RunnerIdentity {
    key: PrivateKey,
    path: PathBuf,
}

impl std::fmt::Debug for RunnerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunnerIdentity")
            .field("did", &self.did())
            .field("path", &self.path)
            .finish()
    }
}

impl RunnerIdentity {
    /// The key at `<dir>/identity`, created (mode 0600) on first use.
    pub fn load_or_create(dir: &Path) -> Result<Self, RigError> {
        let path = dir.join("identity");
        match fs::read_to_string(&path) {
            Ok(text) => {
                let key = PrivateKey::from_openssh(text.trim()).map_err(|e| {
                    RigError::new(format!("{} is not an OpenSSH key: {e}", path.display()))
                })?;
                if !matches!(key.public_key().key_data(), KeyData::Ed25519(_)) {
                    return Err(RigError::new(format!(
                        "{} is not an ed25519 key",
                        path.display()
                    )));
                }
                Ok(Self { key, path })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::create(dir, &path),
            Err(e) => Err(RigError::new(format!(
                "cannot read {}: {e}",
                path.display()
            ))),
        }
    }

    fn create(dir: &Path, path: &Path) -> Result<Self, RigError> {
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed)
            .map_err(|e| RigError::new(format!("no randomness for a runner key: {e}")))?;
        let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        key.set_comment("rig-runner");
        let text = key
            .to_openssh(LineEnding::LF)
            .map_err(|e| RigError::new(format!("cannot encode the runner key: {e}")))?;
        fs::create_dir_all(dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        let partial = path.with_extension("partial");
        let write = || -> std::io::Result<()> {
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&partial)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            // A second process racing the first start keeps the first key.
            fs::hard_link(&partial, path)?;
            fs::remove_file(&partial)
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&partial);
            if e.kind() == std::io::ErrorKind::AlreadyExists && path.exists() {
                return Self::load_or_create(dir);
            }
            return Err(RigError::new(format!(
                "cannot write {}: {e}",
                path.display()
            )));
        }
        Ok(Self {
            key,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn public_bytes(&self) -> [u8; 32] {
        match self.key.public_key().key_data() {
            KeyData::Ed25519(key) => key.0,
            _ => unreachable!("checked at load"),
        }
    }

    pub fn did(&self) -> String {
        did_for(&self.public_bytes())
    }

    /// `ssh-ed25519 AAAA…`, without a comment.
    pub fn ssh_public_key(&self) -> String {
        ssh_line(&self.public_bytes())
    }

    /// The private key in OpenSSH form, for an SSH server's host key.
    pub fn private_key(&self) -> &PrivateKey {
        &self.key
    }

    /// The age identity that opens what was encrypted to this runner.
    pub fn age_identity(&self) -> Result<Box<dyn age::Identity + Send + Sync>, RigError> {
        let text = self
            .key
            .to_openssh(LineEnding::LF)
            .map_err(|e| RigError::new(format!("cannot encode the runner key: {e}")))?;
        match age::ssh::Identity::from_buffer(
            std::io::BufReader::new(text.as_bytes()),
            Some(self.path.display().to_string()),
        )
        .map_err(|e| RigError::new(format!("the runner key is not an age identity: {e}")))?
        {
            identity @ age::ssh::Identity::Unencrypted(_) => Ok(Box::new(identity)),
            _ => Err(RigError::new(
                "the runner key is not an unencrypted ed25519 key",
            )),
        }
    }

    /// Encrypt `plain` to this runner alone.
    pub fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, RigError> {
        let recipient = age::ssh::Recipient::from_str_lossy(&self.ssh_public_key())?;
        let encryptor = age::Encryptor::with_recipients(std::iter::once(&recipient as _))
            .map_err(|e| RigError::new(format!("cannot encrypt: {e}")))?;
        let mut out = Vec::with_capacity(plain.len() + 256);
        let mut writer = encryptor
            .wrap_output(&mut out)
            .map_err(|e| RigError::new(format!("cannot encrypt: {e}")))?;
        writer
            .write_all(plain)
            .and_then(|()| writer.finish().map(|_| ()))
            .map_err(|e| RigError::new(format!("cannot encrypt: {e}")))?;
        Ok(out)
    }

    /// Open what [`seal`](Self::seal) wrote.
    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, RigError> {
        let identity = self.age_identity()?;
        let decryptor = age::Decryptor::new_buffered(sealed)
            .map_err(|e| RigError::new(format!("not age-encrypted: {e}")))?;
        let mut reader = decryptor
            .decrypt(std::iter::once(identity.as_ref() as &dyn age::Identity))
            .map_err(|e| RigError::new(format!("cannot decrypt: {e}")))?;
        let mut plain = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut plain)
            .map_err(|e| RigError::new(format!("cannot decrypt: {e}")))?;
        Ok(plain)
    }
}

trait FromStrLossy: Sized {
    fn from_str_lossy(line: &str) -> Result<Self, RigError>;
}

impl FromStrLossy for age::ssh::Recipient {
    fn from_str_lossy(line: &str) -> Result<Self, RigError> {
        line.parse()
            .map_err(|e| RigError::new(format!("invalid SSH recipient: {e:?}")))
    }
}

fn did_for(public: &[u8; 32]) -> String {
    let mut bytes = Vec::with_capacity(34);
    bytes.extend_from_slice(&ED25519_MULTICODEC);
    bytes.extend_from_slice(public);
    format!("{DID_KEY_PREFIX}{}", bs58::encode(bytes).into_string())
}

fn ssh_line(public: &[u8; 32]) -> String {
    PublicKey::new(KeyData::Ed25519(Ed25519PublicKey(*public)), "")
        .to_openssh()
        .expect("an ed25519 key always encodes")
}

/// The `ssh-ed25519` line a `did:key` names, so a client holding only a
/// runner's DID can encrypt to it.
pub fn did_ssh_public_key(did: &str) -> Result<String, RigError> {
    let invalid = || RigError::new(format!("{did} is not an ed25519 did:key"));
    let encoded = did.strip_prefix(DID_KEY_PREFIX).ok_or_else(invalid)?;
    let bytes = bs58::decode(encoded).into_vec().map_err(|_| invalid())?;
    if bytes.len() != 34 || bytes[..2] != ED25519_MULTICODEC {
        return Err(invalid());
    }
    let mut public = [0u8; 32];
    public.copy_from_slice(&bytes[2..]);
    Ok(ssh_line(&public))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runner_keeps_its_identity_across_starts() {
        let dir = tempfile::tempdir().unwrap();
        let first = RunnerIdentity::load_or_create(dir.path()).unwrap();
        let again = RunnerIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.did(), again.did());
        assert!(first.did().starts_with("did:key:z6Mk"), "{}", first.did());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(first.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn the_did_names_the_ssh_key() {
        let dir = tempfile::tempdir().unwrap();
        let identity = RunnerIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(
            did_ssh_public_key(&identity.did()).unwrap(),
            identity.ssh_public_key()
        );
        assert!(did_ssh_public_key("did:key:zQ3sh").is_err());
        assert!(did_ssh_public_key("did:web:example.com").is_err());
    }

    #[test]
    fn what_is_sealed_to_a_runner_only_it_opens() {
        let dir = tempfile::tempdir().unwrap();
        let identity = RunnerIdentity::load_or_create(dir.path()).unwrap();
        let sealed = identity.seal(b"{\"TOKEN\":\"x\"}").unwrap();
        assert!(!sealed.windows(5).any(|w| w == b"TOKEN"));
        assert_eq!(identity.open(&sealed).unwrap(), b"{\"TOKEN\":\"x\"}");
        let other = tempfile::tempdir().unwrap();
        let other = RunnerIdentity::load_or_create(other.path()).unwrap();
        assert!(other.open(&sealed).is_err());
    }

    #[test]
    fn an_overlay_recipient_can_be_a_runner_did() {
        let dir = tempfile::tempdir().unwrap();
        let identity = RunnerIdentity::load_or_create(dir.path()).unwrap();
        let line = did_ssh_public_key(&identity.did()).unwrap();
        let recipient = crate::oci::overlay::keys::Recipient::parse(&line).unwrap();
        assert!(recipient.fingerprint.starts_with("ssh-ed25519"));
    }
}
