//! Git's password for Pile (`git help credential`).

use std::io::{Read as _, Write as _};

use reqwest::Url;

use crate::pile;

pub fn run(what: &str) -> Result<(), String> {
    // Pile sets the token anew for each Turn, so there is nothing to keep, and
    // nothing to forget when a request was refused.
    if what != "get" {
        return Ok(());
    }
    let mut asked = String::new();
    std::io::stdin().take(64 * 1024).read_to_string(&mut asked).map_err(|_| "git asked something that is not text".to_owned())?;
    // Outside of Pile, and for other servers, git goes on without us.
    let Some(server) = pile::server().ok() else { return Ok(()) };
    if !is_for(&server, &asked) {
        return Ok(());
    }
    let token = pile::token()?;
    // Pile looks at the password only.
    std::io::stdout().write_all(format!("username=pile\npassword={token}\n").as_bytes()).map_err(|e| e.to_string())
}

/// Whether git asks about something below the server's address.
fn is_for(server: &Url, asked: &str) -> bool {
    let part = |key: &str| asked.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| *k == key).map_or("", |(_, v)| v);
    let address = format!("{}://{}/{}", part("protocol"), part("host"), part("path"));
    pile::below(server, &address).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_piles_own_address_gets_the_token() {
        let server = Url::parse("https://pile.example.com/").unwrap();
        assert!(is_for(&server, "protocol=https\nhost=pile.example.com\npath=acme/shop.git\n"));
        assert!(is_for(&server, "protocol=https\nhost=pile.example.com\n\n"));
        for other in [
            "protocol=http\nhost=pile.example.com\n",
            "protocol=https\nhost=github.com\npath=acme/shop.git\n",
            "protocol=https\nhost=pile.example.com@github.com\n",
            "",
        ] {
            assert!(!is_for(&server, other), "{other}");
        }
        let below = Url::parse("https://example.com/pile/").unwrap();
        assert!(!is_for(&below, "protocol=https\nhost=example.com\npath=other/x.git\n"));
        assert!(!is_for(&below, "protocol=https\nhost=example.com\n"));
        assert!(is_for(&below, "protocol=https\nhost=example.com\npath=pile/acme/x.git\n"));
    }
}
