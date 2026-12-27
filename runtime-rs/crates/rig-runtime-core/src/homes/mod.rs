//! Personal homes: one persistent session per token owner, behind a login
//! name of the built-in SSH server.
//!
//! The runner's operator maps login names to agents ([`HOME_LOGINS_ENV`]),
//! and only those agents' sessions are homes. What a home may do beyond any
//! other session is declared by its agent's layers (`agent.home` in Nix,
//! `runtime.json` `home`, [`HomeDeclaration`]): an image is public, so a
//! declaration in an agent the operator did not map does nothing.
//!
//! The runtime carries the declarations out and knows nothing about what runs
//! in a home. Decision: `docs/adr/2026-12-27-personal-homes-adr.md`.

use std::collections::BTreeMap;
use std::path::Path;

use rig_core::core::error::RigError;
use serde::Deserialize;

use crate::session::{SessionRecord, SessionStatus};
use crate::tokens::{Token, ADMIN_OWNER};

pub mod artifacts;
pub mod views;

use artifacts::ArtifactSource;

/// `LOGIN=AGENT[;LOGIN=AGENT…]`: the SSH login names that open the caller's
/// personal home, and the agent each home runs.
pub const HOME_LOGINS_ENV: &str = "RIG_HOME_LOGINS";

/// What an agent's sessions get when they are homes (`runtime.json` `home`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HomeDeclaration {
    /// Every entry into the home gets `RIG_RUNTIME_URL` and
    /// `RIG_RUNTIME_TOKEN`: this runtime, as the home's owner.
    pub runtime_access: bool,
    /// Sessions of the home's owner may work in a directory of the home.
    pub workspace: bool,
    /// The workdirs of the sessions the home's owner reaches appear in the
    /// home, at [`views::GUEST_SESSIONS`].
    pub session_view: bool,
    /// The process the runtime keeps running in the home.
    pub service: Option<HomeService>,
    /// Releases the runtime fetches once for every home, by name.
    pub artifacts: BTreeMap<String, ArtifactSource>,
}

/// A process that runs in a home for as long as somebody uses the home, across
/// restarts of the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeService {
    /// Run inside the home like a command over SSH, and again when it ends.
    pub command: Vec<String>,
    /// How long after the last SSH connection to the home closed the home is
    /// stopped, with everything in it. The next login starts it.
    pub stop_unused_after_ms: u64,
}

/// The home declaration in an agent's materialized root, if it has one. One
/// that does not parse is logged and declares nothing.
pub fn read_declaration(root: &Path) -> Option<HomeDeclaration> {
    let text = crate::beneath::read_home_text(root, "runtime.json").ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    match serde_json::from_value(value.get("home")?.clone()) {
        Ok(declaration) => Some(declaration),
        Err(err) => {
            crate::log::runtime_log(format!(
                "{}: the home declaration is invalid: {err}",
                root.join("runtime.json").display()
            ));
            None
        }
    }
}

/// The runner's login names and the agents behind them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomeLogins(Vec<(String, String)>);

impl HomeLogins {
    pub fn from_env() -> Result<Self, RigError> {
        Self::parse(&rig_core::core::env::var(HOME_LOGINS_ENV).unwrap_or_default())
    }

