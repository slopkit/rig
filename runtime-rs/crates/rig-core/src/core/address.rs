//! The universal address: one identifier for a registry, an image, a tag, a
//! digest, a runner and a session.
//!
//! People type the short form, shaped like an XMPP JID (a session is an
//! instance of an agent the way a resource is an instance of an account):
//!
//! ```text
//! [REGISTRY/]NAME[:TAG][#sha256:DIGEST][@RUNNER][/SESSION]
//! @RUNNER/SESSION
//! ./file.rig | /abs/file.rig
//! ```
//!
//! rig stores and prints the canonical form, shaped like an AT Protocol URI:
//!
//! ```text
//! rig://<did|handle>/sessions/<name>
//! rig://<registry>/<agents|layers>/<name>[/tags/<tag>|/digests/sha256-<hex>]
//! rig+ssh://[user@]host[:port]/…   rig+https://host/…
//! ```
//!
//! This module splits an address into its parts. The image part is a string
//! that [`crate::core::image_ref::parse_image_ref`] turns into an image ref, so
//! the image grammar lives in one place.

use std::path::PathBuf;

use crate::core::error::RigError;
use crate::core::image_ref::assert_safe_segment;

/// Where an address runs or lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runner {
    /// A runner saved under a name (`@prod`), or `local`.
    Alias(String),
    /// A hostname, discovered through DNS `_rig.<host>` or `/.well-known/rig`
    /// (`@rig.acme.dev`, optionally with `:port`).
    Host(String),
    /// An SSH endpoint: `@[me@box:2222]`, `@[ssh://me@box]`, `rig+ssh://…`.
    Ssh {
        user: Option<String>,
        host: String,
        port: Option<u16>,
    },
    /// An HTTPS endpoint: `@[https://rig.acme.dev]`, `rig+https://…`.
    Url(String),
    /// A runner identity (`did:key:…`), from a canonical address.
    Did(String),
}

/// The kind an address names when the command cannot infer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressKind {
    Agent,
    Layer,
    Session,
}

/// A parsed address. Fields that the input did not name are `None`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Address {
    /// A local image archive or overlay file.
    pub file: Option<PathBuf>,
    /// The image part, as typed (`ghcr.io/acme/deepwriter:v2#sha256:…`).
    /// Feed it to `parse_image_ref`.
    pub image: Option<String>,
    pub runner: Option<Runner>,
    pub session: Option<String>,
    /// An explicit kind prefix (`layer:opencode`, `session:review-42`) or the
    /// collection of a canonical address.
    pub kind: Option<AddressKind>,
}

impl Address {
    /// The name a command that takes a session should use: the explicit
    /// session, or the bare image part when the address has no session (so
    /// `rig attach review-42` names the session `review-42`).
    pub fn session_name(&self) -> Option<&str> {
        if let Some(session) = &self.session {
            return Some(session);
        }
        self.image.as_deref()
    }
}

/// Parse a short or canonical address.
pub fn parse_address(raw: &str) -> Result<Address, RigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RigError::new("empty address"));
    }
    if is_file_address(trimmed) {
        // `./review-42.rig@prod`: a file with a runner. Only a `.rig` name
        // takes one, so a path that merely contains `@` stays a path.
        // Split after the `.rig` name, not at the last `@`: a runner may hold
        // one of its own (`./x.rig@[me@box]`).
        let split = trimmed
            .find(".rig@")
            .map(|at| (&trimmed[..at + 4], &trimmed[at + 5..]));
        if let Some((file, runner)) = split {
            if !runner.is_empty() {
                let (runner, session) = split_runner_session(runner, raw)?;
                if session.is_some() {
                    return Err(RigError::new(format!(
                        "address '{raw}' — a file runs as a new session; drop the /<session>"
                    )));
                }
                return Ok(Address {
                    file: Some(PathBuf::from(file)),
                    runner: Some(parse_runner(runner, raw)?),
                    ..Address::default()
                });
            }
        }
        return Ok(Address {
            file: Some(PathBuf::from(trimmed)),
            ..Address::default()
        });
    }
    if let Some(rest) = trimmed.strip_prefix("rig+ssh://") {
        return parse_canonical(rest, Transport::Ssh, raw);
    }
    if let Some(rest) = trimmed.strip_prefix("rig+https://") {
        return parse_canonical(rest, Transport::Https, raw);
    }
    if let Some(rest) = trimmed.strip_prefix("rig://") {
        return parse_canonical(rest, Transport::Any, raw);
    }

    let (kind, body) = split_kind_prefix(trimmed);
    let (image, runner_part) = split_runner(body, raw)?;
    let mut address = Address {
        kind,
        ..Address::default()
    };
    if !image.is_empty() {
        if image.contains('@') {
            return Err(tag_hint(raw));
        }
        address.image = Some(image.to_string());
    }
    if let Some(rest) = runner_part {
        let (runner, session) = split_runner_session(rest, raw)?;
        address.runner = Some(parse_runner(runner, raw)?);
        if let Some(session) = session {
            assert_safe_segment("session name", session)?;
            address.session = Some(session.to_string());
        }
    }
    if address.image.is_none() && address.session.is_none() {
        return Err(RigError::new(format!(
            "address '{raw}' names a runner but no agent or session (try @runner/<session>)"
        )));
    }
    Ok(address)
}

