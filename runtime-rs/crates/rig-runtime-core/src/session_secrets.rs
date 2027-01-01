//! The secrets a session's processes see, in one precedence order, and the
//! ones that become files instead of env.
//!
//! Lowest to highest: runner-level secrets (what the agent's layers declare in
//! secretspec, resolved from the workspace `.env` and the runner's env), the
//! creating token's bag, then the create-time `env`. Context env and fixed
//! values sit above, where each surface builds its env.
//!
//! Runner-level secrets come from the manifest at the session's materialized
//! root ([`layer_root`]), an immutable store path, never the home the agent
//! writes. A host variable fills one only when the operator lists its name for
//! the agent in `RIG_AGENT_RUNTIME_SECRETS` ([`runtime_env_allowed`]).
//!
//! A layer may declare a secret as a file
//! (`secrets.CODEX_AUTH = { file = ".codex/auth.json"; mode = "0600"; }`).
//! Materialize writes those to `secretFiles.json` next to `secretspec.toml`.
//! The winning value is written to `$HOME/<file>` at start and resume and is
//! not exported as an env var.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use rig_core::core::error::RigError;
use serde::Deserialize;

use crate::harness_runner::session_secrets_for_root;
use crate::log::runtime_log;
use crate::session::SessionRecord;

/// The materialized declaration of file secrets, at the agent root.
pub const SECRET_FILES_JSON: &str = "secretFiles.json";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SecretFile {
    /// Path under `$HOME`.
    pub file: String,
    /// Octal permission bits, `0600` by default.
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "0600".into()
}

/// The operator's list of host variables a session may get:
/// `RIG_AGENT_RUNTIME_SECRETS="KEY=NAME,NAME;KEY=NAME"`. Deploy
/// configuration: the runtime reads it from its own environment, which no
/// session writes.
///
/// A `KEY` is `[TENANT|]REPO[@sha256:<hex>]` ([`crate::session_origin`]):
/// who created the session and where its layer was pulled from, never what
/// the client called the agent. `label:agency|repo.slopkit.dev/agency-*`
/// gives the names to sessions of an `agency-…` image that a token under the
/// `agency` root created; another tenant running the same image gets none.
/// A root runtime needs the tenant on every key and refuses bare agent
/// names. `*` alone gives the names to every session of every tenant: a root
/// runtime takes it only with [`RUNTIME_SECRETS_ALL_ENV`] `=1`.
pub const RUNTIME_SECRETS_ENV: &str = "RIG_AGENT_RUNTIME_SECRETS";

/// `1` lets a root runtime honour `*=` in [`RUNTIME_SECRETS_ENV`]: the names
/// then reach every tenant's sessions.
pub const RUNTIME_SECRETS_ALL_ENV: &str = "RIG_AGENT_RUNTIME_SECRETS_ALL_TENANTS";

pub use crate::session_origin::{session_tenants, LayerOrigin};

/// The tenants of `session` ([`session_tenants`]).
pub fn tenants_of_session(session: &SessionRecord) -> Vec<String> {
    session_tenants(
        session.token_jti.as_deref(),
        session.creator_token.as_deref(),
        session.trigger_key.as_deref(),
    )
}

/// Whether a layer-declared name may be filled from the runtime's
/// environment for a layer of `origin`. Unset, a root runtime (shared by
/// tenants) admits none and a runtime that is not root (one user's machine)
/// admits every one.
pub fn runtime_env_allowed(origin: &LayerOrigin) -> impl Fn(&str) -> bool {
    let list = rig_core::core::env::var(RUNTIME_SECRETS_ENV).ok();
    let all = rig_core::core::env::var(RUNTIME_SECRETS_ALL_ENV)
        .ok()
        .as_deref()
        == Some("1");
    let admitted = allowed_names(
        list.as_deref(),
        origin,
        crate::session_ns::runtime_is_root(),
        all,
    );
    move |name: &str| admitted.as_ref().is_none_or(|names| names.contains(name))
}

/// Refuse a [`RUNTIME_SECRETS_ENV`] a root runtime would misread: `*` without
/// the opt-in, a key without a tenant, bare agent names, malformed keys.
/// `main` calls it at start.
pub fn check_runtime_secrets_config() -> Result<(), RigError> {
    if !crate::session_ns::runtime_is_root() {
        return Ok(());
    }
    let Ok(list) = rig_core::core::env::var(RUNTIME_SECRETS_ENV) else {
        return Ok(());
    };
    let all = rig_core::core::env::var(RUNTIME_SECRETS_ALL_ENV)
        .ok()
        .as_deref()
        == Some("1");
    check_entries(&list, all)
}

fn check_entries(list: &str, all: bool) -> Result<(), RigError> {
    for entry in list.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let Some((key, names)) = entry.split_once('=') else {
            return Err(RigError::new(format!(
                "{RUNTIME_SECRETS_ENV}: '{entry}' is not KEY=NAME,NAME"
            )));
        };
        let key = key.trim();
        if key == "*" {
            if !all {
                return Err(RigError::new(format!(
                    "{RUNTIME_SECRETS_ENV}: '*' gives the names to every tenant's sessions; a root runtime takes it only with {RUNTIME_SECRETS_ALL_ENV}=1"
                )));
            }
        } else {
            crate::session_origin::OriginKey::parse(key, true)
                .map_err(|why| RigError::new(format!("{RUNTIME_SECRETS_ENV}: {why}")))?;
        }
        if let Some(bad) = names
            .split(',')
            .map(str::trim)
            .find(|n| !n.is_empty() && !crate::token_bags::valid_secret_name(n))
        {
            return Err(RigError::new(format!(
                "{RUNTIME_SECRETS_ENV}: '{bad}' is not a variable name"
            )));
        }
    }
    Ok(())
}

