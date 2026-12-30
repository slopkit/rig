//! Which files never leave the machine, whatever is in them, and which do
//! not because of what is in them.
//!
//! A file that is left out by mistake costs the origins of its lines. One that
//! is sent by mistake shows a secret to everybody in the Thread. So names and
//! shapes that are nearly always a secret count as one.

use std::sync::LazyLock;

use regex::bytes::Regex;

/// Kinds of keys whose shape cannot be anything else. Not here: passwords in
/// addresses and tokens like `eyJ…`, which are mostly examples in code.
const SHAPES: [&str; 22] = [
    r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY( BLOCK)?-----",
    r"\bAGE-SECRET-KEY-1[0-9A-Z]{50}",
    // Pile and Rig.
    r"\bpile_[a-z]+_[A-Za-z0-9_-]{30}",
    r"\brigjwt1\.[A-Za-z0-9_.-]{20}",
    // Forges and registries.
    r"\bgh[pousr]_[A-Za-z0-9]{36}|\bgithub_pat_[A-Za-z0-9_]{60}",
    r"\bgl(pat|ptt|dt|rt|cbt|ft|soat|agent|imt|oas|ffct)-[A-Za-z0-9_.-]{20}",
    r"\bnpm_[A-Za-z0-9]{36}\b",
    r"\bpypi-AgE[A-Za-z0-9_-]{50}",
    r"\bcio[A-Za-z0-9]{32}\b",
    r"\bdckr_(pat|oat)_[A-Za-z0-9_-]{20}",
    r"(?m)^\s*(//\S+:)?_(auth|authToken|password)\s*=\s*[A-Za-z0-9+/_-]{8}",
    // Clouds.
    r"\b(AKIA|ASIA)[0-9A-Z]{16}\b",
    r#"(?i)\baws_secret_access_key["']?\s*[:=]\s*["']?[A-Za-z0-9/+]{40}\b"#,
    r"\bAIza[0-9A-Za-z_-]{35}",
    r"\bdo[por]_v1_[0-9a-f]{64}",
    r"\bhv[sb]\.[A-Za-z0-9_-]{24}",
    // Models.
    r"\bsk-ant-[A-Za-z0-9_-]{30}|\bsk-(proj|svcacct|admin)-[A-Za-z0-9_-]{30}|\bsk-or-v1-[0-9a-f]{40}|\bsk-[A-Za-z0-9]{32}",
    r"\b(gsk_|xai-|pplx-|hf_)[A-Za-z0-9]{32}",
    // Messages and money.
    r"\bxox[abeprs]-[A-Za-z0-9-]{20}|\bxapp-[0-9]-[A-Za-z0-9-]{20}|\bhooks\.slack\.com/services/T[A-Z0-9]+/B[A-Z0-9]+/[A-Za-z0-9]{20}",
    r"\bSG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}",
    r"\b[rs]k_live_[A-Za-z0-9]{20}",
    r"\bwhsec_[A-Za-z0-9+/]{24}",
];

#[allow(clippy::expect_used)]
static SHAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&SHAPES.map(|s| format!("(?-u:{s})")).join("|")).expect("the patterns are fixed"));

/// Files that programs keep passwords and keys in.
const NAMES: [&str; 10] = [
    ".netrc",
    "_netrc",
    ".pgpass",
    ".git-credentials",
    ".pypirc",
    ".htpasswd",
    ".vault-token",
    ".dev.vars",
    ".terraformrc",
    "credentials.tfrc.json",
];
const ENDS: [&str; 12] =
    [".pem", ".key", ".p8", ".p12", ".pfx", ".ppk", ".jks", ".keystore", ".kdbx", ".agekey", ".tfstate", ".tfstate.backup"];
/// Names that say nothing without their directory.
const PATHS: [&str; 6] =
    [".aws/credentials", ".docker/config.json", ".kube/config", ".cargo/credentials", ".cargo/credentials.toml", ".config/gh/hosts.yml"];
