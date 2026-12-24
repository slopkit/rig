//! S3 push credentials for `rig publish` (`scopes.s3`).
//!
//! Ported from `rig/src/lib/secretspec-s3.ts`. The TypeScript uses the secretspec
//! SDK; this uses the native `secretspec` crate's untyped API
//! (`Secrets::load_from` + `set_provider`/`set_profile`/`set_scope`/`with_reason`
//! + `resolve_named`).
//!
//! Credentials come from the process environment (the `env` provider, where CI
//! puts the `AWS_*` CI variables) or, when those are absent, the keyring. A
//! repo-root `.env` is not read. The provider is chosen explicitly rather than
//! through a manifest fallback chain — see [`provider_for`].

use std::path::Path;

use secretspec::{SecretSpecError, Secrets};

use crate::core::error::RigError;
use crate::registry::s3::S3Credentials;
use crate::session::secretspec_util;

const DEFAULT_REGION: &str = "us-east-1";
const NO_MANIFEST_MESSAGE: &str =
    "no secretspec.toml here — publish/push needs a rig workspace with S3 credentials (scopes.s3)";
const MISSING_MESSAGE: &str =
    "secretspec scope s3 is missing AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY";

/// Provider for `scopes.s3`: the process environment (`env`, where CI sets the
/// `AWS_*` variables) when either credential variable is present, otherwise the
/// keyring.
///
/// The provider is chosen up front rather than left to a manifest
/// `[defaults].providers` fallback chain. The crate fetches a chain's primary
/// separately from its fallback links, so a primary that lacks an optional
/// secret (`AWS_SESSION_TOKEN`) would fall through to a keyring with no store,
/// and that keyring error would fail the whole resolution.
fn provider_for() -> &'static str {
    let present = |name: &str| crate::core::env::var(name).is_ok_and(|value| !value.is_empty());
    if present("AWS_ACCESS_KEY_ID") || present("AWS_SECRET_ACCESS_KEY") {
        "env"
    } else {
        "keyring"
    }
}

/// Load S3 push credentials from a rig workspace root via the secretspec crate.
pub fn load_s3_credentials(root: &Path) -> Result<S3Credentials, RigError> {
    let mut spec =
        Secrets::load_from(&root.join("secretspec.toml")).map_err(|e| map_load_error(&e))?;
    spec.set_provider(provider_for());
    spec.set_profile("default");
    spec.set_scope("s3");
    let spec = spec.with_reason("rig publish NAR to S3");
    let from_env = provider_for() == "env";
    // A process that cleared its environment at startup keeps the copy.
    let resolve = |name: &str| -> Result<Option<String>, RigError> {
        Ok(secretspec_util::resolve_named_text(&spec, name)?
            .or_else(|| from_env.then(|| crate::core::env::var(name).ok()).flatten()))
    };

    let (Some(access_key_id), Some(secret_access_key)) = (
        resolve("AWS_ACCESS_KEY_ID")?,
        resolve("AWS_SECRET_ACCESS_KEY")?,
    ) else {
        return Err(RigError::new(MISSING_MESSAGE));
    };

    let region = match resolve("AWS_REGION")? {
        Some(region) => region,
        None => resolve("AWS_DEFAULT_REGION")?.unwrap_or_else(|| DEFAULT_REGION.to_string()),
    };

    Ok(S3Credentials {
        access_key_id,
        secret_access_key,
        session_token: resolve("AWS_SESSION_TOKEN")?,
        region: Some(region),
        endpoint: resolve("AWS_ENDPOINT_URL")?,
    })
}

/// Map a `Secrets::load_from` failure. A missing manifest and an unsupported
/// revision are both "not a rig workspace we can read" (mirrors
/// `formatSecretSpecError`).
fn map_load_error(error: &SecretSpecError) -> RigError {
    match error {
        SecretSpecError::NoManifest | SecretSpecError::UnsupportedRevision(_) => {
            RigError::new(NO_MANIFEST_MESSAGE)
        }
        SecretSpecError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
            RigError::new(NO_MANIFEST_MESSAGE)
        }
        other => RigError::new(format_secretspec_error(other)),
    }
}

/// First line of a secretspec error, with the two TypeScript special cases:
/// no manifest and the "no provider configured / keyring" hint.
fn format_secretspec_error(error: &SecretSpecError) -> String {
    let first = secretspec_util::first_line(error);
    match error {
        SecretSpecError::NoManifest => NO_MANIFEST_MESSAGE.to_string(),
        SecretSpecError::NoProviderConfigured => provider_hint(&first),
        #[cfg(not(target_os = "macos"))]
        SecretSpecError::Keyring(_) => provider_hint(&first),
        _ => first,
    }
}

