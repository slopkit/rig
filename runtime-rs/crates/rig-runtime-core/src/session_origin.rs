//! Who a session acts for and where its layer came from, as the operator's
//! lists name them: `RIG_AGENT_RUNTIME_SECRETS` (which host variables a
//! session gets) and scoped `RIG_SESSION_NET_ALLOW` rules (what it may reach).
//!
//! A key is `[TENANT|]REPO[@sha256:<hex>]`:
//!
//! - `TENANT` is who created the session ([`session_tenants`]): `operator`
//!   (the administrative token, or the runtime itself for a trigger that
//!   carries no token), `jwt:<id>` (that JWT token or any token it minted,
//!   down the chain), `label:<label>` (every token under a root token with
//!   that label; only the administrative token mints roots, so only it picks
//!   root labels), or `token:<id>` (an opaque token such as a connect link).
//! - `REPO` is a registry repository the session's layer was pulled from
//!   (`repo.slopkit.dev/agency-developer`), a prefix of one path segment
//!   (`repo.slopkit.dev/agency-*` matches `agency-developer`, never
//!   `agency-x/y`), or `*` (any image). Matched against the recorded pulls
//!   of the materialized root, never the agent name a client sends.
//! - A bare agent name in place of `REPO` counts only on a runtime that is
//!   not root (one user's machine, where the name is the user's own).
//!
//! On a root runtime every key names a tenant: an image is public, so the
//! image alone would hand the operator's values to every token that may run
//! it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rig_core::registry::local_images::PulledFrom;
use rig_core::registry::store_trust::{is_trusted_pull, StoreTarget};

use crate::token_bags::TokenTree;

/// The tenant of sessions the administrative token, or the runtime itself,
/// created.
pub const OPERATOR_TENANT: &str = "operator";

/// The tenant of a session a tokenless trigger created: `trigger:` and the
/// trigger's key (`agency-operator:gitlab-agency:webhooks/gitlab-agency/work`).
pub const TRIGGER_TENANT_PREFIX: &str = "trigger:";

static TOKEN_TREE: OnceLock<TokenTree> = OnceLock::new();

/// Let tenant lookups walk the runner's JWT tree (`main`, once).
pub fn install_token_tree(tree: TokenTree) {
    let _ = TOKEN_TREE.set(tree);
}

/// Who a session created by these credentials acts for. A JWT counts as
/// itself, every token above it and its root's label (none when it is
/// revoked or unknown); an opaque token as itself; a tokenless trigger
/// (`trigger`, [`crate::triggers::prompt::trigger_key`]) as
/// `trigger:<key>`; none of them as the operator.
/// Only a session-unbound token creates sessions, so a session token never
/// reaches the last case.
pub fn session_tenants(
    token_jti: Option<&str>,
    creator_token: Option<&str>,
    trigger: Option<&str>,
) -> Vec<String> {
    if let Some(jti) = token_jti {
        return match TOKEN_TREE.get() {
            Some(tree) => tree.tenants_of(jti),
            None => vec![format!("jwt:{jti}")],
        };
    }
    if let Some(id) = creator_token {
        return vec![format!("token:{id}")];
    }
    // A trigger with only its provider secret acts for nobody but itself:
    // the provider secret is not the operator's token.
    if let Some(key) = trigger {
        return vec![format!("{TRIGGER_TENANT_PREFIX}{key}")];
    }
    vec![OPERATOR_TENANT.to_string()]
}

/// Where a materialized root came from and who runs it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerOrigin {
    /// Registry pulls that installed the root, as the tag's newest version or
    /// as one it has moved on from.
    pub pulls: Vec<PulledFrom>,
    /// The agent name, honoured only on a runtime that is not root.
    pub agent: Option<String>,
    /// The session's tenants ([`session_tenants`]).
    pub tenants: Vec<String>,
}

impl LayerOrigin {
    /// Read from the runtime's image inventory: `root` is
    /// `<data>/store/nix/store/<base>`, recorded as `/nix/store/<base>`.
    /// A session outlives its image's tag, so a version the tag has moved on
    /// from still counts as pulled, but only from the repository whose
    /// trusted pull the store records for the path: a tag's history says what
    /// a card once named, not what the store holds under that name today.
    pub fn of_root(root: &Path, agent: &str, tenants: Vec<String>) -> Self {
        let agent = (!crate::session_ns::runtime_is_root()).then(|| agent.to_string());
        let pulls = data_dir_of_store_path(root)
            .and_then(|(data_dir, logical)| {
                use rig_core::registry::local_images as images;
                let db = images::open_rig_db(&data_dir).ok()?;
                let mut pulls = images::pulls_of_materialize(&db, &logical).ok()?;
                let store = StoreTarget::chroot(&data_dir.join("store"));
                let installed_by = store
                    .trusted_pull(&logical)
                    .ok()
                    .flatten()
                    .and_then(|image| images::pulled_repository(&image));
                if let Some(repository) = installed_by {
                    pulls.extend(
                        images::replaced_pulls_of_materialize(&db, &logical)
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|pull| pull.repository == repository),
                    );
                }
                Some(pulls)
            })
            .unwrap_or_default();
        Self {
            pulls,
            agent,
            tenants,
        }
    }
}

