//! S3 push credentials for `rig publish` (`scopes.s3`).
//!
//! Ported from `rig/src/lib/secretspec-s3.ts`. The TypeScript uses the secretspec
//! SDK (keyring provider first, then `dotenv://<root>/.env`). The Rust
//! `secretspec` crate exposes the same concepts (`Secrets::load_from` plus
//! `set_scope`/`set_profile`/`set_provider`), but pulls a large tree (tokio,
//! keyring, rsa, pgp, …) and its provider/error semantics differ from the SDK
//! builder this mirrors. Phase 4 reads `${root}/.env` directly; keyring-stored
//! credentials are deferred until the crate is adopted. Never reads
//! `process.env` (TypeScript parity).

use std::collections::BTreeMap;
use std::path::Path;

use crate::core::error::RigError;
use crate::registry::s3::S3Credentials;

const DEFAULT_REGION: &str = "us-east-1";
const NO_MANIFEST_MESSAGE: &str =
    "no secretspec.toml here — publish/push needs a rig workspace with S3 credentials (scopes.s3)";
const MISSING_MESSAGE: &str =
    "secretspec scope s3 is missing AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY";

/// Load S3 push credentials from a rig workspace root.
pub fn load_s3_credentials(root: &Path) -> Result<S3Credentials, RigError> {
    let manifest = root.join("secretspec.toml");
    let dotenv = root.join(".env");
    if !manifest.is_file() && !dotenv.is_file() {
        return Err(RigError::new(NO_MANIFEST_MESSAGE));
    }

    let values = read_dotenv(&dotenv);
    let (Some(access_key_id), Some(secret_access_key)) = (
        non_empty(&values, "AWS_ACCESS_KEY_ID"),
        non_empty(&values, "AWS_SECRET_ACCESS_KEY"),
    ) else {
        return Err(RigError::new(MISSING_MESSAGE));
    };

    let region = non_empty(&values, "AWS_REGION")
        .or_else(|| non_empty(&values, "AWS_DEFAULT_REGION"))
        .unwrap_or_else(|| DEFAULT_REGION.to_string());

    Ok(S3Credentials {
        access_key_id,
        secret_access_key,
        session_token: non_empty(&values, "AWS_SESSION_TOKEN"),
        region: Some(region),
        endpoint: non_empty(&values, "AWS_ENDPOINT_URL"),
    })
}

fn read_dotenv(path: &Path) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return values;
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        values.insert(key.to_string(), unquote(value.trim()));
    }
    values
}

fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    let quoted = bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''));
    if quoted {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn non_empty(values: &BTreeMap<String, String>, name: &str) -> Option<String> {
    values.get(name).filter(|value| !value.is_empty()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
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

        fn write_manifest(&self) {
            self.write(
                "secretspec.toml",
                "[scopes.s3]\nsecrets = [\"AWS_ACCESS_KEY_ID\"]\n",
            );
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

    #[test]
    fn parses_dotenv_credentials() {
        let root = TempRoot::new();
        root.write_manifest();
        root.write(
            ".env",
            "\
# publish creds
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
        root.write_manifest();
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
        root.write_manifest();
        root.write(
            ".env",
            "AWS_ACCESS_KEY_ID=AKIAEXAMPLE\nAWS_SECRET_ACCESS_KEY=SECRETEXAMPLE\nAWS_DEFAULT_REGION=us-west-2\n",
        );

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.region.as_deref(), Some("us-west-2"));
    }

    #[test]
    fn quoted_values_are_unquoted() {
        let root = TempRoot::new();
        root.write_manifest();
        root.write(
            ".env",
            "AWS_ACCESS_KEY_ID=\"AKIAEXAMPLE\"\nAWS_SECRET_ACCESS_KEY='SECRETEXAMPLE'\n",
        );

        let creds = load_s3_credentials(root.path()).expect("credentials");
        assert_eq!(creds.access_key_id, "AKIAEXAMPLE");
        assert_eq!(creds.secret_access_key, "SECRETEXAMPLE");
    }

    #[test]
    fn missing_credentials_uses_exact_error() {
        let root = TempRoot::new();
        root.write_manifest();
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
