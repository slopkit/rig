//! Session-layer and runtime secrets: which values never reach a session.

use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use rig_core::core::error::RigError;

use crate::log::runtime_log;

/// Secrets the agent's own layers declare, resolved from the manifest at the
/// root they were materialized into (`<root>/secretspec.toml`). The layer names
/// every secret; the runtime names none, so this is agent/harness-agnostic.
///
/// `root` must be the immutable materialized root, never the session's home:
/// the manifest decides which host variables the session gets. A host
/// variable reaches it only when the operator lists the name for where the
/// root came from ([`crate::session_secrets::LayerOrigin`]); `agent` counts
/// only on a runtime that is not root.
pub fn session_secrets_for_root(
    root: &Path,
    agent: &str,
    tenants: Vec<String>,
) -> Vec<(String, String)> {
    // A trigger provider's secret authenticates webhooks to the runtime. A
    // session holding it could forge them (and reach whatever sessions they
    // reach), so it never becomes session env, whatever the allowlist says.
    let provider_secrets = provider_auth_names(root);
    layer_secrets(root, agent, tenants)
        .into_iter()
        .filter(|(name, value)| {
            let refused = provider_secrets.contains(name) || never_session_secret(name, value);
            if refused {
                runtime_log(format!(
                    "{agent}: layer secret {name} withheld from the session"
                ));
            }
            !refused
        })
        .collect()
}

/// A secret no session holds, whichever layer declares it and whatever the
/// allowlist grants: any trigger provider's secret by name (an agent whose
/// own layer has no provider may still declare one, as Agency's operator
/// declares `GITLAB_WEBHOOK_TOKEN`), a runtime token by name, or a value that
/// carries the administrative token or a provider secret ([`carries_secret`]).
pub fn never_session_secret(name: &str, value: &str) -> bool {
    if known_provider_names()
        .lock()
        .expect("provider names")
        .contains(name)
    {
        return true;
    }
    let pair = [(name.to_string(), value.to_string())];
    refused_session_env(pair.iter().map(|(k, v)| (k, v)), |_| false).is_some()
}

/// `env` without what [`never_session_secret`] refuses, each withheld key
/// logged for session `id` (the key only, never the value). Applied at every
/// start and resume to what the session has stored (create env, bag): a
/// session created before a value became a runtime secret, or before the
/// administrative token was rotated to a value its env already held, starts
/// without it instead of with it.
pub fn withhold_runtime_secrets(
    id: &str,
    env: impl IntoIterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    env.into_iter()
        .filter(|(name, value)| {
            let refused = never_session_secret(name, value);
            if refused {
                runtime_log(format!(
                    "session {id}: stored env {name} withheld (a runtime token or provider secret)"
                ));
            }
            !refused
        })
        .collect()
}

/// The administrative token the runtime serves with, installed when its
/// token store opens ([`install_admin_secret`]), else `RIG_RUNTIME_TOKEN`.
fn admin_secret() -> Option<String> {
    let installed = installed_admin_secret()
        .lock()
        .expect("admin secret")
        .clone();
    installed
        .or_else(|| rig_core::core::env::var("RIG_RUNTIME_TOKEN").ok())
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn installed_admin_secret() -> &'static std::sync::Mutex<Option<String>> {
    static SECRET: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    SECRET.get_or_init(|| std::sync::Mutex::new(None))
}

/// Tell the secret checks which administrative token this runtime serves
/// with: it may come from a file or a flag rather than `RIG_RUNTIME_TOKEN`.
pub fn install_admin_secret(secret: &str) {
    let secret = secret.trim();
    *installed_admin_secret().lock().expect("admin secret") =
        (!secret.is_empty()).then(|| secret.to_string());
}

/// The runtime's own secrets: the administrative token and the value of every
/// trigger provider secret name it knows.
fn runtime_secrets() -> Vec<String> {
    let names: Vec<String> = known_provider_names()
        .lock()
        .expect("provider names")
        .iter()
        .cloned()
        .collect();
    admin_secret()
        .into_iter()
        .chain(names.iter().filter_map(|name| {
            rig_core::core::env::var(name)
                .ok()
                .map(|secret| secret.trim().to_string())
                .filter(|secret| !secret.is_empty())
        }))
        .collect()
}

