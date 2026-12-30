//! Webhook auth: HMAC + shared-token verification. Vendor-blind.

use rig_core::core::digest::hmac_sha256_hex;

use super::catalog::TriggerProvider;
use crate::constant_time;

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
    let expected = format!(
        "{}{}",
        hmac.prefix,
        hmac_sha256_hex(secret.as_bytes(), message.as_bytes())
    );
    constant_time::eq(header, &expected)
}

/// Whether the request was signed recently enough, for a provider that dates
/// its signatures (`auth.hmac.timestamp`). A missing or unreadable time fails.
/// Only meaningful once [`verify_hmac`] passed: the engine makes the message
/// sign the header.
fn verify_timestamp(provider: &TriggerProvider, ctx: &AuthContext, now_seconds: i64) -> bool {
    let Some(timestamp) = provider
        .auth
        .hmac
        .as_ref()
        .and_then(|hmac| hmac.timestamp.as_ref())
    else {
        return true;
    };
    ctx.headers
        .get(&timestamp.header.to_ascii_lowercase())
        .and_then(|value| value.parse::<i64>().ok())
        .is_some_and(|signed_at| now_seconds.abs_diff(signed_at) <= timestamp.tolerance_seconds)
}

pub fn verify_token(provider: &TriggerProvider, secret: &str, ctx: &AuthContext) -> bool {
    let Some(header_name) = &provider.auth.header else {
        return true;
    };
    let Some(header) = ctx.headers.get(&header_name.to_ascii_lowercase()) else {
        return false;
    };
    constant_time::eq(header, secret)
}

/// Fail closed: no declared credential means the route is never open.
pub fn verify_provider_auth(provider: &TriggerProvider, secret: &str, ctx: &AuthContext) -> bool {
    if provider.auth.header.is_none() && provider.auth.hmac.is_none() {
        return false;
    }
    if !verify_hmac(provider, secret, ctx) {
        return false;
    }
    if !verify_timestamp(provider, ctx, chrono::Utc::now().timestamp()) {
        return false;
    }
    if !verify_token(provider, secret, ctx) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triggers::catalog::{HmacAuth, HmacTimestamp, ProviderAuth};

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
                    timestamp: None,
                }),
            },
            routes: vec![],
            kinds: Default::default(),
        };
        let mut c = ctx();
        c.headers.insert(
            "x-sig".into(),
            format!("sha256={}", hmac_sha256_hex(b"s", b"{\"a\":1}")),
        );
        c.headers.insert("x-token".into(), "s".into());
        assert!(verify_provider_auth(&provider, "s", &c));
        c.headers.insert("x-token".into(), "wrong".into());
        assert!(!verify_provider_auth(&provider, "s", &c));
    }

    fn dated_provider() -> TriggerProvider {
        TriggerProvider {
            id: "p".into(),
            auth: ProviderAuth {
                env: "S".into(),
                header: None,
                hmac: Some(HmacAuth {
                    header: "X-Sig".into(),
                    algorithm: None,
                    prefix: "sha256=".into(),
                    message: "{{headers.X-Time}}.{{body}}".into(),
                    timestamp: Some(HmacTimestamp {
                        header: "X-Time".into(),
                        tolerance_seconds: 300,
                    }),
                }),
            },
            routes: vec![],
            kinds: Default::default(),
        }
    }

    fn dated(time: &str) -> AuthContext {
        let mut c = ctx();
        let message = format!("{time}.{}", c.body);
        c.headers.insert("x-time".into(), time.into());
        c.headers.insert(
            "x-sig".into(),
            format!("sha256={}", hmac_sha256_hex(b"s", message.as_bytes())),
        );
        c
    }

    #[test]
    fn a_signature_is_good_for_its_tolerance_only() {
        let provider = dated_provider();
        let now = 1_800_000_000;
        for (signed_at, good) in [
            (0, true),
            (-300, true),
            (300, true),
            (-301, false),
            (301, false),
        ] {
            let c = dated(&(now + signed_at).to_string());
            assert!(verify_hmac(&provider, "s", &c));
            assert_eq!(verify_timestamp(&provider, &c, now), good, "{signed_at}");
        }
        for unreadable in ["", "soon", "1800000000.5", "99999999999999999999"] {
            let c = dated(unreadable);
            assert!(verify_hmac(&provider, "s", &c));
            assert!(!verify_timestamp(&provider, &c, now), "{unreadable}");
        }
        let mut missing = dated("1800000000");
        missing.headers.remove("x-time");
        assert!(!verify_timestamp(&provider, &missing, now));
    }

    #[test]
    fn a_dated_provider_refuses_old_and_redated_requests() {
        let provider = dated_provider();
        let now = chrono::Utc::now().timestamp();
        assert!(verify_provider_auth(
            &provider,
            "s",
            &dated(&now.to_string())
        ));
        let mut old = dated(&(now - 3600).to_string());
        assert!(!verify_provider_auth(&provider, "s", &old));
        // The time is signed, so a replay cannot freshen it.
        old.headers.insert("x-time".into(), now.to_string());
        assert!(!verify_provider_auth(&provider, "s", &old));
    }
}