/// The names `list` admits for `origin`; `None` admits every name.
fn allowed_names(
    list: Option<&str>,
    origin: &LayerOrigin,
    root: bool,
    all: bool,
) -> Option<BTreeSet<String>> {
    let Some(list) = list else {
        return if root { Some(BTreeSet::new()) } else { None };
    };
    let mut names = BTreeSet::new();
    for entry in list.split(';') {
        let Some((key, listed)) = entry.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let matched = if key == "*" {
            !root || all
        } else {
            crate::session_origin::OriginKey::parse(key, root)
                .is_ok_and(|key| key.matches(origin, root))
        };
        if matched {
            names.extend(
                listed
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string),
            );
        }
    }
    Some(names)
}

/// Where the session's layer manifest (`secretspec.toml`, `secretFiles.json`)
/// lives: its materialized root. A session recorded without one falls back to
/// its home only on a runtime that is not root; a root runtime then reads none.
pub fn layer_root(session: &SessionRecord, home: &Path) -> Option<PathBuf> {
    if let Some(path) = session
        .fs
        .as_ref()
        .and_then(|fs| fs.materialize_path.as_ref())
    {
        return Some(PathBuf::from(path));
    }
    (!crate::session_ns::runtime_is_root()).then(|| home.to_path_buf())
}

/// File secrets the agent declares, by name, from its materialized root. A
/// missing file declares none; an unreadable one is logged and declares none.
pub fn secret_files(root: &Path) -> BTreeMap<String, SecretFile> {
    let path = root.join(SECRET_FILES_JSON);
    let Ok(text) = crate::beneath::read_home_text(root, SECRET_FILES_JSON) else {
        return BTreeMap::new();
    };
    match serde_json::from_str(&text) {
        Ok(files) => files,
        Err(e) => {
            runtime_log(format!(
                "{} is invalid ({e}); no file secrets",
                path.display()
            ));
            BTreeMap::new()
        }
    }
}

/// Set `key` in an ordered env pair list, replacing the earlier source's value.
pub(crate) fn set_env(env: &mut Vec<(String, String)>, key: &str, value: &str) {
    match env.iter_mut().find(|(k, _)| k == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => env.push((key.to_string(), value.to_string())),
    }
}

/// Runner-level secrets, then the bag, then create-time env, as pairs in that
/// order of precedence (later wins). File secrets are left out.
pub fn session_secret_env(session: &SessionRecord, home: &Path) -> Vec<(String, String)> {
    let root = layer_root(session, home);
    let files = root.as_deref().map(secret_files).unwrap_or_default();
    let mut env: Vec<(String, String)> = root
        .as_deref()
        .map(|root| session_secrets_for_root(root, &session.agent, tenants_of_session(session)))
        .unwrap_or_default();
    for (key, value) in session.secret_env() {
        set_env(&mut env, &key, &value);
    }
    env.retain(|(key, _)| !files.contains_key(key));
    crate::harness_runner::withhold_runtime_secrets(&session.id, env)
}

/// Write every declared file secret that has a value into `home`. A secret
/// with no value in any source is skipped; one whose path escapes the home or
/// crosses a symlink is refused and logged by name.
pub fn write_secret_files(session: &SessionRecord, home: &Path) {
    let Some(root) = layer_root(session, home) else {
        return;
    };
    let files = secret_files(&root);
    if files.is_empty() {
        return;
    }
    let mut values: BTreeMap<String, String> =
        session_secrets_for_root(&root, &session.agent, tenants_of_session(session))
            .into_iter()
            .collect();
    values.extend(crate::harness_runner::withhold_runtime_secrets(
        &session.id,
        session.secret_env(),
    ));
    for (name, spec) in files {
        let Some(value) = values.get(&name) else {
            continue;
        };
        if let Err(err) = write_one(home, &spec, value) {
            runtime_log(format!(
                "session {}: file secret {name} not written: {}",
                session.id, err.message
            ));
        }
    }
}

impl crate::sessions::SessionRegistry {
    /// Replace the token bag session `id` holds with `values`, when token
    /// `jti` created the session. Names that disappeared are logged (names
    /// only). Returns whether the stored copy changed. The new copy reaches
    /// processes at their next start, resume or turn.
    pub fn refresh_bag(
        &self,
        id: &str,
        jti: &str,
        values: &BTreeMap<String, String>,
    ) -> Result<bool, RigError> {
        let Some(mut record) = self.store().get(id)? else {
            return Ok(false);
        };
        if record.token_jti.as_deref() != Some(jti) || record.bag == *values {
            return Ok(false);
        }
        let removed: Vec<&str> = record
            .bag
            .keys()
            .filter(|name| !values.contains_key(*name))
            .map(String::as_str)
            .collect();
        if !removed.is_empty() {
            runtime_log(format!(
                "session {id}: token {jti} no longer holds {}; removed from the session",
                removed.join(", ")
            ));
        }
        record.bag = values.clone();
        self.store().upsert(&record)?;
        Ok(true)
    }