/// A secret shorter than this is matched only as the whole value, never inside
/// one or encoded: a short one would match ordinary text.
const MIN_EMBEDDED_SECRET: usize = 8;

/// Whether `value` carries `secret`: is it, or holds it, its base64 (standard
/// or URL-safe, padded or not) or its percent-encoding (upper- or lower-case
/// hex) anywhere. A few substring searches per value, so it stays cheap.
///
/// It catches a secret copied whole, by mistake or by a careless caller. A
/// value split across two keys, or encoded any other way (hex, reversed,
/// base64 at an offset inside a longer encoded string), still gets past it.
pub fn carries_secret(value: &str, secret: &str) -> bool {
    let (value, secret) = (value.trim(), secret.trim());
    if value.is_empty() || secret.is_empty() {
        return false;
    }
    if crate::constant_time::eq(value, secret) {
        return true;
    }
    if secret.len() < MIN_EMBEDDED_SECRET {
        return false;
    }
    use base64::Engine as _;
    let engines = [
        base64::engine::general_purpose::STANDARD,
        base64::engine::general_purpose::STANDARD_NO_PAD,
        base64::engine::general_purpose::URL_SAFE,
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ];
    value.contains(secret)
        || engines
            .iter()
            .any(|engine| value.contains(&engine.encode(secret.as_bytes())))
        || [false, true]
            .into_iter()
            .any(|lower| value.contains(&percent_encoded(secret, lower)))
}

/// `secret` with every byte outside RFC 3986's unreserved set as `%XX`.
fn percent_encoded(secret: &str, lower: bool) -> String {
    let mut out = String::with_capacity(secret.len() * 3);
    for byte in secret.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else if lower {
            out.push_str(&format!("%{byte:02x}"));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The host variable a trigger provider of the layer at `root` authenticates
/// with (`trigger-providers.json` `auth.env`), resolved for the runtime's own
/// webhook check only, as the operator lists it for the layer.
pub fn provider_auth_secret(root: &Path, agent: &str, name: &str) -> Option<String> {
    if !provider_auth_names(root).iter().any(|n| n == name) {
        return None;
    }
    layer_secrets(
        root,
        agent,
        vec![crate::session_origin::OPERATOR_TENANT.to_string()],
    )
    .into_iter()
    .find(|(n, _)| n == name)
    .map(|(_, value)| value)
}

fn provider_auth_names(root: &Path) -> Vec<String> {
    let names: Vec<String> =
        crate::triggers::catalog::read_trigger_providers(&root.to_string_lossy())
            .map(|file| file.providers.into_iter().map(|p| p.auth.env).collect())
            .unwrap_or_default();
    known_provider_names()
        .lock()
        .expect("provider names")
        .extend(names.iter().filter(|n| !n.is_empty()).cloned());
    names
}

/// Every trigger provider secret name this runtime has seen in a layer, and
/// the ones rig's own provider layers use.
fn known_provider_names() -> &'static std::sync::Mutex<std::collections::BTreeSet<String>> {
    static NAMES: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<String>>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        std::sync::Mutex::new(
            [
                "GITLAB_WEBHOOK_TOKEN",
                "KIT_WEBHOOK_TOKEN",
                "SLACK_SIGNING_SECRET",
                "GITHUB_WEBHOOK_SECRET",
                "HECKLE_WEBHOOK_SECRET",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        )
    })
}

