//! The server, and the token that is good at the moment.

use std::path::Path;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderValue};
use reqwest::{Client, RequestBuilder, StatusCode, Url, redirect};
use serde::de::DeserializeOwned;

/// A variable that is set and not empty.
pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn need(name: &str) -> Result<String, String> {
    env(name).ok_or_else(|| format!("{name} is not set; Pile sets it for a session it starts"))
}

/// `PILE_URL`, always with a `/` at its end.
pub fn server() -> Result<Url, String> {
    let bad = || "PILE_URL is not the address of a server".to_owned();
    let mut url = Url::parse(&need("PILE_URL")?).map_err(|_| bad())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(bad());
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// The token of the Turn that runs. Read for every request: the next Turn has
/// another one.
pub fn token() -> Result<String, String> {
    token_if_there()?.ok_or_else(|| "there is no token yet; Pile gives one with each Turn".into())
}

/// `None` before the first Turn, when the file is missing or empty.
pub fn token_if_there() -> Result<Option<String>, String> {
    token_in(Path::new(&need("PILE_TOKEN_FILE")?))
}

fn token_in(path: &Path) -> Result<Option<String>, String> {
    let text = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        read => read.map_err(|e| format!("cannot read the token in {}: {e}", path.display()))?,
    };
    let token = text.trim();
    // It becomes a header, and a line of an answer to git.
    if token.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(format!("what is in {} is not a token", path.display()));
    }
    Ok(Some(token.to_owned()).filter(|t| !t.is_empty()))
}

/// The path below the server that a git address has, without `.git`.
pub fn below(server: &Url, address: &str) -> Option<String> {
    let mut url = Url::parse(address).ok()?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    if url.origin() != server.origin() {
        return None;
    }
    let rest = url.path().strip_prefix(server.path())?.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    Some(rest.to_owned())
}

pub enum Failed {
    /// It may work a moment later.
    Lost(String),
    /// The server said no.
    Refused(StatusCode, String),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lost(why) => f.write_str(why),
            Self::Refused(status, why) => write!(f, "the server answered {status}: {why}"),
        }
    }
}

/// One part of an address.
fn part(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[derive(Clone)]
pub struct Pile {
    http: Client,
    pub server: Url,
    pub org: String,
    pub thread: String,
}

impl Pile {
    pub fn from_env() -> Result<Self, String> {
        Self::new(server()?, need("PILE_ORG")?, need("PILE_THREAD")?)
    }

    pub fn new(server: Url, org: String, thread: String) -> Result<Self, String> {
        Ok(Self { http: client()?, server, org, thread })
    }

    pub fn api(&self, path: &str) -> String {
        format!("{}api/{}/{path}", self.server, part(&self.org))
    }

    /// An address of the Thread's API.
    pub fn of_thread(&self, path: &str) -> String {
        self.api(&format!("threads/{}{path}", part(&self.thread)))
    }

    pub async fn get<T: DeserializeOwned>(&self, address: String) -> Result<T, Failed> {
        self.ask(|h| h.get(&address).timeout(Duration::from_secs(20))).await
    }

    pub async fn ask<T: DeserializeOwned>(&self, make: impl FnOnce(&Client) -> RequestBuilder) -> Result<T, Failed> {
        let (status, body) = send(make(&self.http)).await?;
        if !status.is_success() {
            let said: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let why = said["message"].as_str().unwrap_or("no reason given").chars().filter(|c| !c.is_control()).take(300).collect();
            return Err(if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                Failed::Lost(format!("the server answered {status}"))
            } else {
                Failed::Refused(status, why)
            });
        }
        serde_json::from_slice(&body).map_err(|e| Failed::Lost(format!("the server's answer is not what it should be: {e}")))
    }
}

pub fn client() -> Result<Client, String> {
    // Deprecated for having no post-quantum algorithms; SlopKit uses ring everywhere.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .user_agent("pile-session")
        .connect_timeout(Duration::from_secs(10))
        // A redirect would take the token along.
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|e| format!("cannot prepare HTTPS: {e}"))
}

/// Sends it with the token of now.
pub async fn send(request: RequestBuilder) -> Result<(StatusCode, Vec<u8>), Failed> {
    let token = token().map_err(Failed::Lost)?;
    send_as(request, Some(&token)).await
}

/// Sends it with this token, or as nobody.
pub async fn send_as(mut request: RequestBuilder, token: Option<&str>) -> Result<(StatusCode, Vec<u8>), Failed> {
    if let Some(token) = token {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Failed::Lost("the token cannot be sent".into()))?;
        value.set_sensitive(true);
        request = request.header(AUTHORIZATION, value);
    }
    let lost = |e: reqwest::Error| Failed::Lost(format!("the server cannot be reached: {}", e.without_url()));
    let answer = request.send().await.map_err(lost)?;
    let status = answer.status();
    let body = answer.bytes().await.map_err(lost)?;
    Ok((status, body.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_repository() {
        let s = Url::parse("https://pile.example.com/").unwrap();
        let ours = Some("acme/tools/shop".to_owned());
        assert_eq!(below(&s, "https://pile.example.com/acme/tools/shop.git"), ours);
        assert_eq!(below(&s, "https://x:secret@pile.example.com/acme/tools/shop/"), ours);
        for other in [
            "https://pile.example.com.evil.net/a/b",
            "http://pile.example.com/a/b",
            "https://pile.example.com:8443/a/b",
            "git@pile.example.com:a/b",
            "../b",
        ] {
            assert_eq!(below(&s, other), None, "{other}");
        }
        let under = Url::parse("https://example.com/pile/").unwrap();
        assert_eq!(below(&under, "https://example.com/pile/acme/shop"), Some("acme/shop".into()));
        assert_eq!(below(&under, "https://example.com/other/acme/shop"), None);
    }

    #[test]
    fn a_token_that_is_not_there_yet_is_not_a_bad_one() {
        let path = std::env::temp_dir().join(format!("pile-token-{}", std::process::id()));
        assert_eq!(token_in(&path), Ok(None));
        for (text, token) in [("", Some(None)), ("\n", Some(None)), ("pile_a\n", Some(Some("pile_a".to_owned()))), ("a b", None)] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(token_in(&path).ok(), token, "{text:?}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_part_of_an_address_stays_one() {
        assert_eq!(part("a/../b c"), "a%2F%2E%2E%2Fb%20c");
    }
}