const EXAMPLES: [&str; 6] = ["example", "examples", "sample", "template", "dist", "defaults"];

/// `.env`, private keys and the like, but not their examples.
pub fn name(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    let example = EXAMPLES.iter().any(|e| name.ends_with(e));
    let env = name == ".env" || name.ends_with(".env") || [".env.", ".env-", ".env_"].iter().any(|e| name.starts_with(e));
    let ssh = name.starts_with("id_") && ["_rsa", "_dsa", "_ecdsa", "_ed25519", "_sk"].iter().any(|e| name.ends_with(e));
    env && !example
        || ssh
        || NAMES.contains(&name)
        || ENDS.iter().any(|e| name.ends_with(e))
        || PATHS.iter().any(|p| path.strip_suffix(p).is_some_and(|before| before.is_empty() || before.ends_with('/')))
}

pub fn contents(data: &[u8]) -> bool {
    SHAPE.is_match(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_hold_secrets_are_known_by_name() {
        for p in [
            "a/.env",
            ".env.local",
            ".env-prod",
            ".env_x",
            "prod.env",
            "tls/server.key",
            "x/id_ed25519",
            "id_ed25519_sk",
            "id_rsa",
            ".netrc",
            "a.PEM",
            "home/.aws/credentials",
            ".docker/config.json",
            "infra/terraform.tfstate",
            "infra/terraform.tfstate.backup",
            "k.ppk",
            ".vault-token",
        ] {
            assert!(name(p), "{p}");
        }
        for p in [
            ".env.example",
            ".env-sample",
            "env.rs",
            "src/key.rs",
            "id_rsa.pub",
            "environment",
            ".envrc",
            "keys/readme.md",
            "src/config.json",
            "docker/config.json",
            "aws/credentials.rs",
            "id_generator.rs",
            "user_id_rsa.rs",
            "x.aws/credentials",
            "main.tf",
        ] {
            assert!(!name(p), "{p}");
        }
    }

    #[test]
    fn keys_are_known_by_their_shape() {
        // Put together here, so that no scanner takes this file for a leak.
        let (a, d) = (|n: usize| "aB3dE5gH1".repeat(9)[..n].to_owned(), |n: usize| "0a1b2c3d4e5f".repeat(9)[..n].to_owned());
        for (start, rest) in [
            ("x = \"AKIA", "ABCDEFGHIJKLMNOP\"".to_owned()),
            ("-----BEGIN PGP PRIVATE", " KEY BLOCK-----".into()),
            ("-----BEGIN OPENSSH PRIVATE", " KEY-----".into()),
            ("-----BEGIN PRIVATE", " KEY-----".into()),
            ("glrt-", a(20)),
            ("glpat-", a(20)),
            ("sk-", d(32)),
            ("sk-proj-", a(40)),
            ("AIza", a(35)),
            ("hf_", a(34)),
            ("dop_v1_", d(64)),
            ("cio", a(32)),
            ("//registry.npmjs.org/:_authToken=", a(20)),
            ("https://hooks.slack.com/services", format!("/T0AB/B0CD/{}", a(24))),
            ("aws_secret_access_key = ", a(40)),
            ("pile_turn_", a(40)),
            ("rk_live_", a(24)),
        ] {
            assert!(contents(format!("first\nkey {start}{rest}\n").as_bytes()) || contents(format!("{start}{rest}").as_bytes()), "{start}");
        }
        for plain in [
            "skill sk-ant pile_model glpat-",
            "//registry.npmjs.org/:_authToken=${NPM_TOKEN}",
            "<div class=\"sk-loading-spinner-container-element-of-the-page\">",
            "-----BEGIN PUBLIC KEY-----",
            "-----BEGIN CERTIFICATE-----",
            "socio economic",
            "let aws_secret_access_key = env(\"AWS_SECRET_ACCESS_KEY\");",
        ] {
            assert!(!contents(plain.as_bytes()), "{plain}");
        }
    }
}