/// Whether the root was installed by a pull from a registry the operator trusts,
/// then and now (`RIG_TRUSTED_REGISTRIES`). Uploads, imports, OCI pulls, local
/// builds and a root outside the runtime's own store are not.
pub fn is_from_trusted_registry(root: &Path) -> bool {
    data_dir_of_store_path(root)
        .and_then(|(data_dir, logical)| {
            StoreTarget::chroot(&data_dir.join("store"))
                .trusted_pull(&logical)
                .ok()
                .flatten()
        })
        .is_some_and(|image| is_trusted_pull(&image))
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

/// One parsed `[TENANT|]REPO[@sha256:<hex>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginKey {
    pub tenant: Option<String>,
    pub repo: RepoPattern,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoPattern {
    /// `*`: any image.
    Any,
    /// `host/path/name`.
    Exact(String),
    /// `host/path/prefix*`: `prefix` and one more segment's worth of name.
    Prefix(String),
    /// A bare agent name (not root only).
    Name(String),
}

impl OriginKey {
    /// Parse a key, checking it in full. `root` refuses what a shared runtime
    /// cannot honour: no tenant (for secrets: [`Self::parse_scope`] takes
    /// none), a bare agent name.
    pub fn parse(key: &str, root: bool) -> Result<Self, String> {
        Self::parse_with(key, root, root)
    }

    /// A network rule's scope: the tenant is optional, since what a session
    /// may reach follows from its image, which is public anyway.
    pub fn parse_scope(key: &str, root: bool) -> Result<Self, String> {
        Self::parse_with(key, root, false)
    }

    fn parse_with(key: &str, root: bool, need_tenant: bool) -> Result<Self, String> {
        let key = key.trim();
        let (tenant, rest) = match key.split_once('|') {
            Some((tenant, rest)) => (Some(tenant.trim()), rest.trim()),
            None => (None, key),
        };
        if let Some(tenant) = tenant {
            if !valid_tenant(tenant) {
                return Err(format!(
                    "'{tenant}' is not a tenant (operator, jwt:<id>, label:<label>, token:<id> or trigger:<agent>:<provider>:<route>)"
                ));
            }
        }
        let (repo, digest) = match rest.split_once('@') {
            Some((repo, digest)) => (repo, Some(digest)),
            None => (rest, None),
        };
        if let Some(digest) = digest {
            let hex = digest.strip_prefix("sha256:").unwrap_or("");
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("'{digest}' is not sha256:<64 hex>"));
            }
        }
        let repo = if repo == "*" {
            if digest.is_some() {
                return Err("'*' takes no digest".into());
            }
            RepoPattern::Any
        } else if !repo.contains('/') {
            if root {
                return Err(format!(
                    "'{repo}' names no registry repository (host/path/name); a root runtime does not match agent names, which any client can send"
                ));
            }
            if !plain_segment(repo) {
                return Err(format!("'{repo}' is not an agent name"));
            }
            RepoPattern::Name(repo.to_string())
        } else {
            let (host, path) = repo.split_once('/').unwrap_or((repo, ""));
            let host = host.to_ascii_lowercase();
            if !host.contains('.')
                || host.starts_with('.')
                || host.ends_with('.')
                || !host.split(':').next().unwrap_or("").split('.').all(|l| {
                    !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Err(format!("'{repo}' names no registry host"));
            }
            let segments: Vec<&str> = path.split('/').collect();
            let (last, init) = segments.split_last().unwrap_or((&"", &[]));
            let (last, glob) = match last.strip_suffix('*') {
                Some(prefix) => (prefix, true),
                None => (*last, false),
            };
            let last_ok = if glob {
                last.is_empty() || plain_segment(last)
            } else {
                plain_segment(last)
            };
            if !last_ok || !init.iter().all(|s| plain_segment(s)) || last.contains('*') {
                return Err(format!(
                    "'{repo}' is not host/path/name (plain segments; '*' only at the end of the last)"
                ));
            }
            let mut joined = init.to_vec();
            joined.push(last);
            let full = format!("{host}/{}", joined.join("/"));
            if glob {
                if digest.is_some() {
                    return Err(format!("'{repo}' is a prefix; a digest pins one image"));
                }
                RepoPattern::Prefix(full)
            } else {
                RepoPattern::Exact(full)
            }
        };
        if need_tenant && tenant.is_none() {
            return Err(format!(
                "'{key}' names no tenant: on a root runtime write TENANT|{rest} (operator, jwt:<id>, label:<label>), or an image's values reach every token that may run it"
            ));
        }
        Ok(Self {
            tenant: tenant.map(str::to_string),
            repo,
            digest: digest.map(str::to_string),
        })
    }

    /// Whether a session of `origin` is one this key names.
    pub fn matches(&self, origin: &LayerOrigin, root: bool) -> bool {
        if let Some(tenant) = &self.tenant {
            if !origin.tenants.iter().any(|t| t == tenant) {
                return false;
            }
        }
        match &self.repo {
            RepoPattern::Any => true,
            RepoPattern::Name(name) => !root && origin.agent.as_deref() == Some(name.as_str()),
            RepoPattern::Exact(repo) => origin
                .pulls
                .iter()
                .any(|pull| pull.repository == *repo && self.digest_ok(pull)),
            RepoPattern::Prefix(prefix) => origin.pulls.iter().any(|pull| {
                pull.repository
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
                    && self.digest_ok(pull)
            }),
        }
    }

    fn digest_ok(&self, pull: &PulledFrom) -> bool {
        self.digest
            .as_ref()
            .is_none_or(|d| pull.digests.iter().any(|have| have == d))
    }
}

