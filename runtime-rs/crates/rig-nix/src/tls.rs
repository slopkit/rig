//! The nix half of rig's outbound trust.
//!
//! `nix` uses libcurl, not rustls, so the anchors rig trusts for its own HTTP
//! requests have to be handed to the child as a file. This module collects the
//! PEM fragments (the environment overrides, then the platform trust store), joins
//! them into one bundle under a cache directory, and points a nix child at it.
//!
//! The fragments themselves are public because rig-core builds its rustls roots
//! from the same collection, so the anchors are gathered in one place. This crate
//! never parses a certificate; it reads and joins files.
//!
//! The cache directory is an argument, not a global. It has to arrive from the
//! caller either way — this crate reads no rig config — and the bundle write is
//! memoized **per directory**, so a process that uses two cache directories gets
//! two bundles instead of the second caller silently reading the first one's.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

/// CA files read when no explicit bundle is configured. These cover the common
/// Linux distributions, macOS, and multi-user Nix installs; together they hold
/// both the public roots and any root a corporate install added.
const SYSTEM_CA_FILES: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
    "/nix/var/nix/profiles/default/etc/ssl/certs/ca-bundle.crt",
];

/// Environment variables that name an extra CA bundle, in precedence order.
const CA_ENV_VARS: &[&str] = &["SSL_CERT_FILE", "NIX_SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS"];

/// Point a `nix` child process at a combined CA bundle under `cache_dir`, unless
/// the user set the Nix-specific override. `nix` uses libcurl and does not see
/// rustls' extra roots; the bundle already folds in any `SSL_CERT_FILE`.
///
/// Every nix child rig starts goes through this, via [`crate::command::run`]. A
/// write that fails leaves both variables unset and the child still starts: a rig
/// that cannot write its cache must still run nix.
pub fn apply_nix_tls(command: &mut Command, cache_dir: &Path) {
    apply_nix_tls_with(
        command,
        cache_dir,
        pem_fragments(),
        env_first(&["NIX_SSL_CERT_FILE"]),
    );
}

/// [`apply_nix_tls`] with the fragments and the operator's override passed in.
///
/// The seam exists so the behaviour can be asserted on a host with no CA file of
/// its own, and so two directories in one process can be proven apart, without
/// touching the process environment or the once-per-process collection.
fn apply_nix_tls_with(
    command: &mut Command,
    cache_dir: &Path,
    fragments: &[Vec<u8>],
    operator_override: Option<String>,
) {
    if operator_override.is_some() {
        return;
    }
    if let Some(path) = bundle_path(cache_dir, fragments) {
        command.env("NIX_SSL_CERT_FILE", &path);
        command.env("SSL_CERT_FILE", &path);
    }
}

/// The bundle for `cache_dir`, written once per directory per process.
fn bundle_path(cache_dir: &Path, fragments: &[Vec<u8>]) -> Option<PathBuf> {
    static BUNDLES: OnceLock<Mutex<HashMap<PathBuf, Option<PathBuf>>>> = OnceLock::new();
    let mut bundles = BUNDLES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()?;
    if let Some(written) = bundles.get(cache_dir) {
        return written.clone();
    }
    let written = write_bundle(cache_dir, fragments);
    bundles.insert(cache_dir.to_path_buf(), written.clone());
    written
}

/// Write `fragments` into `cache_dir/certs/ca-bundle.pem`. `None` when there is
/// nothing to write or the write fails.
fn write_bundle(cache_dir: &Path, fragments: &[Vec<u8>]) -> Option<PathBuf> {
    if fragments.is_empty() {
        return None;
    }
    let path = cache_dir.join("certs").join("ca-bundle.pem");
    write_atomic(&path, &combine_pem(fragments)).ok()?;
    Some(path)
}

/// The PEM fragments rig trusts, gathered once per process: the files named by
/// [`CA_ENV_VARS`], then the platform trust store. Fragments with no certificate
/// block are dropped.
pub fn pem_fragments() -> &'static [Vec<u8>] {
    static FRAGMENTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    FRAGMENTS.get_or_init(collect_pem_fragments)
}

fn collect_pem_fragments() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for var in CA_ENV_VARS {
        if let Some(path) = env_first(&[var]) {
            push_file_pem(&mut out, Path::new(&path));
        }
    }
    for path in SYSTEM_CA_FILES {
        push_file_pem(&mut out, Path::new(path));
    }
    #[cfg(target_os = "macos")]
    collect_macos_keychains(&mut out);
    out.retain(|pem| pem_has_certificate(pem));
    out
}

fn push_file_pem(out: &mut Vec<Vec<u8>>, path: &Path) {
    if let Ok(bytes) = std::fs::read(path) {
        out.push(bytes);
    }
}

