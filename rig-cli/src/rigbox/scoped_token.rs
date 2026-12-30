//! The scoped token a program beside a box's runtime (an add-on) holds.
//!
//! The runtime's administrative token stays in `box-admin-token`, read by the
//! runtime unit and, through `runtime.json`, by the box owner's `rig`. An add-on gets
//! a JWT minted by the runtime (`POST /v1/tokens`) in `box-runtime-token`,
//! with the scopes `rig acp` needs and nothing else:
//!
//! - `acp`: the `/v1/acp` WebSocket (`session/new`, `session/load`, prompts,
//!   `_rig/agents`, `session/set_config_option`), and `rig shell` into the
//!   sessions the token created (`ws::may_enter`).
//! - `session:create`: `session/new` and the bind that creates the session.
//! - `upload`: an image attachment lands in the session home
//!   (`POST /v1/sessions/{id}/files`).
//!
//! No `agents` claim: the runner's `[acp] agents` catalog already decides what
//! an editor is offered, and a copy in the token would need a re-mint and a
//! restart whenever that list changes. No expiry: the token is re-minted when
//! it stops validating, not on a clock.
//!
//! [`ensure`] is idempotent: a token the runtime accepts with these scopes is
//! kept. Otherwise (missing, revoked, expired, minted by another runner key,
//! other scopes, or the administrative token of the old layout) a new one is
//! minted with `replaces` set to the old one, so the runtime moves the sessions
//! the old token created to the new one and an editor's threads keep loading.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::RuntimeEndpoint;

/// The scopes the token holds, sorted.
pub const SCOPES: [&str; 3] = ["acp", "session:create", "upload"];

/// How long [`ensure`] waits for the runtime to answer `/healthz` by default:
/// a runtime unit that just started may still be opening its stores.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(60);

/// Whether `token` is a runtime JWT (as opposed to an opaque or the
/// administrative token).
pub fn is_jwt(token: &str) -> bool {
    token.starts_with("rigjwt1.")
}

/// Where the token stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// The runtime accepts it with exactly [`SCOPES`] and no agent list.
    Valid,
    /// It has to be minted; the reason, for a log line.
    Mint(String),
}

/// What [`ensure`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// `kept` or `minted`.
    pub state: &'static str,
    /// Why a token was minted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The token id (`jti`) now held, when minted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The token the new one replaced and how many sessions moved to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<serde_json::Value>,
}

impl Outcome {
    pub fn changed(&self) -> bool {
        self.state == "minted"
    }
}

/// The files and endpoint one box uses.
#[derive(Debug, Clone)]
pub struct Target {
    pub url: String,
    pub admin_token_file: PathBuf,
    pub token_file: PathBuf,
    /// Who holds it, for messages (`T3`).
    pub holder: String,
    /// The label the runtime records for it.
    pub label: String,
}

fn client(url: &str, token: &str) -> Result<RuntimeClient, RigError> {
    RuntimeClient::new(RuntimeEndpoint {
        base_url: url.to_string(),
        token: token.to_string(),
        insecure_tls: false,
    })
}

