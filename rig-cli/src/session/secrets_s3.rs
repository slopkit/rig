//! S3 push credentials for `rig publish` (`scopes.s3`).
//!
//! Ported from `rig/src/lib/secretspec-s3.ts`. The TypeScript uses the secretspec
//! SDK; this uses the native `secretspec` crate's untyped API
//! (`Secrets::load_from` + `set_profile`/`set_scope`/`with_reason` +
//! `resolve_named`). The crate owns provider resolution, so `process.env` and
//! `.env` are never read here directly (TypeScript parity).
//!
//! Only the `keyring` provider is compiled in beyond the built-in `env`/`dotenv`
//! providers, matching the TypeScript provider set without the default
//! provider mega-set. Keyring-stored credentials resolve when the manifest or
//! user-global config selects the keyring provider.

use std::path::Path;

use secretspec::{NamedResolution, ResolvedSecret, SecretSpecError, Secrets};

use crate::core::error::RigError;
use crate::registry::s3::S3Credentials;

const DEFAULT_REGION: &str = "us-east-1";
const NO_MANIFEST_MESSAGE: &str =
    "no secretspec.toml here — publish/push needs a rig workspace with S3 credentials (scopes.s3)";
const MISSING_MESSAGE: &str =
    "secretspec scope s3 is missing AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY";

/// Load S3 push credentials from a rig workspace root via the secretspec crate.
pub fn load_s3_credentials(root: &Path) -> Result<S3Credentials, RigError> {
    let mut spec =
        Secrets::load_from(&root.join("secretspec.toml")).map_err(|e| map_load_error(&e))?;
    spec.set_profile("default");
    spec.set_scope("s3");
    let spec = spec.with_reason("rig publish NAR to S3");

    let (Some(access_key_id), Some(secret_access_key)) = (
        resolve_text(&spec, "AWS_ACCESS_KEY_ID")?,
        resolve_text(&spec, "AWS_SECRET_ACCESS_KEY")?,
    ) else {
        return Err(RigError::new(MISSING_MESSAGE));
    };

    let region = match resolve_text(&spec, "AWS_REGION")? {
        Some(region) => region,
        None => {
            resolve_text(&spec, "AWS_DEFAULT_REGION")?.unwrap_or_else(|| DEFAULT_REGION.to_string())
        }
    };

    Ok(S3Credentials {
        access_key_id,
        secret_access_key,
        session_token: resolve_text(&spec, "AWS_SESSION_TOKEN")?,
        region: Some(region),
        endpoint: resolve_text(&spec, "AWS_ENDPOINT_URL")?,
    })
}

/// Resolve one name on the active scope. Missing and undeclared names are
/// `None`; a genuine provider/configuration failure becomes a `RigError`.
fn resolve_text(spec: &Secrets, name: &str) -> Result<Option<String>, RigError> {
    match spec
        .resolve_named(name)
        .map_err(|e| RigError::new(format_secretspec_error(&e)))?
    {
        NamedResolution::Resolved(secret) => resolved_text(secret),
        NamedResolution::Missing { .. } | NamedResolution::Undeclared => Ok(None),
    }
}

/// A resolved secret is either an inline value or, for `as_path`, a file whose
/// contents hold the value. Empty values count as absent.
fn resolved_text(secret: ResolvedSecret) -> Result<Option<String>, RigError> {
    if secret.as_path {
        let Some(path) = secret.path else {
            return Ok(None);
        };
        let contents = std::fs::read_to_string(&path).map_err(|e| {
            RigError::new(format!("cannot read secretspec value file '{path}': {e}"))
        })?;
        Ok(non_empty(contents))
    } else {
        Ok(secret.value.and_then(non_empty))
    }
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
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
    let first = error
        .to_string()
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    match error {
        SecretSpecError::NoManifest => NO_MANIFEST_MESSAGE.to_string(),
        SecretSpecError::NoProviderConfigured | SecretSpecError::Keyring(_) => {
            format!("secretspec: {first}. Run 'secretspec config global init' or put AWS_* in .env")
        }
        _ => first,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("rig-s3-creds-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp root");
            Self(dir)
        }

        fn write(&self, name: &str, contents: &str) {
            std::fs::write(self.0.join(name), contents).expect("write temp file");
        }

        /// A manifest whose only provider is a `dotenv` provider pointing at this
        /// temp root's `.env`, so no ambient keyring/global config is touched.
        fn write_manifest(&self, secrets: &str) {
            let manifest = format!(
                r#"[project]
name = "rig-s3-creds-test"
revision = "1.0"

[providers]
dotenv = "dotenv://{dotenv}"

[defaults]
providers = ["dotenv"]

[profiles.default]
{secrets}

[scopes.s3]
secrets = ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", "AWS_REGION", "AWS_DEFAULT_REGION", "AWS_ENDPOINT_URL"]
"#,
                dotenv = self.0.join(".env").display(),
            );
            self.write("secretspec.toml", &manifest);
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
        root.write(
            ".env",
            "\
AWS_ACCESS_KEY_ID=AKIAEXAMPLE
AWS_SECRET_ACCESS_KEY=SECRETEXAMPLE
AWS_SESSION_TOKEN=TOKENEXAMPLE
AWS_REGION=eu-central-1
AWS_ENDPOINT_URL=https://repo.slopkit.dev
",
        );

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
        root.write(
            ".env",
            "AWS_ACCESS_KEY_ID=AKIAEXAMPLE\nAWS_SECRET_ACCESS_KEY=SECRETEXAMPLE\n",
        );

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.region.as_deref(), Some(DEFAULT_REGION));
        assert_eq!(creds.session_token, None);
        assert_eq!(creds.endpoint, None);
    }

    #[test]
    fn region_falls_back_to_aws_default_region() {
        let root = TempRoot::new();
        root.write_manifest(FULL_SECRETS);
        root.write(
            ".env",
            "AWS_ACCESS_KEY_ID=AKIAEXAMPLE\nAWS_SECRET_ACCESS_KEY=SECRETEXAMPLE\nAWS_DEFAULT_REGION=us-west-2\n",
        );

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.region.as_deref(), Some("us-west-2"));
    }

    #[test]
    fn missing_required_uses_exact_error() {
        let root = TempRoot::new();
        root.write_manifest(FULL_SECRETS);
        root.write(".env", "AWS_ACCESS_KEY_ID=AKIAEXAMPLE\n");

        let err = load_s3_credentials(root.path()).expect_err("missing secret");
        assert_eq!(err.message, MISSING_MESSAGE);
    }

    #[test]
    fn absent_manifest_uses_exact_error() {
        let root = TempRoot::new();

        let err = load_s3_credentials(root.path()).expect_err("absent manifest");
        assert_eq!(err.message, NO_MANIFEST_MESSAGE);
    }
}