fn pem_has_certificate(bytes: &[u8]) -> bool {
    bytes
        .windows(b"-----BEGIN CERTIFICATE-----".len())
        .any(|window| window == b"-----BEGIN CERTIFICATE-----")
}

/// Corporate roots usually live in the System keychain; user-installed roots
/// live in the login keychain. `security` prints each certificate as PEM.
#[cfg(target_os = "macos")]
fn collect_macos_keychains(out: &mut Vec<Vec<u8>>) {
    let mut keychains = vec![
        "/System/Library/Keychains/SystemRootCertificates.keychain".to_string(),
        "/Library/Keychains/System.keychain".to_string(),
    ];
    if let Some(home) = env_first(&["HOME"]) {
        keychains.push(format!("{home}/Library/Keychains/login.keychain-db"));
    }
    for keychain in keychains {
        let output = match Command::new("/usr/bin/security")
            .args(["find-certificate", "-a", "-p", keychain.as_str()])
            .output()
        {
            Ok(output) if output.status.success() => output,
            _ => continue,
        };
        if pem_has_certificate(&output.stdout) {
            out.push(output.stdout);
        }
    }
}

/// Join PEM fragments with a trailing newline between them, so the result is a
/// valid concatenated bundle.
fn combine_pem(sources: &[Vec<u8>]) -> Vec<u8> {
    let mut bundle = Vec::new();
    for pem in sources {
        bundle.extend_from_slice(pem);
        if !pem.ends_with(b"\n") {
            bundle.push(b'\n');
        }
    }
    bundle
}

/// `$RIG_CACHE_DIR` → `$KIT_CACHE_DIR` → `$XDG_CACHE_HOME/rig` → `~/.cache/rig`.
///
/// The same directory rig's own paths resolve to, spelled here because this crate
/// takes no rig crate. A caller that carries its own cache directory passes that
/// to [`apply_nix_tls`] instead of using this.
pub fn default_cache_dir() -> PathBuf {
    cache_dir_from_env(|key| env_first(&[key]).map(PathBuf::from))
}

fn cache_dir_from_env(env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    if let Some(dir) = env("RIG_CACHE_DIR").or_else(|| env("KIT_CACHE_DIR")) {
        return dir;
    }
    match env("XDG_CACHE_HOME") {
        Some(xdg) => xdg.join("rig"),
        None => env("HOME")
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(".cache")
            .join("rig"),
    }
}

/// Write `contents` to `path` through a sibling temp file and a rename, creating
/// parents, so a concurrent reader never sees a half-written bundle.
fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ca-bundle.pem".to_string());
    let tmp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp)?;
    if let Err(err) = file.write_all(contents).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    drop(file);
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            Err(err)
        }
    }
}