/// Wait until the runtime at `url` answers `/healthz`, at most `wait`.
pub fn wait_healthy(url: &str, wait: Duration) -> Result<(), RigError> {
    let probe = client(url, "")?;
    let deadline = Instant::now() + wait;
    loop {
        match block_on(probe.healthz()) {
            Ok(_) => return Ok(()),
            Err(err) if Instant::now() >= deadline => {
                return Err(RigError::new(format!(
                    "the runtime at {url} does not answer: {}",
                    err.message
                )))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// Ask the runtime whether `current` (the token file's contents) is a token
/// the holder can keep. `admin` is the administrative token: the old layout
/// kept it in the same file, and it is never kept there.
pub fn check(target: &Target, current: Option<&str>, admin: &str) -> Result<Check, RigError> {
    let Target { url, holder, .. } = target;
    let Some(current) = current else {
        return Ok(Check::Mint("no token yet".into()));
    };
    if current == admin || !is_jwt(current) {
        return Ok(Check::Mint(format!(
            "{holder} held the administrative token; it gets a scoped one"
        )));
    }
    let Some(tokens) = block_on(client(url, current)?.own_tokens())? else {
        return Ok(Check::Mint(format!(
            "the runtime refuses {holder}'s token (revoked, expired, or minted with another runner key)"
        )));
    };
    // A JWT lists itself first: what it minted is younger. This one mints
    // nothing, so the listing is the token alone.
    let Some(own) = tokens.first() else {
        return Ok(Check::Mint(format!(
            "the runtime lists no token for {holder}'s"
        )));
    };
    let mut scopes: Vec<String> = own["scopes"]
        .as_array()
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    scopes.sort();
    if scopes != SCOPES || !own["agents"].is_null() || own["revoked"] == true {
        return Ok(Check::Mint(format!(
            "{holder}'s token has scopes {scopes:?}; it needs {SCOPES:?} and no agent list"
        )));
    }
    Ok(Check::Valid)
}

/// Mint a token with the administrative token, replacing `replaces` when the
/// holder had a JWT before. Returns the token and the runtime's answer.
pub fn mint(
    url: &str,
    admin: &str,
    label: &str,
    replaces: Option<&str>,
) -> Result<(String, serde_json::Value), RigError> {
    let mut body = serde_json::json!({ "label": label, "scopes": SCOPES });
    if let Some(old) = replaces {
        body["replaces"] = serde_json::json!(old);
    }
    let answer =
        block_on(client(url, admin)?.tokens_call(reqwest::Method::POST, "/v1/tokens", Some(body)))?
            .ok_or_else(|| RigError::new("the runtime minted no token"))?;
    let token = answer["token"]
        .as_str()
        .filter(|token| is_jwt(token))
        .ok_or_else(|| RigError::new("the runtime's mint answer carries no JWT"))?
        .to_string();
    Ok((token, answer))
}

/// Keep the token when the runtime accepts it, else mint one and write it to
/// `target.token_file` (mode 0600). Waits up to `wait` for the runtime.
pub fn ensure(target: &Target, wait: Duration) -> Result<Outcome, RigError> {
    let admin = super::unit::read_token(&target.admin_token_file).ok_or_else(|| {
        RigError::new(format!(
            "no administrative token in {}",
            target.admin_token_file.display()
        ))
    })?;
    wait_healthy(&target.url, wait)?;
    let current = super::unit::read_token(&target.token_file);
    let reason = match check(target, current.as_deref(), &admin)? {
        Check::Valid => {
            return Ok(Outcome {
                state: "kept",
                reason: None,
                id: None,
                replaced: None,
            })
        }
        Check::Mint(reason) => reason,
    };
    let replaces = current.as_deref().filter(|token| is_jwt(token));
    let (token, answer) = mint(&target.url, &admin, &target.label, replaces)?;
    write_token(&target.token_file, &token)?;
    Ok(Outcome {
        state: "minted",
        reason: Some(reason),
        id: answer["id"].as_str().map(str::to_string),
        replaced: answer.get("replaced").cloned(),
    })
}

fn write_token(path: &Path, token: &str) -> Result<(), RigError> {
    super::unit::write_private(path, token)
        .map_err(|err| RigError::new(format!("cannot write {}: {err}", path.display())))
}

/// One line about a minted token's predecessor, for setup's output and the
/// NixOS journal.
pub fn describe_replaced(outcome: &Outcome) -> Option<String> {
    let replaced = outcome.replaced.as_ref()?;
    Some(format!(
        "it replaces token {} and owns its {} session(s)",
        replaced["id"].as_str().unwrap_or("?"),
        replaced["sessions"].as_u64().unwrap_or(0)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scopes_are_sorted_and_minimal() {
        let mut sorted = SCOPES;
        sorted.sort();
        assert_eq!(sorted, SCOPES);
    }

    #[test]
    fn the_administrative_token_or_an_opaque_one_is_replaced_without_a_call() {
        let admin = "a".repeat(64);
        // No runtime listens on the URL: these answers need none.
        let target = Target {
            url: "http://127.0.0.1:9".into(),
            admin_token_file: PathBuf::new(),
            token_file: PathBuf::new(),
            holder: "T3".into(),
            label: String::new(),
        };
        assert!(matches!(check(&target, None, &admin), Ok(Check::Mint(_))));
        assert!(matches!(
            check(&target, Some(&admin), &admin),
            Ok(Check::Mint(reason)) if reason.contains("administrative")
        ));
        assert!(matches!(
            check(&target, Some("opaque"), &admin),
            Ok(Check::Mint(_))
        ));
        assert!(check(&target, Some("rigjwt1.x.y"), &admin).is_err());
    }
}