    /// Reseal session `id`'s bag from `token`, when that JWT created the
    /// session and its bag key is at hand (the token itself, or an SSH key
    /// bound to it). A home token reseals its owner's sessions with the
    /// owner's bag. Returns whether the stored copy changed.
    pub fn reseal_from(
        &self,
        tokens: &crate::tokens::TokenStore,
        token: &crate::tokens::Token,
        id: &str,
    ) -> Result<bool, RigError> {
        let Some(bag) = tokens.session_bag(token)? else {
            return Ok(false);
        };
        self.refresh_bag(id, &bag.jti, &bag.values)
    }

    /// Keep `token` (its `jti` is `jti`) as the home token of the personal home
    /// session `id`. `false` when that session is gone.
    pub fn set_home_token(&self, id: &str, token: &str, jti: &str) -> Result<bool, RigError> {
        self.store().set_home_token(id, token, jti)
    }

    /// The ids of the home tokens that homes hold.
    pub fn held_home_tokens(&self) -> Result<std::collections::HashSet<String>, RigError> {
        self.store().held_home_tokens()
    }

    /// Note that somebody uses the personal home `id` now.
    pub fn mark_home_used(&self, id: &str) -> Result<(), RigError> {
        self.store()
            .set_home_used_at(id, &rig_core::core::time::now_rfc3339_millis())?;
        Ok(())
    }

    /// Give a session that no token owns yet the bag of the token that just
    /// created it (an ACP `session/new` without an agent: the row exists before
    /// the create does). A session another token owns is left alone. Returns
    /// the updated record.
    pub fn adopt_bag(
        &self,
        id: &str,
        bag: &crate::session::SessionBag,
    ) -> Result<Option<SessionRecord>, RigError> {
        let Some(mut record) = self.store().get(id)? else {
            return Ok(None);
        };
        if record
            .token_jti
            .as_deref()
            .is_some_and(|jti| jti != bag.jti)
        {
            return Ok(Some(record));
        }
        record.set_bag(Some(bag));
        self.store().upsert(&record)?;
        Ok(Some(record))
    }

    /// Record the opaque token `creator` (its id) on a session no token
    /// created yet (an ACP `session/new` without an agent: the row exists
    /// before the create does), so the token reaches it. Returns the updated
    /// record.
    pub fn adopt_creator(
        &self,
        id: &str,
        creator: &str,
    ) -> Result<Option<SessionRecord>, RigError> {
        let Some(mut record) = self.store().get(id)? else {
            return Ok(None);
        };
        if record.token_jti.is_some() || record.creator_token.is_some() {
            return Ok(Some(record));
        }
        record.creator_token = Some(creator.to_string());
        self.store().upsert(&record)?;
        Ok(Some(record))
    }

    /// Record `creator` ([`crate::tokens::Token::creator_id`]) as the ACP
    /// client that created session `id`: only its `session/close` stops the
    /// session. Returns the updated record.
    pub fn adopt_acp_creator(
        &self,
        id: &str,
        creator: &str,
    ) -> Result<Option<SessionRecord>, RigError> {
        let Some(mut record) = self.store().get(id)? else {
            return Ok(None);
        };
        record.acp.get_or_insert_with(Default::default).created_by = Some(creator.to_string());
        self.store().upsert(&record)?;
        Ok(Some(record))
    }

    /// Hand session `id` to the opaque token `token_id`, so it reaches the
    /// session ([`crate::tokens::Token::reaches_session`]). Returns whether
    /// the session exists.
    pub fn hand_to(&self, id: &str, token_id: &str) -> Result<bool, RigError> {
        let Some(mut record) = self.store().get(id)? else {
            return Ok(false);
        };
        if !record.handed_to.iter().any(|held| held == token_id) {
            record.handed_to.push(token_id.to_string());
            self.store().upsert(&record)?;
        }
        Ok(true)
    }

    /// Ids of the sessions a revoked credential created: a JWT in `jtis`
    /// (the token and its descendants) or the opaque token `opaque_id`.
    pub fn sessions_created_by(
        &self,
        jtis: &[String],
        opaque_id: Option<&str>,
    ) -> Result<Vec<String>, RigError> {
        Ok(self
            .store()
            .list()?
            .into_iter()
            .filter(|record| {
                record
                    .token_jti
                    .as_ref()
                    .is_some_and(|jti| jtis.contains(jti))
                    || (opaque_id.is_some() && record.creator_token.as_deref() == opaque_id)
            })
            .map(|record| record.id)
            .collect())
    }