    pub fn parse(raw: &str) -> Result<Self, RigError> {
        let mut logins: Vec<(String, String)> = Vec::new();
        for entry in raw.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let bad = |why: &str| RigError::new(format!("{HOME_LOGINS_ENV}: {entry:?} {why}"));
            let (login, agent) = entry
                .split_once('=')
                .map(|(login, agent)| (login.trim(), agent.trim()))
                .ok_or_else(|| bad("is not LOGIN=AGENT"))?;
            // It starts a session name and is typed as an SSH user.
            let valid = login.len() <= 16
                && login.starts_with(|c: char| c.is_ascii_lowercase())
                && login
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            if !valid || login == "rig" {
                return Err(bad(
                    "needs a login of up to 16 lowercase letters and digits, not `rig`",
                ));
            }
            if agent.is_empty() {
                return Err(bad("names no agent"));
            }
            if logins.iter().any(|(l, a)| l == login || a == agent) {
                return Err(bad("repeats a login or an agent"));
            }
            logins.push((login.to_string(), agent.to_string()));
        }
        Ok(Self(logins))
    }

    /// The agent the login name `login` opens a home of.
    pub fn agent(&self, login: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(name, _)| name == login)
            .map(|(_, agent)| agent.as_str())
    }

    /// The name of `home` once `to` owns it instead of `from`. `None` when it is
    /// not the home a login gave `from`.
    pub fn renamed(&self, home: &SessionRecord, from: &str, to: &str) -> Option<String> {
        let (login, _) = self.0.iter().find(|(_, agent)| *agent == home.agent)?;
        (home.name.as_deref()? == home_name(login, from)).then(|| home_name(login, to))
    }

    /// Whether `name` is one a login gives its homes ([`home_name`]). The
    /// administrator's home name is computable by anyone, so no other create
    /// may take such a name.
    pub fn reserves(&self, name: &str) -> bool {
        name.split_once('-').is_some_and(|(login, digest)| {
            self.agent(login).is_some()
                && digest.len() == HOME_DIGEST_LEN
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    }

    /// Whether `session` runs an agent the operator mapped. The agent must be
    /// the mapped value itself: another image of the same name is not it.
    pub fn is_home(&self, session: &SessionRecord) -> bool {
        self.0.iter().any(|(_, agent)| *agent == session.agent)
    }

    /// What `session` may do as a home: nothing unless the operator mapped its
    /// agent. Read from the agent's image, which the session cannot change.
    pub fn declaration(&self, session: &SessionRecord) -> Option<HomeDeclaration> {
        if !self.is_home(session) {
            return None;
        }
        let home = Path::new(&session.fs.as_ref()?.home_dir);
        read_declaration(&crate::session_secrets::layer_root(session, home)?)
    }

    /// Whether `token` counts as the owner of the home `home`: the home's own
    /// owner token, or a home token (of this or another home) that delegates
    /// to that owner. For the home mapping of ACP `session/new`.
    pub fn owns(&self, token: &Token, home: &SessionRecord) -> bool {
        self.is_home(home)
            && token
                .owner_id()
                .is_some_and(|owner| owner == home_owner(home))
    }
}

/// The name of the home `login` opens for the owner id `owner`
/// ([`Token::owner_id`]): the login and the first 12 hex characters of the
/// owner's SHA-256. Owner ids are unguessable for JWTs and opaque tokens, and
/// session names are unique runner-wide, so two holders never share or
/// collide on a home.
pub fn home_name(login: &str, owner: &str) -> String {
    let digest = rig_core::core::digest::sha256_hex(owner.as_bytes());
    format!("{login}-{}", &digest[..HOME_DIGEST_LEN])
}

const HOME_DIGEST_LEN: usize = 12;

/// The owner id of the token that owns `home`: the JWT holding its bag, the
/// opaque token that created it, else the administrative owner.
pub fn home_owner(home: &SessionRecord) -> String {
    home.token_jti
        .clone()
        .or_else(|| home.creator_token.clone())
        .unwrap_or_else(|| ADMIN_OWNER.to_string())
}

/// Whether `token` is `session`'s own home token, which never enters the
/// session it lives in (no `rig shell` loop from inside).
pub fn is_own_home_token(token: &Token, session: &SessionRecord) -> bool {
    token.delegate_of.is_some()
        && token.jti.is_some()
        && token.jti.as_deref() == session.home_token_jti.as_deref()
}

/// Whether `home` has to start over before it is entered again: its last start
/// failed, or its image carries no declaration (it was created before the
/// agent had one).
pub fn must_start_over(logins: &HomeLogins, home: &SessionRecord) -> bool {
    match home.status {
        SessionStatus::Failed => true,
        SessionStatus::Creating | SessionStatus::Recycled | SessionStatus::Unbound => false,
        _ => logins.declaration(home).is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logins() -> HomeLogins {
        HomeLogins::parse("desk=desk-env").unwrap()
    }

    #[test]
    fn a_home_is_named_after_its_login_and_owner() {
        let name = home_name("t3", "0123456789abcdef0123456789abcdef");
        assert!(name.starts_with("t3-"));
        assert_eq!(name.len(), 15);
        assert!(name[3..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(name, home_name("t3", "0123456789abcdef0123456789abcdef"));
        assert_ne!(name, home_name("t3", "fedcba9876543210fedcba9876543210"));
        assert_ne!(
            home_name("t3", ADMIN_OWNER),
            home_name("t3", "0123456789abcdef")
        );
    }

    #[test]
    fn logins_parse_and_refuse_what_cannot_be_one() {
        let two = HomeLogins::parse(" desk=desk-env ; pad=ghcr.io/x/pad:1;").unwrap();
        assert_eq!(two.agent("desk"), Some("desk-env"));
        assert_eq!(two.agent("pad"), Some("ghcr.io/x/pad:1"));
        assert_eq!(two.agent("rig"), None);
        assert_eq!(HomeLogins::parse("").unwrap(), HomeLogins::default());
        for raw in [
            "desk",
            "desk=",
            "=desk-env",
            "rig=desk-env",
            "Desk=desk-env",
            "de sk=desk-env",
            "desk=a;desk=b",
            "desk=a;pad=a",
        ] {
            assert!(HomeLogins::parse(raw).is_err(), "{raw}");
        }
    }

    /// The operator maps one agent. An image of the same name from anywhere
    /// else declares the same things and gets none of them.
    #[test]
    fn only_the_mapped_agent_is_a_home() {
        let mut session = SessionRecord::default();
        for (agent, home) in [
            ("desk-env", true),
            ("repo.example/desk-env:latest", false),
            ("desk-env:latest", false),
            ("claude-code", false),
            ("", false),
        ] {
            session.agent = agent.into();
            assert_eq!(logins().is_home(&session), home, "{agent}");
            assert!(!HomeLogins::default().is_home(&session));
        }
    }

    #[test]
    fn a_declaration_counts_only_in_a_mapped_agent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            root.join("runtime.json"),
            r#"{"home":{"runtimeAccess":true,"workspace":false,"artifacts":{}}}"#,
        )
        .unwrap();
        // The home's own copy is the session's to change.
        std::fs::write(
            home.join("runtime.json"),
            r#"{"home":{"runtimeAccess":true,"workspace":true}}"#,
        )
        .unwrap();
        let mut session = SessionRecord {
            agent: "desk-env".into(),
            status: SessionStatus::Idle,
            fs: Some(crate::session_fs::SessionFs {
                home_dir: home.to_string_lossy().into_owned(),
                workdir_host_path: String::new(),
                guest_workdir: crate::bwrap::GUEST_WORKDIR.to_string(),
                root_store_path: String::new(),
                nix_upper: None,
                nix_work: None,
                nix_state: None,
                nix_bin: None,
                materialize_path: Some(root.to_string_lossy().into_owned()),
            }),
            ..Default::default()
        };
        assert_eq!(
            logins().declaration(&session),
            Some(HomeDeclaration {
                runtime_access: true,
                ..Default::default()
            })
        );
        assert!(!must_start_over(&logins(), &session));
        session.status = SessionStatus::Failed;
        assert!(must_start_over(&logins(), &session));
        session.status = SessionStatus::Idle;
        std::fs::write(root.join("runtime.json"), "{}").unwrap();
        assert!(must_start_over(&logins(), &session));
        session.agent = "other".into();
        assert_eq!(logins().declaration(&session), None);
    }

    #[test]
    fn the_names_of_homes_are_reserved() {
        assert!(logins().reserves(&home_name("desk", ADMIN_OWNER)));
        assert!(logins().reserves(&home_name("desk", "j-owner")));
        for name in [
            "desk",
            "desk-alpha",
            "desk-0123456789a",
            "desk-0123456789abc",
            "desk-0123456789AB",
            "other-0123456789ab",
        ] {
            assert!(!logins().reserves(name), "{name}");
        }
    }

    #[test]
    fn a_home_token_of_the_owner_owns_the_home() {
        let mut home = SessionRecord {
            agent: "desk-env".into(),
            token_jti: Some("j-owner".into()),
            home_token_jti: Some("j-home".into()),
            ..Default::default()
        };
        let owner = Token {
            jti: Some("j-owner".into()),
            ..Default::default()
        };
        let delegate = Token {
            jti: Some("j-home".into()),
            delegate_of: Some("j-owner".into()),
            ..Default::default()
        };
        let other_delegate = Token {
            jti: Some("j-other".into()),
            delegate_of: Some("j-owner".into()),
            ..Default::default()
        };
        let stranger = Token {
            jti: Some("j-stranger".into()),
            ..Default::default()
        };
        assert!(logins().owns(&owner, &home));
        assert!(logins().owns(&delegate, &home));
        assert!(logins().owns(&other_delegate, &home));
        assert!(!logins().owns(&stranger, &home));
        assert!(is_own_home_token(&delegate, &home));
        assert!(!is_own_home_token(&other_delegate, &home));
        assert!(!is_own_home_token(&owner, &home));
        home.agent = "claude-code".into();
        assert!(
            !logins().owns(&owner, &home),
            "only a mapped agent's session"
        );
    }
}
