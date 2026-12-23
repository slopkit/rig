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
/// A `KEY` names where the session's layer came from, never what the client
/// called the agent:
///
/// - `repo.slopkit.dev/agency-developer`: a registry repository (host, path,
///   image name). It matches a materialized root only when a pull from that
///   repository installed it; an upload, a fork or a workspace build matches
///   no repository.
/// - `repo.slopkit.dev/agency-*`: every repository with that prefix.
/// - `KEY@sha256:<hex>`: only the pulls that recorded that digest.
/// - `*`: every session of every tenant. A root runtime refuses it unless
///   [`RUNTIME_SECRETS_ALL_ENV`] is `1`.
/// - a bare agent name: on a runtime that is not root only (one user's
///   machine, where the name is the user's own). A root runtime refuses it.
pub const RUNTIME_SECRETS_ENV: &str = "RIG_AGENT_RUNTIME_SECRETS";

/// `1` lets a root runtime honour `*=` in [`RUNTIME_SECRETS_ENV`]: the names
/// then reach every tenant's sessions.
pub const RUNTIME_SECRETS_ALL_ENV: &str = "RIG_AGENT_RUNTIME_SECRETS_ALL_TENANTS";

/// Where a materialized root came from, as the allowlist matches it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerOrigin {
    /// Registry pulls that installed the root.
    pub pulls: Vec<rig_core::registry::local_images::PulledFrom>,
    /// The agent name, honoured only on a runtime that is not root.
    pub agent: Option<String>,
}

impl LayerOrigin {
    /// Read from the runtime's image inventory: `root` is
    /// `<data>/store/nix/store/<base>`, recorded as `/nix/store/<base>`.
    pub fn of_root(root: &Path, agent: &str) -> Self {
        let agent = (!crate::session_ns::runtime_is_root()).then(|| agent.to_string());
        let pulls = data_dir_of_store_path(root)
            .and_then(|(data_dir, logical)| {
                let db = rig_core::registry::local_images::open_rig_db(&data_dir).ok()?;
                rig_core::registry::local_images::pulls_of_materialize(&db, &logical).ok()
            })
            .unwrap_or_default();
        Self { pulls, agent }
    }
}

/// `<data>/store/nix/store/<base>` → (`<data>`, `/nix/store/<base>`).
fn data_dir_of_store_path(root: &Path) -> Option<(PathBuf, String)> {
    let base = root.file_name()?.to_str()?.to_string();
    let store = root.parent()?;
    let nix = store.parent()?;
    let chroot = nix.parent()?;
    if store.file_name()? != "store" || nix.file_name()? != "nix" || chroot.file_name()? != "store"
    {
        return None;
    }
    Some((chroot.parent()?.to_path_buf(), format!("/nix/store/{base}")))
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
/// the opt-in, bare agent names, malformed keys. `main` calls it at start.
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
        let Some((key, _)) = entry.split_once('=') else {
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
            continue;
        }
        let (repo, _) = key.split_once('@').unwrap_or((key, ""));
        if !repo.contains('/') || !repo.split('/').next().is_some_and(|h| h.contains('.')) {
            return Err(RigError::new(format!(
                "{RUNTIME_SECRETS_ENV}: '{key}' names no registry repository (host/path/name); a root runtime does not match agent names, which any client can send"
            )));
        }
    }
    Ok(())
}