fn plain_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn valid_tenant(tenant: &str) -> bool {
    if tenant == OPERATOR_TENANT {
        return true;
    }
    let Some((kind, id)) = tenant.split_once(':') else {
        return false;
    };
    match kind {
        "jwt" | "token" => {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        }
        "trigger" => {
            !id.trim().is_empty()
                && id.len() <= 250
                && !id
                    .chars()
                    .any(|c| "|=;,@".contains(c) || c.is_control() || c.is_whitespace())
        }
        "label" => {
            !id.trim().is_empty()
                && id.len() <= 120
                && !id
                    .chars()
                    .any(|c| "|=;,@".contains(c) || c.is_control() || c.is_whitespace())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(repos: &[&str], tenants: &[&str]) -> LayerOrigin {
        LayerOrigin {
            pulls: repos
                .iter()
                .map(|r| PulledFrom {
                    repository: r.to_string(),
                    digests: vec![],
                })
                .collect(),
            agent: None,
            tenants: tenants.iter().map(|t| t.to_string()).collect(),
        }
    }

    #[test]
    fn a_key_names_a_tenant_and_one_segment_of_repository() {
        let key = OriginKey::parse("label:agency|repo.slopkit.dev/agency-*", true).unwrap();
        assert!(key.matches(
            &origin(
                &["repo.slopkit.dev/agency-developer"],
                &["jwt:c", "jwt:r", "label:agency"]
            ),
            true
        ));
        // Another tenant running the same public image gets nothing.
        assert!(!key.matches(
            &origin(&["repo.slopkit.dev/agency-developer"], &["jwt:x"]),
            true
        ));
        // `*` stays inside one segment: a nested path is another repository.
        assert!(!key.matches(
            &origin(
                &["repo.slopkit.dev/agency-x/gitlab-only"],
                &["label:agency"]
            ),
            true
        ));
        assert!(!key.matches(
            &origin(&["repo.slopkit.dev/agency-"], &["label:agency"]),
            true
        ));
        let op = OriginKey::parse("operator|repo.slopkit.dev/slack-agent", true).unwrap();
        assert!(op.matches(
            &origin(&["repo.slopkit.dev/slack-agent"], &["operator"]),
            true
        ));
        assert!(!op.matches(
            &origin(&["repo.slopkit.dev/slack-agent"], &["label:agency"]),
            true
        ));
    }

    #[test]
    fn a_root_runtime_refuses_keys_without_a_tenant_or_with_odd_segments() {
        for bad in [
            "repo.slopkit.dev/agency-*",
            "echo",
            "operator|echo",
            "nobody|repo.slopkit.dev/x",
            "operator|repo.slopkit.dev/agency-x/../gitlab-only",
            "operator|repo.slopkit.dev/a*b",
            "operator|repo.slopkit.dev./x",
            "operator|repo.slopkit.dev/%2e%2e/x",
            "operator|repo.slopkit.dev/x@sha256:12",
            "label:|repo.slopkit.dev/x",
        ] {
            assert!(OriginKey::parse(bad, true).is_err(), "{bad}");
        }
        assert!(OriginKey::parse("repo.slopkit.dev/agency-*", false).is_ok());
        assert!(OriginKey::parse("echo", false).is_ok());
        assert!(OriginKey::parse("jwt:3f2a|*", true).is_ok());
    }

    #[test]
    fn a_session_without_a_token_is_the_operators() {
        assert_eq!(session_tenants(None, None, None), ["operator"]);
        assert_eq!(session_tenants(None, Some("t1"), None), ["token:t1"]);
        assert_eq!(session_tenants(Some("j1"), None, None), ["jwt:j1"]);
        assert_eq!(
            session_tenants(
                None,
                None,
                Some("agency-operator:gitlab-agency:webhooks/gitlab-agency/work")
            ),
            ["trigger:agency-operator:gitlab-agency:webhooks/gitlab-agency/work"]
        );
    }
}