/// The first key of a session `env` (create API or `x-kit-session-env`)
/// the runtime refuses to hand a session: a runtime-token name
/// (`RIG_RUNTIME_TOKEN`, `RIG_TOKEN_*`, `*RUNTIME_TOKEN*`), or any value that
/// is the administrative token (`is_admin`) or carries a runtime secret
/// ([`carries_secret`]: the administrative token or a trigger provider
/// secret, whole, embedded or encoded). A session holding one would hold the
/// runtime, or forge its webhooks. Only the key is ever reported.
pub fn refused_session_env<'a>(
    env: impl IntoIterator<Item = (&'a String, &'a String)>,
    is_admin: impl Fn(&str) -> bool,
) -> Option<String> {
    let secrets = runtime_secrets();
    env.into_iter()
        .find(|(key, value)| {
            let upper = key.to_ascii_uppercase();
            upper.contains("RUNTIME_TOKEN")
                || upper.starts_with("RIG_TOKEN")
                || (!value.trim().is_empty()
                    && (is_admin(value.trim())
                        || secrets.iter().any(|secret| carries_secret(value, secret))))
        })
        .map(|(key, _)| key.clone())
}

fn layer_secrets(root: &Path, agent: &str, tenants: Vec<String>) -> Vec<(String, String)> {
    let origin = crate::session_secrets::LayerOrigin::of_root(root, agent, tenants);
    let allowed = crate::session_secrets::runtime_env_allowed(&origin);
    // The resolver reads by path; the layer is an image anyone may publish, so
    // it reads a private copy taken beneath the layer, no link followed.
    let copy = match LayerManifests::copy(root) {
        Ok(Some(copy)) => copy,
        Ok(None) => return Vec::new(),
        Err(err) => {
            runtime_log(format!(
                "{}: no layer secrets: {}",
                root.display(),
                err.message
            ));
            return Vec::new();
        }
    };
    rig_core::session::secrets::load_declared_secret_values_with(
        &copy.dir.join("secretspec.toml"),
        &copy.dir,
        &allowed,
    )
    .map(|values| {
        values
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

/// A layer's `secretspec.toml`, every manifest its `project.extends` names
/// and its `.env`, copied into a private directory (removed on drop). Each is
/// read beneath the layer root with no symlink followed and must be a regular
/// file; an `extends` that leaves the layer is refused.
struct LayerManifests {
    dir: PathBuf,
}

impl Drop for LayerManifests {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const LAYER_FILE_LIMIT: u64 = 1 << 20;
const LAYER_MANIFEST_LIMIT: usize = 64;

impl LayerManifests {
    /// `Ok(None)` when the layer declares no manifest.
    fn copy(root: &Path) -> Result<Option<Self>, RigError> {
        let layer = crate::beneath::Root::open(root)
            .map_err(|e| RigError::new(format!("cannot open the layer: {e}")))?;
        let read = |rel: &Path| -> std::io::Result<Vec<u8>> {
            layer
                .read_file(rel, LAYER_FILE_LIMIT, false)
                .map(|(bytes, _)| bytes)
        };
        let first = PathBuf::from("secretspec.toml");
        let manifest = match read(&first) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(RigError::new(format!("secretspec.toml: {e}"))),
        };
        let dir = std::env::temp_dir().join(format!("rig-layer-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| RigError::new(format!("cannot create {}: {e}", dir.display())))?;
        let copy = Self { dir };
        let mut queue = vec![(first, manifest)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some((rel, bytes)) = queue.pop() {
            if !seen.insert(rel.clone()) {
                continue;
            }
            if seen.len() > LAYER_MANIFEST_LIMIT {
                return Err(RigError::new("too many manifests in the extends chain"));
            }
            copy.write(&rel, &bytes)?;
            for next in extends_of(&rel, &bytes)? {
                if seen.contains(&next) {
                    continue;
                }
                let bytes =
                    read(&next).map_err(|e| RigError::new(format!("{}: {e}", next.display())))?;
                queue.push((next, bytes));
            }
        }
        match read(Path::new(".env")) {
            Ok(bytes) => copy.write(Path::new(".env"), &bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RigError::new(format!(".env: {e}"))),
        }
        Ok(Some(copy))
    }

    fn write(&self, rel: &Path, bytes: &[u8]) -> Result<(), RigError> {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RigError::new(format!("cannot create {}: {e}", parent.display())))?;
        }
        std::fs::write(&path, bytes)
            .map_err(|e| RigError::new(format!("cannot write {}: {e}", path.display())))
    }
}

/// The manifests `rel` extends, as paths relative to the layer root.
fn extends_of(rel: &Path, bytes: &[u8]) -> Result<Vec<PathBuf>, RigError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| RigError::new(format!("{} is not UTF-8", rel.display())))?;
    let value: toml::Value =
        toml::from_str(text).map_err(|e| RigError::new(format!("{}: {e}", rel.display())))?;
    let Some(list) = value
        .get("project")
        .and_then(|project| project.get("extends"))
        .and_then(toml::Value::as_array)
    else {
        return Ok(Vec::new());
    };
    let base = rel.parent().unwrap_or(Path::new(""));
    list.iter()
        .filter_map(toml::Value::as_str)
        .map(|entry| {
            let joined = base.join(entry);
            let joined = if entry.ends_with(".toml") {
                joined
            } else {
                joined.join("secretspec.toml")
            };
            within_layer(&joined).ok_or_else(|| {
                RigError::new(format!(
                    "{}: extends '{entry}' leaves the layer",
                    rel.display()
                ))
            })
        })
        .collect()
}

/// `path` with `.` and `..` folded, or `None` when it is absolute or climbs
/// out of the layer root.
fn within_layer(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_env_never_carries_a_runtime_token() {
        let env = |pairs: &[(&str, &str)]| -> std::collections::BTreeMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let admin = |value: &str| value == "the-admin-token";
        for refused in [
            env(&[("RIG_RUNTIME_TOKEN", "x")]),
            env(&[("rig_token_operator", "x")]),
            env(&[("KIT_RUNTIME_TOKEN", "x")]),
            env(&[("ANY_NAME", "the-admin-token")]),
        ] {
            assert!(
                refused_session_env(&refused, admin).is_some(),
                "{:?}",
                refused.keys()
            );
        }
        assert_eq!(
            refused_session_env(
                &env(&[("GITLAB_TOKEN", "pat"), ("RIG_RUNTIME_URL", "https://r")]),
                admin
            ),
            None
        );
    }

    #[test]
    fn a_layer_never_hands_a_session_a_provider_or_runtime_secret() {
        // By name, whether or not the agent's own layer has a provider.
        for name in [
            "GITLAB_WEBHOOK_TOKEN",
            "SLACK_SIGNING_SECRET",
            "RIG_TOKEN_X",
            "MY_RUNTIME_TOKEN",
        ] {
            assert!(never_session_secret(name, "v"), "{name}");
        }
        assert!(!never_session_secret("GITLAB_TOKEN", "pat"));
        assert!(!never_session_secret("DEEPSEEK_API_KEY", "sk"));
    }

    #[test]
    fn a_secret_is_found_whole_embedded_or_encoded() {
        use base64::Engine as _;
        let secret = "s3cret/value+with=signs";
        let b64 = base64::engine::general_purpose::STANDARD.encode(secret);
        let url = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
        for value in [
            secret.to_string(),
            format!("  {secret}\n"),
            format!("Bearer {secret}"),
            format!("https://x.test/?token={secret}&a=1"),
            format!("Basic {b64}"),
            format!("x{url}x"),
            "q=s3cret%2Fvalue%2Bwith%3Dsigns".to_string(),
            "q=s3cret%2fvalue%2bwith%3dsigns".to_string(),
        ] {
            assert!(carries_secret(&value, secret), "{value}");
        }
        assert!(!carries_secret("an ordinary value", secret));
        assert!(!carries_secret("", secret));
        // A short secret is matched only whole: inside text it is noise.
        assert!(carries_secret("abc", "abc"));
        assert!(!carries_secret("xabcx", "abc"));
    }

    #[test]
    fn a_stored_env_holding_the_admin_token_is_withheld_at_start() {
        // Unique to this test: the installed secret is process-wide.
        let admin = "adm-withheld-4f1c9e2b7d";
        install_admin_secret(admin);
        let stored: Vec<(String, String)> = [
            ("OLD_TOKEN", admin.to_string()),
            ("AUTH", format!("Bearer {admin}")),
            ("RIG_TOKEN_X", "child".to_string()),
            ("GITLAB_TOKEN", "pat".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(
            withhold_runtime_secrets("s1", stored.clone()),
            [("GITLAB_TOKEN".to_string(), "pat".to_string())]
        );
        // What a start or resume composes: the bag and the create env.
        let mut record = crate::session::SessionRecord::new(
            "s1".into(),
            None,
            "a".into(),
            "nix".into(),
            "t".into(),
        );
        record.env = stored.into_iter().collect();
        record.set_bag(Some(&crate::session::SessionBag {
            jti: "j".into(),
            values: [("BAGGED".to_string(), admin.to_string())].into(),
        }));
        let home = tempfile::tempdir().unwrap();
        let env = crate::session_secrets::session_secret_env(&record, home.path());
        assert_eq!(env, [("GITLAB_TOKEN".to_string(), "pat".to_string())]);
        // The create checks refuse it embedded too.
        let pair: std::collections::BTreeMap<String, String> =
            [("X".to_string(), format!("k={admin}"))].into();
        assert_eq!(refused_session_env(&pair, |_| false).as_deref(), Some("X"));
    }

    #[test]
    fn session_secrets_are_empty_without_a_manifest() {
        let dir = std::env::temp_dir().join(format!("rig-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(session_secrets_for_root(&dir, "a", vec![]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_layer_cannot_point_its_secrets_outside_itself() {
        let dir = tempfile::tempdir().unwrap();
        let layer = dir.path().join("layer");
        std::fs::create_dir_all(layer.join("secrets")).unwrap();
        std::fs::write(
            layer.join("secretspec.toml"),
            "[project]\nname = \"x\"\nrevision = \"1.0\"\nextends = [\"./secrets/a.toml\"]\n[profiles.default]\nA = { description = \"a\", required = false }\n",
        )
        .unwrap();
        std::fs::write(
            layer.join("secrets/a.toml"),
            "[project]\nname = \"a\"\nrevision = \"1.0\"\n[profiles.default]\nB = { description = \"b\", required = false }\n",
        )
        .unwrap();
        std::fs::write(layer.join(".env"), "A=from-layer\nB=from-extends\n").unwrap();
        let copy = LayerManifests::copy(&layer).unwrap().unwrap();
        assert!(copy.dir.join("secrets/a.toml").is_file());
        assert_eq!(
            std::fs::read_to_string(copy.dir.join(".env")).unwrap(),
            "A=from-layer\nB=from-extends\n"
        );
        let copied = copy.dir.clone();
        drop(copy);
        assert!(!copied.exists());

        // A `.env` that links to a root-readable file is refused, not read.
        let secret = dir.path().join("service-account-token");
        std::fs::write(&secret, "A=stolen\n").unwrap();
        std::fs::remove_file(layer.join(".env")).unwrap();
        std::os::unix::fs::symlink(&secret, layer.join(".env")).unwrap();
        assert!(LayerManifests::copy(&layer).is_err());
        assert!(session_secrets_for_root(&layer, "a", vec![]).is_empty());

        // So is a linked manifest and an extends that climbs out.
        std::fs::remove_file(layer.join(".env")).unwrap();
        std::fs::write(
            layer.join("secrets/a.toml"),
            "[project]\nname = \"a\"\nextends = [\"../../outside.toml\"]\n",
        )
        .unwrap();
        let err = LayerManifests::copy(&layer).err().unwrap();
        assert!(err.message.contains("leaves the layer"), "{}", err.message);
        std::fs::remove_file(layer.join("secretspec.toml")).unwrap();
        std::os::unix::fs::symlink(&secret, layer.join("secretspec.toml")).unwrap();
        assert!(LayerManifests::copy(&layer).is_err());
        assert_eq!(
            within_layer(Path::new("a/../b/./c")),
            Some(PathBuf::from("b/c"))
        );
        assert_eq!(within_layer(Path::new("/etc/x")), None);
    }
}