/// `None` admits every name.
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
        if key_matches(key.trim(), origin, root, all) {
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

fn key_matches(key: &str, origin: &LayerOrigin, root: bool, all: bool) -> bool {
    if key == "*" {
        return !root || all;
    }
    let (repo, digest) = match key.split_once('@') {
        Some((repo, digest)) => (repo, Some(digest)),
        None => (key, None),
    };
    if !repo.contains('/') {
        // A bare agent name: the client's word, so only where the client is
        // the runtime's own user.
        return !root && digest.is_none() && origin.agent.as_deref() == Some(repo);
    }
    origin.pulls.iter().any(|pull| {
        let repo_ok = match repo.strip_suffix('*') {
            Some(prefix) => pull.repository.starts_with(prefix),
            None => pull.repository == repo,
        };
        repo_ok && digest.is_none_or(|d| pull.digests.iter().any(|have| have == d))
    })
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

/// Runner-level secrets, then the bag, then create-time env, as pairs in that
/// order of precedence (later wins). File secrets are left out.
pub fn session_secret_env(session: &SessionRecord, home: &Path) -> Vec<(String, String)> {
    let root = layer_root(session, home);
    let files = root.as_deref().map(secret_files).unwrap_or_default();
    let mut env: Vec<(String, String)> = root
        .as_deref()
        .map(|root| session_secrets_for_root(root, &session.agent))
        .unwrap_or_default();
    for (key, value) in session.secret_env() {
        match env.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 = value,
            None => env.push((key, value)),
        }
    }
    env.retain(|(key, _)| !files.contains_key(key));
    env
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
    let mut values: BTreeMap<String, String> = session_secrets_for_root(&root, &session.agent)
        .into_iter()
        .collect();
    values.extend(session.secret_env());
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
    /// bound to it). Returns whether the stored copy changed.
    pub fn reseal_from(
        &self,
        tokens: &crate::tokens::TokenStore,
        token: &crate::tokens::Token,
        id: &str,
    ) -> Result<bool, RigError> {
        let Some(jti) = token.jti.as_deref() else {
            return Ok(false);
        };
        let Some(bag) = tokens.session_bag(token)? else {
            return Ok(false);
        };
        self.refresh_bag(id, jti, &bag.values)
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
    /// `to` reseals it. Returns the ids moved.
    pub fn transfer_token_sessions(&self, from: &str, to: &str) -> Result<Vec<String>, RigError> {
        let mut moved = Vec::new();
        for mut record in self.store().list()? {
            if record.token_jti.as_deref() != Some(from) {
                continue;
            }
            record.token_jti = Some(to.to_string());
            self.store().upsert(&record)?;
            moved.push(record.id);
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

    #[test]
    fn only_listed_host_variables_reach_an_agent() {
        use rig_core::registry::local_images::PulledFrom;
        let pulled = |repository: &str, digest: &str| LayerOrigin {
            pulls: vec![PulledFrom {
                repository: repository.into(),
                digests: vec![digest.into()],
            }],
            agent: None,
        };
        let list = Some(
            "repo.slopkit.dev/agency-developer=GITLAB_TOKEN, GITLAB_HOST;repo.slopkit.dev/agency-*=SHARED;repo.slopkit.dev/pinned@sha256:aa=PINNED;*=ALL;echo=BARE",
        );
        let dev = allowed_names(
            list,
            &pulled("repo.slopkit.dev/agency-developer", "sha256:x"),
            true,
            false,
        )
        .unwrap();
        assert!(
            dev.contains("GITLAB_TOKEN") && dev.contains("GITLAB_HOST") && dev.contains("SHARED")
        );
        assert!(!dev.contains("ALL") && !dev.contains("BARE") && !dev.contains("PINNED"));
        // Another registry, or a repository that only shares a prefix with a
        // listed one, gets nothing.
        let evil = allowed_names(
            list,
            &pulled("evil.example/agency-developer", "sha256:x"),
            true,
            false,
        )
        .unwrap();
        assert!(evil.is_empty(), "{evil:?}");
        let near = allowed_names(
            list,
            &pulled("repo.slopkit.dev/agency-developer2", "sha256:x"),
            true,
            false,
        )
        .unwrap();
        assert!(!near.contains("GITLAB_TOKEN") && near.contains("SHARED"));
        // A pin matches only its digest.
        assert!(allowed_names(
            list,
            &pulled("repo.slopkit.dev/pinned", "sha256:aa"),
            true,
            false
        )
        .unwrap()
        .contains("PINNED"));
        assert!(!allowed_names(
            list,
            &pulled("repo.slopkit.dev/pinned", "sha256:bb"),
            true,
            false
        )
        .unwrap()
        .contains("PINNED"));
        // An upload or a workspace build has no pull: no name, whatever the
        // client called the agent.
        let spoofed = LayerOrigin {
            pulls: vec![],
            agent: None,
        };
        assert!(allowed_names(list, &spoofed, true, false)
            .unwrap()
            .is_empty());
        // `*` needs the opt-in on root; bare names only off root.
        assert!(allowed_names(list, &spoofed, true, true)
            .unwrap()
            .contains("ALL"));
        let local = LayerOrigin {
            pulls: vec![],
            agent: Some("echo".into()),
        };
        let names = allowed_names(list, &local, false, false).unwrap();
        assert!(names.contains("BARE") && names.contains("ALL"));
        assert!(allowed_names(None, &spoofed, true, false)
            .unwrap()
            .is_empty());
        assert!(allowed_names(None, &local, false, false).is_none());
    }

    #[test]
    fn a_root_runtime_refuses_an_allowlist_any_client_could_match() {
        assert!(check_entries(
            "repo.slopkit.dev/agency-*=A;repo.slopkit.dev/x@sha256:1=B",
            false
        )
        .is_ok());
        // What deploy.nix sets for production.
        assert!(check_entries("repo.slopkit.dev/agency-*=GITLAB_TOKEN,GITLAB_WEBHOOK_TOKEN,GITLAB_HOST,DEEPSEEK_API_KEY,FLUE_DATABASE_URL;repo.slopkit.dev/agency-developer=OPENROUTER_API_KEY;repo.slopkit.dev/agency-tester=OPENROUTER_API_KEY,HUNT_TOKEN;repo.slopkit.dev/slack-agent=DEEPSEEK_API_KEY,SLACK_SIGNING_SECRET,SLACK_BOT_TOKEN;repo.slopkit.dev/gawk=DEEPSEEK_API_KEY,GITLAB_TOKEN,GITLAB_HOST;repo.slopkit.dev/memory-ask=DEEPSEEK_API_KEY;repo.slopkit.dev/deepwriter=DEEPSEEK_API_KEY", false).is_ok());
        assert!(check_entries("*=A", false).is_err());
        assert!(check_entries("*=A", true).is_ok());
        assert!(check_entries("echo=A", false).is_err());
        assert!(check_entries("garbage", false).is_err());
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
        let origin = LayerOrigin::of_root(&root, "spoofed");
        assert_eq!(
            origin
                .pulls
                .iter()
                .map(|p| p.repository.as_str())
                .collect::<Vec<_>>(),
            ["repo.slopkit.dev/x"]
        );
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

    #[test]
    fn a_replacement_token_takes_over_the_sessions_and_their_bag() {
        let (_dir, registry) = registry();
        let mut mine = spec_with_bag(&[("A", "1")]);
        let mine = registry.begin_create(&mut mine).unwrap().id;
        let mut other = spec_with_bag(&[]);
        other.bag.as_mut().unwrap().jti = "j-other".into();
        let other = registry.begin_create(&mut other).unwrap().id;

        assert_eq!(
            registry.transfer_token_sessions("j1", "j2").unwrap(),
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
}