/// A leading `./`, `../`, `/`, `~/`, or a `.rig` suffix means a local file.
pub fn is_file_address(raw: &str) -> bool {
    raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with('/')
        || raw.starts_with("~/")
        || raw.ends_with(".rig")
}

fn tag_hint(raw: &str) -> RigError {
    RigError::new(format!(
        "invalid address '{raw}' — tags use ':' (name:tag); '@' names a runner (name@runner)"
    ))
}

fn split_kind_prefix(raw: &str) -> (Option<AddressKind>, &str) {
    for (prefix, kind) in [
        ("agent:", AddressKind::Agent),
        ("layer:", AddressKind::Layer),
        ("session:", AddressKind::Session),
    ] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            if !rest.is_empty() {
                return (Some(kind), rest);
            }
        }
    }
    (None, raw)
}

/// Split `image@runner…` on the first `@` outside brackets.
fn split_runner<'a>(raw: &'a str, original: &str) -> Result<(&'a str, Option<&'a str>), RigError> {
    let mut depth = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| RigError::new(format!("unbalanced ']' in '{original}'")))?;
            }
            '@' if depth == 0 => return Ok((&raw[..i], Some(&raw[i + 1..]))),
            _ => {}
        }
    }
    if depth != 0 {
        return Err(RigError::new(format!("unclosed '[' in '{original}'")));
    }
    Ok((raw, None))
}

/// Split `runner[/session]`, where a bracketed runner may contain `/`.
fn split_runner_session<'a>(
    raw: &'a str,
    original: &str,
) -> Result<(&'a str, Option<&'a str>), RigError> {
    if raw.starts_with('[') {
        let close = raw
            .find(']')
            .ok_or_else(|| RigError::new(format!("unclosed '[' in '{original}'")))?;
        let runner = &raw[..=close];
        let rest = &raw[close + 1..];
        return match rest.strip_prefix('/') {
            Some(session) if !session.is_empty() => Ok((runner, Some(session))),
            Some(_) => Ok((runner, None)),
            None if rest.is_empty() => Ok((runner, None)),
            None => Err(RigError::new(format!(
                "unexpected '{rest}' after the runner in '{original}'"
            ))),
        };
    }
    match raw.split_once('/') {
        Some((runner, session)) if !session.is_empty() => Ok((runner, Some(session))),
        Some((runner, _)) => Ok((runner, None)),
        None => Ok((raw, None)),
    }
}

/// A runner on its own, as a command argument: `@prod`, `@[https://…]`, or
/// the same without the `@`.
pub fn parse_runner_arg(raw: &str) -> Result<Runner, RigError> {
    parse_runner(raw.strip_prefix('@').unwrap_or(raw), raw)
}

fn parse_runner(raw: &str, original: &str) -> Result<Runner, RigError> {
    if raw.is_empty() {
        return Err(RigError::new(format!("empty runner in '{original}'")));
    }
    if let Some(inner) = raw.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return parse_runner_literal(inner, original);
    }
    if raw.starts_with("did:") {
        return Ok(Runner::Did(raw.to_string()));
    }
    let host = raw.split(':').next().unwrap_or(raw);
    if host.contains('.') || host == "localhost" {
        return Ok(Runner::Host(raw.to_string()));
    }
    assert_safe_segment("runner name", raw)?;
    Ok(Runner::Alias(raw.to_string()))
}

/// The inside of `@[…]`: a URL, or an SSH `[user@]host[:port]`.
fn parse_runner_literal(raw: &str, original: &str) -> Result<Runner, RigError> {
    if raw.starts_with("https://") || raw.starts_with("http://") {
        return Ok(Runner::Url(raw.trim_end_matches('/').to_string()));
    }
    let ssh = raw.strip_prefix("ssh://").unwrap_or(raw);
    if ssh.contains("://") {
        return Err(RigError::new(format!(
            "runner '{raw}' in '{original}' must be https://…, ssh://…, or [user@]host[:port]"
        )));
    }
    parse_ssh_authority(ssh, original)
}