/// Return the first key that is set to a non-empty value.
fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_CERT: &[u8] = b"-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rig-nix-tls-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The env value a configured `Command` carries, if any.
    fn env_of(command: &Command, key: &str) -> Option<PathBuf> {
        command
            .get_envs()
            .find(|(name, _)| *name == std::ffi::OsStr::new(key))
            .and_then(|(_, value)| value)
            .map(PathBuf::from)
    }

    #[test]
    fn detects_certificate_blocks() {
        assert!(pem_has_certificate(ONE_CERT));
        assert!(!pem_has_certificate(b"not a certificate"));
        assert!(!pem_has_certificate(b""));
    }

    #[test]
    fn fragments_produce_both_variables_and_a_bundle_of_them() {
        let dir = temp_dir("fragments");
        let fragments = vec![ONE_CERT.to_vec()];
        let mut command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut command, &dir, &fragments, None);

        let expected = dir.join("certs").join("ca-bundle.pem");
        assert_eq!(
            env_of(&command, "NIX_SSL_CERT_FILE"),
            Some(expected.clone())
        );
        assert_eq!(env_of(&command, "SSL_CERT_FILE"), Some(expected.clone()));
        assert_eq!(std::fs::read(&expected).unwrap(), ONE_CERT.to_vec());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_fragments_means_no_variables() {
        let dir = temp_dir("none");
        let mut command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut command, &dir, &[], None);

        assert_eq!(env_of(&command, "NIX_SSL_CERT_FILE"), None);
        assert_eq!(env_of(&command, "SSL_CERT_FILE"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_operator_override_is_left_alone() {
        let dir = temp_dir("override");
        let fragments = vec![ONE_CERT.to_vec()];
        let mut command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(
            &mut command,
            &dir,
            &fragments,
            Some("/etc/operator-ca.pem".to_string()),
        );

        assert_eq!(env_of(&command, "NIX_SSL_CERT_FILE"), None);
        assert_eq!(env_of(&command, "SSL_CERT_FILE"), None);
        assert!(!dir.join("certs").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unwritable_cache_leaves_the_child_usable() {
        // A file where the cache directory should be: every write under it fails.
        let dir = temp_dir("unwritable");
        let blocker = dir.join("blocked");
        std::fs::write(&blocker, b"x").unwrap();

        let mut command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut command, &blocker, &[ONE_CERT.to_vec()], None);

        assert_eq!(env_of(&command, "NIX_SSL_CERT_FILE"), None);
        assert_eq!(env_of(&command, "SSL_CERT_FILE"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_cache_directories_get_two_bundles() {
        let first = temp_dir("dir-first");
        let second = temp_dir("dir-second");
        let first_pem = b"-----BEGIN CERTIFICATE-----\nZmlyc3Q=\n-----END CERTIFICATE-----\n";
        let second_pem = b"-----BEGIN CERTIFICATE-----\nc2Vjb25k\n-----END CERTIFICATE-----\n";

        let mut first_command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut first_command, &first, &[first_pem.to_vec()], None);
        let mut second_command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut second_command, &second, &[second_pem.to_vec()], None);

        let first_bundle = first.join("certs").join("ca-bundle.pem");
        let second_bundle = second.join("certs").join("ca-bundle.pem");
        assert_eq!(
            env_of(&first_command, "NIX_SSL_CERT_FILE"),
            Some(first_bundle.clone())
        );
        assert_eq!(
            env_of(&second_command, "NIX_SSL_CERT_FILE"),
            Some(second_bundle.clone())
        );
        assert_eq!(std::fs::read(&first_bundle).unwrap(), first_pem.to_vec());
        assert_eq!(std::fs::read(&second_bundle).unwrap(), second_pem.to_vec());
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn a_bundle_is_written_once_per_directory() {
        let dir = temp_dir("memo");
        let first_pem = b"-----BEGIN CERTIFICATE-----\nYQ==\n-----END CERTIFICATE-----\n";
        let second_pem = b"-----BEGIN CERTIFICATE-----\nYg==\n-----END CERTIFICATE-----\n";

        let mut first_command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut first_command, &dir, &[first_pem.to_vec()], None);
        let mut second_command = Command::new("/nix/bin/nix");
        apply_nix_tls_with(&mut second_command, &dir, &[second_pem.to_vec()], None);

        let bundle = dir.join("certs").join("ca-bundle.pem");
        assert_eq!(std::fs::read(&bundle).unwrap(), first_pem.to_vec());
        assert_eq!(
            env_of(&second_command, "NIX_SSL_CERT_FILE"),
            Some(bundle.clone())
        );
        assert_eq!(
            env_of(&first_command, "NIX_SSL_CERT_FILE"),
            Some(bundle.clone())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_joins_fragments_with_newlines() {
        let sources = vec![
            ONE_CERT.to_vec(),
            b"-----BEGIN CERTIFICATE-----\naGk=\n-----END CERTIFICATE-----".to_vec(),
        ];
        let bundle = combine_pem(&sources);
        assert_eq!(
            bundle,
            b"-----BEGIN CERTIFICATE-----\naGVsbG8=\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\naGk=\n-----END CERTIFICATE-----\n".to_vec()
        );
        assert_eq!(
            bundle
                .windows(b"-----BEGIN CERTIFICATE-----".len())
                .filter(|window| *window == b"-----BEGIN CERTIFICATE-----")
                .count(),
            2
        );
    }

    #[test]
    fn cache_dir_prefers_rig_then_kit_overrides() {
        let env = |key: &str| match key {
            "RIG_CACHE_DIR" => Some(PathBuf::from("/rig-cache")),
            "KIT_CACHE_DIR" => Some(PathBuf::from("/kit-cache")),
            "XDG_CACHE_HOME" => Some(PathBuf::from("/xdg")),
            _ => None,
        };
        assert_eq!(cache_dir_from_env(env), PathBuf::from("/rig-cache"));

        let env = |key: &str| match key {
            "KIT_CACHE_DIR" => Some(PathBuf::from("/kit-cache")),
            "XDG_CACHE_HOME" => Some(PathBuf::from("/xdg")),
            _ => None,
        };
        assert_eq!(cache_dir_from_env(env), PathBuf::from("/kit-cache"));
    }

    #[test]
    fn cache_dir_falls_back_to_xdg_then_home() {
        let env = |key: &str| match key {
            "XDG_CACHE_HOME" => Some(PathBuf::from("/xdg")),
            "HOME" => Some(PathBuf::from("/home/agent")),
            _ => None,
        };
        assert_eq!(cache_dir_from_env(env), PathBuf::from("/xdg/rig"));

        let env = |key: &str| match key {
            "HOME" => Some(PathBuf::from("/home/agent")),
            _ => None,
        };
        assert_eq!(
            cache_dir_from_env(env),
            PathBuf::from("/home/agent/.cache/rig")
        );
    }
}