    /// Hand every session token `from` owns to token `to` (a replacement,
    /// `POST /v1/tokens` with `replaces`): ownership over ACP, shells and
    /// reseal follow `token_jti`. The stored bag stays until a request with
    /// `to` reseals it. A home gets the name `to` finds it by. Returns the ids
    /// moved.
    pub async fn transfer_token_sessions(
        &self,
        from: &str,
        to: &str,
    ) -> Result<Vec<String>, RigError> {
        let mut moved = Vec::new();
        for id in self.sessions_of_token(from)? {
            // Whoever starts the session writes the record they read before.
            let runtime = self.runtime_lock(&id);
            let _runtime = runtime.lock().await;
            let Some(mut record) = self.store().get(&id)? else {
                continue;
            };
            record.token_jti = Some(to.to_string());
            if let Some(name) = self.homes().renamed(&record, from, to) {
                if self.store().get_by_name(&name)?.is_none() {
                    record.name = Some(name);
                }
            }
            self.store().upsert(&record)?;
            moved.push(id);
        }
        crate::workdir_claims::transfer(
            self.data_dir(),
            &format!("jwt:{from}"),
            &format!("jwt:{to}"),
        )?;
        if !moved.is_empty() {
            runtime_log(format!(
                "token {to} replaces {from}: {} session(s) moved",
                moved.len()
            ));
        }
        Ok(moved)
    }

    /// Ids of the sessions token `jti` created.
    pub fn sessions_of_token(&self, jti: &str) -> Result<Vec<String>, RigError> {
        Ok(self
            .store()
            .list()?
            .into_iter()
            .filter(|record| record.token_jti.as_deref() == Some(jti))
            .map(|record| record.id)
            .collect())
    }
}

fn parse_mode(mode: &str) -> Result<u32, RigError> {
    let digits = mode.trim().trim_start_matches("0o");
    u32::from_str_radix(digits, 8)
        .ok()
        .filter(|bits| *bits <= 0o777)
        .ok_or_else(|| RigError::new(format!("mode {mode:?} is not octal permission bits")))
}