fn provider_hint(first: &str) -> String {
    format!("secretspec: {first}. Run 'secretspec config global init' or export AWS_*")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, MutexGuard};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    const AWS_VARS: [&str; 6] = [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
        "AWS_ENDPOINT_URL",
    ];

    /// Serializes tests that mutate the process environment and clears any
    /// ambient `AWS_*` first, so provider selection and values are deterministic.
    struct EnvScope {
        _guard: MutexGuard<'static, ()>,
    }

    impl EnvScope {
        fn new(vars: &[(&str, &str)]) -> Self {
            static LOCK: Mutex<()> = Mutex::new(());
            let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            for name in AWS_VARS {
                std::env::remove_var(name);
            }
            for (name, value) in vars {
                std::env::set_var(name, value);
            }
            Self { _guard: guard }
        }
    }

    impl Drop for EnvScope {
        fn drop(&mut self) {
            for name in AWS_VARS {
                std::env::remove_var(name);
            }
        }
    }

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("rig-s3-creds-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp root");
            Self(dir)
        }

        /// A manifest declaring the built-in `env` provider; the provider is
        /// selected explicitly by [`provider_for`], so no default chain is set.
        fn write_manifest(&self, secrets: &str) {
            let manifest = format!(
                r#"[project]
name = "rig-s3-creds-test"
revision = "1.0"

[providers]
env = "env://"

[profiles.default]
{secrets}

[scopes.s3]
secrets = ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", "AWS_REGION", "AWS_DEFAULT_REGION", "AWS_ENDPOINT_URL"]
"#,
            );
            std::fs::write(self.0.join("secretspec.toml"), manifest).expect("write manifest");
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const FULL_SECRETS: &str = r#"AWS_ACCESS_KEY_ID = { description = "S3 access key", required = true }
AWS_SECRET_ACCESS_KEY = { description = "S3 secret key", required = true }
AWS_SESSION_TOKEN = { description = "Optional STS token", required = false }
AWS_REGION = { description = "S3 region", required = false }
AWS_DEFAULT_REGION = { description = "Fallback region", required = false }
AWS_ENDPOINT_URL = { description = "Optional endpoint", required = false }"#;

    #[test]
    fn resolves_key_secret_region_token_and_endpoint() {
        let root = TempRoot::new();
        root.write_manifest(FULL_SECRETS);
        let _env = EnvScope::new(&[
            ("AWS_ACCESS_KEY_ID", "AKIAEXAMPLE"),
            ("AWS_SECRET_ACCESS_KEY", "SECRETEXAMPLE"),
            ("AWS_SESSION_TOKEN", "TOKENEXAMPLE"),
            ("AWS_REGION", "eu-central-1"),
            ("AWS_ENDPOINT_URL", "https://repo.slopkit.dev"),
        ]);

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.access_key_id, "AKIAEXAMPLE");
        assert_eq!(creds.secret_access_key, "SECRETEXAMPLE");
        assert_eq!(creds.session_token.as_deref(), Some("TOKENEXAMPLE"));
        assert_eq!(creds.region.as_deref(), Some("eu-central-1"));
        assert_eq!(creds.endpoint.as_deref(), Some("https://repo.slopkit.dev"));
    }

    #[test]
    fn region_defaults_to_us_east_1() {
        let root = TempRoot::new();
        root.write_manifest(FULL_SECRETS);
        let _env = EnvScope::new(&[
            ("AWS_ACCESS_KEY_ID", "AKIAEXAMPLE"),
            ("AWS_SECRET_ACCESS_KEY", "SECRETEXAMPLE"),
        ]);

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.region.as_deref(), Some(DEFAULT_REGION));
        assert_eq!(creds.session_token, None);
        assert_eq!(creds.endpoint, None);
    }

    #[test]
    fn region_falls_back_to_aws_default_region() {
        let root = TempRoot::new();
        root.write_manifest(FULL_SECRETS);
        let _env = EnvScope::new(&[
            ("AWS_ACCESS_KEY_ID", "AKIAEXAMPLE"),
            ("AWS_SECRET_ACCESS_KEY", "SECRETEXAMPLE"),
            ("AWS_DEFAULT_REGION", "us-west-2"),
        ]);

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.region.as_deref(), Some("us-west-2"));
    }

    #[test]
    fn missing_required_uses_exact_error() {
        let root = TempRoot::new();
        root.write_manifest(FULL_SECRETS);
        // Only the access key is present; the `env` provider is selected and the
        // missing secret key becomes the exact missing-secret error.
        let _env = EnvScope::new(&[("AWS_ACCESS_KEY_ID", "AKIAEXAMPLE")]);

        let err = load_s3_credentials(root.path()).expect_err("missing secret");
        assert_eq!(err.message, MISSING_MESSAGE);
    }

    #[test]
    fn absent_manifest_uses_exact_error() {
        let root = TempRoot::new();
        let _env = EnvScope::new(&[]);

        let err = load_s3_credentials(root.path()).expect_err("absent manifest");
        assert_eq!(err.message, NO_MANIFEST_MESSAGE);
    }
}
