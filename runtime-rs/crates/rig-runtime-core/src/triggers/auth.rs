//! Webhook auth: HMAC + shared-token verification. Vendor-blind.

use hmac::{Hmac, Mac};
use sha2::Sha256;

use super::catalog::TriggerProvider;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Default)]
pub struct AuthContext {
    pub headers: std::collections::BTreeMap<String, String>,
    pub query: Vec<(String, String)>,
    pub body: String,
}

impl AuthContext {
    fn query_get(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// `{{headers.*}}` / `{{query.*}}` / `{{body}}` interpolation (not Mustache:
/// an HMAC message must reproduce the vendor's bytes exactly).
pub fn interpolate_message(template: &str, ctx: &AuthContext) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let key = after[..end].trim();
        if key == "body" {
            out.push_str(&ctx.body);
        } else if let Some(name) = key.strip_prefix("headers.") {
            if let Some(value) = ctx.headers.get(&name.to_ascii_lowercase()) {
                out.push_str(value);
            }
        } else if let Some(name) = key.strip_prefix("query.") {
            if let Some(value) = ctx.query_get(name) {
                out.push_str(value);
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

const SUPPORTED_HMAC_ALGORITHM: &str = "sha256";

fn hmac_sha256_hex(secret: &str, message: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC any key");
    mac.update(message.as_bytes());
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn verify_hmac(provider: &TriggerProvider, secret: &str, ctx: &AuthContext) -> bool {
    let Some(hmac) = &provider.auth.hmac else {
        return true;
    };
    let algorithm = hmac
        .algorithm
        .as_deref()
        .unwrap_or(SUPPORTED_HMAC_ALGORITHM);
    if algorithm != SUPPORTED_HMAC_ALGORITHM {
        return false;
    }
    let Some(header) = ctx.headers.get(&hmac.header.to_ascii_lowercase()) else {
        return false;
    };
    let message = interpolate_message(&hmac.message, ctx);
    let expected = format!("{}{}", hmac.prefix, hmac_sha256_hex(secret, &message));
    constant_time_eq(header, &expected)
}

pub fn verify_token(provider: &TriggerProvider, secret: &str, ctx: &AuthContext) -> bool {
    let Some(header_name) = &provider.auth.header else {
        return true;
    };
    let Some(header) = ctx.headers.get(&header_name.to_ascii_lowercase()) else {
        return false;
    };
    constant_time_eq(header, secret)
}

/// Fail closed: no declared credential means the route is never open.
pub fn verify_provider_auth(provider: &TriggerProvider, secret: &str, ctx: &AuthContext) -> bool {
    if provider.auth.header.is_none() && provider.auth.hmac.is_none() {
        return false;
    }
    if !verify_hmac(provider, secret, ctx) {
        return false;
    }
    if !verify_token(provider, secret, ctx) {
        return false;
    }
    true
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triggers::catalog::{HmacAuth, ProviderAuth};

    fn ctx() -> AuthContext {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("x-event".to_string(), "app_mention".to_string());
        AuthContext {
            headers,
            query: vec![("token".to_string(), "q".to_string())],
            body: "{\"a\":1}".to_string(),
        }
    }

    #[test]
    fn interpolates_headers_query_body() {
        let out = interpolate_message("h={{headers.x-event}} q={{query.token}} b={{body}}", &ctx());
        assert_eq!(out, "h=app_mention q=q b={\"a\":1}");
    }

    #[test]
    fn hmac_and_token_gate() {
        let provider = TriggerProvider {
            id: "p".into(),
            auth: ProviderAuth {
                env: "S".into(),
                header: Some("X-Token".into()),
                hmac: Some(HmacAuth {
                    header: "X-Sig".into(),
                    algorithm: Some("sha256".into()),
                    prefix: "sha256=".into(),
                    message: "{{body}}".into(),
                }),
            },
            routes: vec![],
            kinds: Default::default(),
        };
        let mut c = ctx();
        c.headers.insert(
            "x-sig".into(),
            format!("sha256={}", hmac_sha256_hex("s", "{\"a\":1}")),
        );
        c.headers.insert("x-token".into(), "s".into());
        assert!(verify_provider_auth(&provider, "s", &c));
        c.headers.insert("x-token".into(), "wrong".into());
        assert!(!verify_provider_auth(&provider, "s", &c));
    }
}