/// Write `value` to `home/<file>` by descriptor: absolute paths and `..` are
/// refused, parents are created, and no link on the way is followed, even one
/// the session swaps in while the write runs. The home is the agent's to
/// change; a planted link must not turn the runtime's write into one outside
/// it. A link at the file itself is replaced.
fn write_one(home: &Path, spec: &SecretFile, value: &str) -> Result<(), RigError> {
    let mode = parse_mode(&spec.mode)?;
    let relative = Path::new(&spec.file);
    let escapes = relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)));
    if escapes {
        return Err(RigError::new(format!(
            "{:?} is not a relative path inside the home",
            spec.file
        )));
    }
    let root = crate::beneath::Root::open(home)
        .map_err(|e| RigError::new(format!("cannot open the home: {e}")))?;
    root.write_file(relative, value.as_bytes(), mode)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) | Some(libc::ENOTDIR) => {
                RigError::new(format!("{:?} crosses a symlink", spec.file))
            }
            _ => RigError::new(format!("cannot write: {e}")),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(files: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(SECRET_FILES_JSON), files).unwrap();
        home
    }

    fn session(bag: &[(&str, &str)], env: &[(&str, &str)]) -> SessionRecord {
        let mut record =
            SessionRecord::new("s1".into(), None, "a".into(), "nix".into(), "t".into());
        record.token_jti = Some("j1".into());
        record.bag = bag
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        record.env = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        record
    }

    const PIN: &str = "sha256:aaaa000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn a_home_token_line_gives_its_threads_only_the_names_it_lists() {
        use rig_core::registry::local_images::PulledFrom;
        let thread = |tenants: &[&str]| LayerOrigin {
            pulls: vec![PulledFrom {
                repository: "repo.slopkit.dev/agency-developer".into(),
                digests: vec!["sha256:x".into()],
            }],
            agent: None,
            tenants: tenants.iter().map(|t| t.to_string()).collect(),
        };
        let list = "operator|repo.slopkit.dev/agency-*=GITLAB_TOKEN,DEEPSEEK_API_KEY;jwt:home|repo.slopkit.dev/*=DEEPSEEK_API_KEY";
        check_entries(list, false).unwrap();
        let names =
            |tenants: &[&str]| allowed_names(Some(list), &thread(tenants), true, false).unwrap();
        let home = names(&["jwt:home", "label:t3-env home t3-0123456789ab"]);
        assert_eq!(home.into_iter().collect::<Vec<_>>(), ["DEEPSEEK_API_KEY"]);
        assert!(names(&["jwt:other", "label:t3-env home t3-ba9876543210"]).is_empty());
    }

    #[test]
    fn only_listed_host_variables_reach_an_agent() {
        use rig_core::registry::local_images::PulledFrom;
        let pulled = |repository: &str, digest: &str, tenants: &[&str]| LayerOrigin {
            pulls: vec![PulledFrom {
                repository: repository.into(),
                digests: vec![digest.into()],
            }],
            agent: None,
            tenants: tenants.iter().map(|t| t.to_string()).collect(),
        };
        let list = format!(
            "label:agency|repo.slopkit.dev/agency-developer=GITLAB_TOKEN, GITLAB_HOST;label:agency|repo.slopkit.dev/agency-*=SHARED;operator|repo.slopkit.dev/pinned@{PIN}=PINNED;*=ALL;echo=BARE;repo.slopkit.dev/agency-*=NO_TENANT"
        );
        let list = Some(list.as_str());
        let agency = ["jwt:child", "jwt:root", "label:agency"];
        let dev = allowed_names(
            list,
            &pulled("repo.slopkit.dev/agency-developer", "sha256:x", &agency),
            true,
            false,
        )
        .unwrap();
        assert!(
            dev.contains("GITLAB_TOKEN") && dev.contains("GITLAB_HOST") && dev.contains("SHARED")
        );
        for name in ["ALL", "BARE", "PINNED", "NO_TENANT"] {
            assert!(!dev.contains(name), "{name}");
        }
        // Another tenant running the same image gets nothing: images are
        // public, the operator's keys are not.
        let other = allowed_names(
            list,
            &pulled("repo.slopkit.dev/agency-developer", "sha256:x", &["jwt:b"]),
            true,
            false,
        )
        .unwrap();
        assert!(other.is_empty(), "{other:?}");
        // Another registry, a nested path or a near name gets nothing.
        for repo in [
            "evil.example/agency-developer",
            "repo.slopkit.dev/agency-x/gitlab-only",
        ] {
            let names =
                allowed_names(list, &pulled(repo, "sha256:x", &agency), true, false).unwrap();
            assert!(names.is_empty(), "{repo}: {names:?}");
        }
        let near = allowed_names(
            list,
            &pulled("repo.slopkit.dev/agency-developer2", "sha256:x", &agency),
            true,
            false,
        )
        .unwrap();
        assert!(!near.contains("GITLAB_TOKEN") && near.contains("SHARED"));
        // A pin matches only its digest.
        let op = ["operator"];
        assert!(allowed_names(
            list,
            &pulled("repo.slopkit.dev/pinned", PIN, &op),
            true,
            false
        )
        .unwrap()
        .contains("PINNED"));
        assert!(!allowed_names(
            list,
            &pulled("repo.slopkit.dev/pinned", "sha256:bb", &op),
            true,
            false
        )
        .unwrap()
        .contains("PINNED"));
        // An upload or a workspace build has no pull: no name, whatever the
        // client called the agent.
        let spoofed = LayerOrigin {
            tenants: agency.iter().map(|t| t.to_string()).collect(),
            ..LayerOrigin::default()
        };
        assert!(allowed_names(list, &spoofed, true, false)
            .unwrap()
            .is_empty());
        // `*` needs the opt-in on root; bare names and tenant-less keys only
        // off root.
        assert!(allowed_names(list, &spoofed, true, true)
            .unwrap()
            .contains("ALL"));
        let local = LayerOrigin {
            agent: Some("echo".into()),
            ..LayerOrigin::default()
        };
        let names = allowed_names(list, &local, false, false).unwrap();
        assert!(names.contains("BARE") && names.contains("ALL"));
        let local_dev = allowed_names(
            list,
            &pulled("repo.slopkit.dev/agency-developer", "sha256:x", &[]),
            false,
            false,
        )
        .unwrap();
        assert!(local_dev.contains("NO_TENANT") && !local_dev.contains("SHARED"));
        assert!(allowed_names(None, &spoofed, true, false)
            .unwrap()
            .is_empty());
        assert!(allowed_names(None, &local, false, false).is_none());
    }

    #[test]
    fn a_root_runtime_refuses_an_allowlist_any_client_could_match() {
        assert!(check_entries(
            &format!("operator|repo.slopkit.dev/agency-*=A;jwt:3f2a|repo.slopkit.dev/x@{PIN}=B"),
            false
        )
        .is_ok());
        // What deploy.nix sets for production.
        let production =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../deploy.nix"))
                .unwrap();
        let entries: Vec<&str> = production
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("\"operator|") || l.starts_with("\"label:"))
            .map(|l| l.trim_matches(|c| c == '"' || c == ';'))
            .filter(|l| l.contains('=') && !l.contains(":tcp:"))
            .collect();
        assert!(entries.len() >= 7, "{entries:?}");
        assert!(check_entries(&entries.join(";"), false).is_ok());
        for bad in [
            "*=A",
            "echo=A",
            "garbage",
            "repo.slopkit.dev/agency-*=A",
            "operator|repo.slopkit.dev/agency-x/../gitlab-only=A",
            "operator|repo.slopkit.dev/x=NOT A NAME",
        ] {
            assert!(check_entries(bad, false).is_err(), "{bad}");
        }
        assert!(check_entries("*=A", true).is_ok());
    }

    #[test]
    fn a_root_is_traced_back_to_the_pull_that_installed_it() {
        let data = tempfile::tempdir().unwrap();
        let root = data
            .path()
            .join("store/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kit-agent-x");
        let mut db = rig_core::registry::local_images::open_rig_db(data.path()).unwrap();
        let card: rig_core::core::card::ArtifactCard = serde_json::from_value(
            serde_json::json!({"name": "x", "tag": "latest", "kind": "agent"}),
        )
        .unwrap();
        let pulled = rig_core::registry::local_images::PulledImage {
            image: "https://repo.slopkit.dev/agents/x/tags/latest".into(),
            card,
            store_path: None,
            materialize_store_path: Some(
                "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kit-agent-x".into(),
            ),
        };
        rig_core::registry::local_images::record_pulled_image(&mut db, &pulled).unwrap();
        // An upload of the same root under any name adds no repository.
        let mut uploaded = pulled.clone();
        uploaded.card.name = "y".into();
        let _ = rig_core::registry::local_images::record_uploaded_image(
            &mut db,
            &uploaded,
            "jwt:a",
            "sha256:none",
        );
        let origin = LayerOrigin::of_root(&root, "spoofed", vec!["operator".into()]);
        assert_eq!(
            origin
                .pulls
                .iter()
                .map(|p| p.repository.as_str())
                .collect::<Vec<_>>(),
            ["repo.slopkit.dev/x"]
        );
    }

    /// A session keeps its image when the tag moves on, and with it the
    /// repository its secrets are granted to.
    #[test]
    fn a_root_the_tag_moved_on_from_keeps_its_repository() {
        use rig_core::registry::local_images as images;
        use rig_core::registry::store_trust::{PathSource, StoreTarget};
        let data = tempfile::tempdir().unwrap();
        let old = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-kit-agent-x";
        let new = "/nix/store/1123456789abcdfghijklmnpqrsvwxyz-kit-agent-x";
        let mut db = images::open_rig_db(data.path()).unwrap();
        let pulled = |home: &str, digest: &str| images::PulledImage {
            image: "https://repo.slopkit.dev/agents/x/tags/latest".into(),
            card: serde_json::from_value(serde_json::json!({
                "name": "x", "tag": "latest", "kind": "agent",
                "description": format!("mentions {old}"),
                "system": "x86_64-linux", "digest": digest,
                "materializeStorePath": home,
            }))
            .unwrap(),
            store_path: None,
            materialize_store_path: Some(home.into()),
        };
        images::record_pulled_image(&mut db, &pulled(old, "sha256:old")).unwrap();
        images::record_pulled_image(&mut db, &pulled(new, "sha256:new")).unwrap();
        let origin = |path: &str| {
            let root = data.path().join("store").join(&path[1..]);
            LayerOrigin::of_root(&root, "spoofed", vec!["operator".into()])
        };
        // The history alone grants nothing: the store has to know the pull.
        assert!(origin(old).pulls.is_empty());
        let store = StoreTarget::chroot(&data.path().join("store"));
        let image = "https://repo.slopkit.dev/agents/x/tags/latest";
        store.record([old], PathSource::Trusted, image).unwrap();
        let replaced = origin(old);
        assert_eq!(replaced.pulls.len(), 1, "{replaced:?}");
        assert_eq!(replaced.pulls[0].repository, "repo.slopkit.dev/x");
        assert_eq!(
            replaced.pulls[0].digests,
            ["sha256:old"],
            "only the digest whose card names the path, not one that mentions it"
        );
        let list = "operator|repo.slopkit.dev/x=KEY";
        let names = |origin: &LayerOrigin| allowed_names(Some(list), origin, true, false);
        assert!(names(&replaced).unwrap().contains("KEY"));
        assert_eq!(origin(new).pulls.len(), 1);
        // A path no pull ever named has no repository.
        assert!(
            origin("/nix/store/2123456789abcdfghijklmnpqrsvwxyz-kit-agent-x")
                .pulls
                .is_empty()
        );
        // Nor has a replaced one another repository, trusted or not, put
        // (back) into the store.
        let other = "https://repo.slopkit.dev/agents/y/tags/latest";
        store.record([old], PathSource::Trusted, other).unwrap();
        assert!(origin(old).pulls.is_empty());
        store.record([old], PathSource::Trusted, image).unwrap();
        store.claim_untrusted([old], "upload").unwrap();
        assert!(origin(old).pulls.is_empty());
    }

    #[test]
    fn a_manifest_the_agent_writes_never_names_a_host_variable() {
        // The home's manifest is not the layer's: a recorded materialized
        // root wins, and it declares nothing here.
        let home = tempfile::tempdir().unwrap();
        let layer = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("secretspec.toml"),
            "[project]\nname = \"x\"\nrevision = \"1.0\"\n[profiles.development]\nPATH = { description = \"x\" }\n",
        )
        .unwrap();
        let mut record = session(&[], &[]);
        record.fs = Some(crate::session_fs::SessionFs {
            home_dir: home.path().to_string_lossy().into_owned(),
            workdir_host_path: String::new(),
            guest_workdir: crate::bwrap::GUEST_WORKDIR.into(),
            root_store_path: String::new(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: Some(layer.path().to_string_lossy().into_owned()),
        });
        let env = session_secret_env(&record, home.path());
        assert!(env.iter().all(|(k, _)| k != "PATH"), "{env:?}");
    }

    #[test]
    fn create_env_wins_over_the_bag() {
        let home = tempfile::tempdir().unwrap();
        let session = session(
            &[("GITLAB_TOKEN", "from-bag"), ("ONLY_BAG", "b")],
            &[("GITLAB_TOKEN", "from-create")],
        );
        let env: BTreeMap<_, _> = session_secret_env(&session, home.path())
            .into_iter()
            .collect();
        assert_eq!(env["GITLAB_TOKEN"], "from-create");
        assert_eq!(env["ONLY_BAG"], "b");
    }

    #[test]
    fn a_file_secret_is_written_with_its_mode_and_kept_out_of_env() {
        let home = home_with(
            r#"{ "CODEX_AUTH": { "file": ".codex/auth.json", "mode": "0640" },
                 "NOT_SET": { "file": "missing.txt" } }"#,
        );
        let session = session(&[("CODEX_AUTH", "{\"token\":\"t\"}")], &[("OTHER", "x")]);
        write_secret_files(&session, home.path());
        let path = home.path().join(".codex/auth.json");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"token\":\"t\"}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        }
        assert!(!home.path().join("missing.txt").exists());
        let env = session_secret_env(&session, home.path());
        assert!(env.iter().all(|(k, _)| k != "CODEX_AUTH"));
        assert!(env.iter().any(|(k, _)| k == "OTHER"));

        // A refreshed file is replaced on the next start; the bag is not
        // touched.
        std::fs::write(&path, "refreshed").unwrap();
        write_secret_files(&session, home.path());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"token\":\"t\"}");
    }

    #[test]
    fn a_file_secret_with_only_a_declared_default_is_written_and_kept_out_of_env() {
        let layer = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(layer.path().join("secrets")).unwrap();
        std::fs::write(
            layer.path().join("secretspec.toml"),
            r#"[project]
name = "agent-last30days-smoke"
revision = "1.0"
extends = ["./secrets/last30days.secretspec.toml"]

[profiles.default]

[profiles.development]
"#,
        )
        .unwrap();
        std::fs::write(
            layer.path().join("secrets/last30days.secretspec.toml"),
            r#"[project]
name = "layer-last30days"
revision = "1.0"

[profiles.default]
LAST30DAYS_CONFIG = { description = "config", required = false, default = "SETUP_COMPLETE=true" }

[profiles.development]
LAST30DAYS_CONFIG = { description = "config", required = false, default = "SETUP_COMPLETE=true" }

[scopes.last30days]
secrets = ["LAST30DAYS_CONFIG"]
"#,
        )
        .unwrap();
        std::fs::write(
            layer.path().join(SECRET_FILES_JSON),
            r#"{ "LAST30DAYS_CONFIG": { "file": ".config/last30days/.env", "mode": "0600" } }"#,
        )
        .unwrap();

        let home = tempfile::tempdir().unwrap();
        let mut record = session(&[], &[]);
        record.fs = Some(crate::session_fs::SessionFs {
            home_dir: home.path().to_string_lossy().into_owned(),
            workdir_host_path: String::new(),
            guest_workdir: crate::bwrap::GUEST_WORKDIR.into(),
            root_store_path: String::new(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: Some(layer.path().to_string_lossy().into_owned()),
        });

        write_secret_files(&record, home.path());
        let path = home.path().join(".config/last30days/.env");
        assert!(std::fs::metadata(&path).unwrap().is_file());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "SETUP_COMPLETE=true"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let env = session_secret_env(&record, home.path());
        assert!(
            env.iter().all(|(key, _)| key != "LAST30DAYS_CONFIG"),
            "{env:?}"
        );
    }

    #[test]
    fn create_env_wins_for_a_file_secret_too() {
        let home = home_with(r#"{ "AUTH": { "file": "auth" } }"#);
        let session = session(&[("AUTH", "bag")], &[("AUTH", "create")]);
        write_secret_files(&session, home.path());
        assert_eq!(
            std::fs::read_to_string(home.path().join("auth")).unwrap(),
            "create"
        );
    }

    #[test]
    fn a_file_secret_never_leaves_the_home() {
        let outside = tempfile::tempdir().unwrap();
        let home = home_with(&format!(
            r#"{{ "A": {{ "file": "../escape" }}, "B": {{ "file": "{}/abs" }},
                     "C": {{ "file": "link/x" }}, "D": {{ "file": "direct" }} }}"#,
            outside.path().display()
        ));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), home.path().join("link")).unwrap();
            std::os::unix::fs::symlink(outside.path().join("target"), home.path().join("direct"))
                .unwrap();
        }
        let session = session(&[("A", "a"), ("B", "b"), ("C", "c"), ("D", "d")], &[]);
        write_secret_files(&session, home.path());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        assert!(!home.path().parent().unwrap().join("escape").exists());
        #[cfg(unix)]
        assert!(!outside.path().join("target").exists());
    }

    #[test]
    fn modes_parse_as_octal() {
        assert_eq!(parse_mode("0600").unwrap(), 0o600);
        assert_eq!(parse_mode("644").unwrap(), 0o644);
        assert!(parse_mode("0800").is_err());
        assert!(parse_mode("7777").is_err());
    }

    fn registry() -> (
        tempfile::TempDir,
        std::sync::Arc<crate::sessions::SessionRegistry>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let registry = crate::sessions::SessionRegistry::new(
            dir.path(),
            dir.path(),
            crate::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .unwrap();
        (dir, registry)
    }

    fn spec_with_bag(values: &[(&str, &str)]) -> crate::session::SessionSpec {
        crate::session::SessionSpec {
            id: uuid::Uuid::new_v4().to_string(),
            name: None,
            agent: "reviewer".into(),
            backend: "nix".into(),
            work: None,
            workdir: None,
            guest_workdir: None,
            env: [("GITLAB_TOKEN".to_string(), "from-create".to_string())].into(),
            workspace: None,
            pull: None,
            home_seed: None,
            bag: Some(crate::session::SessionBag {
                jti: "j1".into(),
                values: values
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            }),
            creator_token: None,
            trigger_key: None,
        }
    }

    #[test]
    fn a_session_keeps_its_bag_sealed_and_out_of_responses() {
        let (dir, registry) = registry();
        let mut spec = spec_with_bag(&[("GITLAB_TOKEN", "bag-value"), ("KIT_TOKEN", "kit-secret")]);
        let created = registry.begin_create(&mut spec).unwrap();
        assert!(!serde_json::to_string(&created)
            .unwrap()
            .contains("kit-secret"));
        let stored = registry.get(&created.id).unwrap().unwrap();
        assert_eq!(stored.token_jti.as_deref(), Some("j1"));
        assert_eq!(stored.bag["KIT_TOKEN"], "kit-secret");
        let env = stored.secret_env();
        assert_eq!(env["GITLAB_TOKEN"], "from-create");
        assert_eq!(env["KIT_TOKEN"], "kit-secret");
        // At rest it is sealed to the runner key, apart from `env`.
        drop(registry);
        let db = std::fs::read(dir.path().join("rigdb.sqlite")).unwrap();
        assert!(!db.windows(10).any(|w| w == b"kit-secret"));
        // Re-creating the session (resume, replay) carries the bag.
        let reopened = registry_at(dir.path());
        let record = reopened.get(&created.id).unwrap().unwrap();
        assert_eq!(
            record.session_bag().unwrap().values["KIT_TOKEN"],
            "kit-secret"
        );
    }

    fn registry_at(dir: &Path) -> std::sync::Arc<crate::sessions::SessionRegistry> {
        crate::sessions::SessionRegistry::new(
            dir,
            dir,
            crate::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .unwrap()
    }

    #[test]
    fn a_refresh_reseals_the_bag_for_the_creating_token_only() {
        let (_dir, registry) = registry();
        let mut spec = spec_with_bag(&[("A", "1"), ("GONE", "2")]);
        let id = registry.begin_create(&mut spec).unwrap().id;
        assert_eq!(registry.sessions_of_token("j1").unwrap(), vec![id.clone()]);
        let next: BTreeMap<String, String> = [("A".to_string(), "rotated".to_string())].into();
        assert!(!registry.refresh_bag(&id, "another-token", &next).unwrap());
        assert!(registry.refresh_bag(&id, "j1", &next).unwrap());
        assert!(
            !registry.refresh_bag(&id, "j1", &next).unwrap(),
            "unchanged"
        );
        let record = registry.get(&id).unwrap().unwrap();
        assert_eq!(record.bag, next);
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "from-create");
    }

    #[tokio::test]
    async fn a_replacement_token_takes_over_the_sessions_and_their_bag() {
        let (_dir, registry) = registry();
        let mut mine = spec_with_bag(&[("A", "1")]);
        let mine = registry.begin_create(&mut mine).unwrap().id;
        let mut other = spec_with_bag(&[]);
        other.bag.as_mut().unwrap().jti = "j-other".into();
        let other = registry.begin_create(&mut other).unwrap().id;

        assert_eq!(
            registry.transfer_token_sessions("j1", "j2").await.unwrap(),
            vec![mine.clone()]
        );
        assert!(registry.sessions_of_token("j1").unwrap().is_empty());
        assert_eq!(
            registry.sessions_of_token("j2").unwrap(),
            vec![mine.clone()]
        );
        assert_eq!(
            registry.sessions_of_token("j-other").unwrap(),
            vec![other.clone()]
        );
        // The stored bag stays until the new token reseals it.
        let record = registry.get(&mine).unwrap().unwrap();
        assert_eq!(record.bag["A"], "1");
        let next: BTreeMap<String, String> = BTreeMap::new();
        assert!(!registry.refresh_bag(&mine, "j1", &next).unwrap());
        assert!(registry.refresh_bag(&mine, "j2", &next).unwrap());
    }

    /// The next login with the new token looks for its home by that name.
    #[tokio::test]
    async fn a_replacement_token_finds_the_home_of_the_old_one() {
        use crate::homes::{home_name, HomeLogins};
        let (_dir, registry) = registry();
        registry.set_homes(HomeLogins::parse("desk=desk-env").unwrap());
        let create = |name: &str, agent: &str, jti: &str| {
            let mut spec = spec_with_bag(&[]);
            spec.name = Some(name.into());
            spec.agent = agent.into();
            spec.bag.as_mut().unwrap().jti = jti.into();
            registry.begin_home(&mut spec).unwrap().id
        };
        let home = create(&home_name("desk", "j1"), "desk-env", "j1");
        let named = create("mine", "desk-env", "j1");
        let name = |id: &str| registry.get(id).unwrap().unwrap().name.unwrap();
        registry.transfer_token_sessions("j1", "j2").await.unwrap();
        assert_eq!(name(&home), home_name("desk", "j2"));
        assert_eq!(name(&named), "mine");
        // One that is there already keeps its name.
        create(&home_name("desk", "j3"), "desk-env", "j3");
        registry.transfer_token_sessions("j2", "j3").await.unwrap();
        assert_eq!(name(&home), home_name("desk", "j2"));
    }
}