fn parse_ssh_authority(raw: &str, original: &str) -> Result<Runner, RigError> {
    let raw = raw.trim_end_matches('/');
    let (user, hostport) = match raw.rsplit_once('@') {
        Some((user, rest)) => (Some(user.to_string()), rest),
        None => (None, raw),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) => {
            let port: u16 = port
                .parse()
                .map_err(|_| RigError::new(format!("invalid SSH port '{port}' in '{original}'")))?;
            (host, Some(port))
        }
        None => (hostport, None),
    };
    if host.is_empty() {
        return Err(RigError::new(format!("empty SSH host in '{original}'")));
    }
    Ok(Runner::Ssh {
        user,
        host: host.to_string(),
        port,
    })
}

enum Transport {
    Any,
    Ssh,
    Https,
}

/// `rig://<authority>/<collection>/<name>[/tags/<tag>|/digests/sha256-<hex>]`.
///
/// For `sessions` the authority is the runner. For `agents` and `layers` it is
/// the registry host, so the image part becomes `<host>/<collection>/<name>…`.
fn parse_canonical(rest: &str, transport: Transport, original: &str) -> Result<Address, RigError> {
    let (authority, path) = rest
        .split_once('/')
        .ok_or_else(|| RigError::new(format!("address '{original}' has no path")))?;
    if authority.is_empty() {
        return Err(RigError::new(format!(
            "address '{original}' has no authority"
        )));
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let runner = || -> Result<Runner, RigError> {
        match transport {
            Transport::Ssh => parse_ssh_authority(authority, original),
            Transport::Https => Ok(Runner::Url(format!("https://{authority}"))),
            Transport::Any => parse_runner(authority, original),
        }
    };
    match segments.as_slice() {
        ["sessions", name] => {
            assert_safe_segment("session name", name)?;
            Ok(Address {
                runner: Some(runner()?),
                session: Some((*name).to_string()),
                kind: Some(AddressKind::Session),
                ..Address::default()
            })
        }
        [collection @ ("agents" | "layers"), name, tail @ ..] => {
            let kind = if *collection == "layers" {
                AddressKind::Layer
            } else {
                AddressKind::Agent
            };
            let mut image = format!("{authority}/{collection}/{name}");
            match tail {
                [] => {}
                ["tags", tag] => image.push_str(&format!(":{tag}")),
                ["digests", digest] => {
                    let hex = digest.strip_prefix("sha256-").ok_or_else(|| {
                        RigError::new(format!(
                            "digest '{digest}' in '{original}' must be sha256-<hex>"
                        ))
                    })?;
                    image.push_str(&format!("#sha256:{hex}"));
                }
                _ => {
                    return Err(RigError::new(format!(
                        "address '{original}' — expected …/{collection}/{name}[/tags/<tag>|/digests/sha256-<hex>]"
                    )))
                }
            }
            if matches!(transport, Transport::Ssh) {
                return Err(RigError::new(format!(
                    "address '{original}' — images are named by registry, use rig://<registry>/…"
                )));
            }
            Ok(Address {
                image: Some(image),
                kind: Some(kind),
                ..Address::default()
            })
        }
        _ => Err(RigError::new(format!(
            "address '{original}' — expected rig://<runner>/sessions/<name> or rig://<registry>/<agents|layers>/<name>"
        ))),
    }
}

/// The canonical form of a session address.
pub fn canonical_session(runner_authority: &str, session: &str) -> String {
    format!("rig://{runner_authority}/sessions/{session}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(raw: &str) -> Option<String> {
        parse_address(raw).unwrap().image
    }

    #[test]
    fn image_only_forms() {
        for raw in [
            "deepwriter",
            "deepwriter:v2",
            "ghcr.io/acme/deepwriter:v2",
            "deepwriter#sha256:9f3c",
            "repo.slopkit.dev/agents/deepwriter",
        ] {
            let a = parse_address(raw).unwrap();
            assert_eq!(a.image.as_deref(), Some(raw), "{raw}");
            assert_eq!(a.runner, None, "{raw}");
            assert_eq!(a.session, None, "{raw}");
        }
    }

    #[test]
    fn runner_and_session_forms() {
        let a = parse_address("deepwriter:v2@prod/review-42").unwrap();
        assert_eq!(a.image.as_deref(), Some("deepwriter:v2"));
        assert_eq!(a.runner, Some(Runner::Alias("prod".into())));
        assert_eq!(a.session.as_deref(), Some("review-42"));

        let a = parse_address("@prod/review-42").unwrap();
        assert_eq!(a.image, None);
        assert_eq!(a.session_name(), Some("review-42"));

        let a = parse_address("deepwriter@prod").unwrap();
        assert_eq!(a.runner, Some(Runner::Alias("prod".into())));
        assert_eq!(a.session, None);

        let a = parse_address("deepwriter@rig.acme.dev").unwrap();
        assert_eq!(a.runner, Some(Runner::Host("rig.acme.dev".into())));

        let a = parse_address("ghcr.io/acme/deepwriter:v2@prod").unwrap();
        assert_eq!(a.image.as_deref(), Some("ghcr.io/acme/deepwriter:v2"));
    }

    #[test]
    fn bracket_literals() {
        let a = parse_address("deepwriter@[me@box.example.com:2222]/review-42").unwrap();
        assert_eq!(
            a.runner,
            Some(Runner::Ssh {
                user: Some("me".into()),
                host: "box.example.com".into(),
                port: Some(2222)
            })
        );
        assert_eq!(a.session.as_deref(), Some("review-42"));

        let a = parse_address("deepwriter@[https://rig.acme.dev/]").unwrap();
        assert_eq!(a.runner, Some(Runner::Url("https://rig.acme.dev".into())));

        let a = parse_address("deepwriter@[ssh://box]").unwrap();
        assert_eq!(
            a.runner,
            Some(Runner::Ssh {
                user: None,
                host: "box".into(),
                port: None
            })
        );
    }

    #[test]
    fn files() {
        for raw in ["./review-42.rig", "/tmp/x", "../a/b", "deepwriter.rig"] {
            let a = parse_address(raw).unwrap();
            assert_eq!(a.file, Some(PathBuf::from(raw)), "{raw}");
        }
        // A `.rig` file takes a runner; any other path keeps its `@`.
        let a = parse_address("./review-42.rig@local").unwrap();
        assert_eq!(a.file, Some(PathBuf::from("./review-42.rig")));
        assert_eq!(a.runner, Some(Runner::Alias("local".into())));
        let a = parse_address("/srv/a@b/x").unwrap();
        assert_eq!(a.file, Some(PathBuf::from("/srv/a@b/x")));
        assert!(parse_address("./x.rig@local/s").is_err());
        let ssh = parse_address("./x.rig@[ssh://me@box:2222]").unwrap();
        assert_eq!(ssh.file, Some(PathBuf::from("./x.rig")));
        assert!(
            matches!(ssh.runner, Some(Runner::Ssh { .. })),
            "{:?}",
            ssh.runner
        );
    }

    #[test]
    fn kind_prefixes() {
        let a = parse_address("layer:opencode").unwrap();
        assert_eq!(a.kind, Some(AddressKind::Layer));
        assert_eq!(image("layer:opencode").as_deref(), Some("opencode"));
        let a = parse_address("session:review-42@prod").unwrap();
        assert_eq!(a.kind, Some(AddressKind::Session));
        assert_eq!(a.session_name(), Some("review-42"));
    }

    #[test]
    fn canonical_forms() {
        let a = parse_address("rig://did:key:z6Mkabc/sessions/review-42").unwrap();
        assert_eq!(a.runner, Some(Runner::Did("did:key:z6Mkabc".into())));
        assert_eq!(a.session.as_deref(), Some("review-42"));

        let a = parse_address("rig://prod/sessions/review-42").unwrap();
        assert_eq!(a.runner, Some(Runner::Alias("prod".into())));

        let a = parse_address("rig+ssh://me@box:2222/sessions/x").unwrap();
        assert!(matches!(
            a.runner,
            Some(Runner::Ssh {
                port: Some(2222),
                ..
            })
        ));

        assert_eq!(
            image("rig://repo.slopkit.dev/agents/deepwriter/tags/v2").as_deref(),
            Some("repo.slopkit.dev/agents/deepwriter:v2")
        );
        assert_eq!(
            image("rig://repo.slopkit.dev/layers/base/digests/sha256-ab12").as_deref(),
            Some("repo.slopkit.dev/layers/base#sha256:ab12")
        );
        assert_eq!(
            parse_address("rig://repo.slopkit.dev/layers/base")
                .unwrap()
                .kind,
            Some(AddressKind::Layer)
        );
    }

    #[test]
    fn errors_name_the_problem() {
        let e = parse_address("").unwrap_err();
        assert_eq!(e.message, "empty address");
        let e = parse_address("@prod").unwrap_err();
        assert!(e.message.contains("no agent or session"), "{}", e.message);
        let e = parse_address("deepwriter@[me@box").unwrap_err();
        assert!(e.message.contains("unclosed '['"), "{}", e.message);
        let e = parse_address("deepwriter@prod/a/b").unwrap_err();
        assert!(e.message.contains("session name"), "{}", e.message);
        let e = parse_address("deepwriter@[me@box:http]").unwrap_err();
        assert!(e.message.contains("invalid SSH port"), "{}", e.message);
        let e = parse_address("rig://x/whatever").unwrap_err();
        assert!(e.message.contains("expected rig://"), "{}", e.message);
    }
}
