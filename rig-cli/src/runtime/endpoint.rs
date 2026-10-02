use crate::core::env::env_first;
use crate::core::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEndpoint {
    pub base_url: String,
    pub token: String,
    pub insecure_tls: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ResolveInputs {
    pub url_env: Option<String>,
    pub token_env: Option<String>,
    pub insecure_env: Option<String>,
    pub saved: Option<(String, String)>, // (url, token) from the current book entry
    pub connect: Option<(String, String, Option<bool>)>, // (url, token, insecure)
}

pub fn is_local_url(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(parsed) => match parsed.host() {
            Some(url::Host::Domain(domain)) => domain == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => true,
        },
        // Match the TypeScript fallback: an unparseable URL is treated as local.
        Err(_) => true,
    }
}

fn resolution(inputs: &ResolveInputs, default_url: &str) -> RuntimeEndpoint {
    let base_url = inputs
        .url_env
        .clone()
        .or_else(|| inputs.saved.as_ref().map(|(u, _)| u.clone()))
        .or_else(|| inputs.connect.as_ref().map(|(u, _, _)| u.clone()))
        .unwrap_or_else(|| default_url.to_string());
    let token = inputs
        .token_env
        .clone()
        .or_else(|| inputs.saved.as_ref().map(|(_, t)| t.clone()))
        .or_else(|| inputs.connect.as_ref().map(|(_, t, _)| t.clone()))
        .unwrap_or_else(|| "dev".to_string());

    let flag = inputs.insecure_env.as_deref();
    let insecure_off = matches!(flag, Some("0") | Some("false"));
    let insecure_explicit = matches!(flag, Some("1") | Some("true"))
        || inputs
            .connect
            .as_ref()
            .and_then(|(_, _, i)| *i)
            .unwrap_or(false);
    let insecure_tls = !insecure_off && (insecure_explicit || is_local_url(&base_url));
    RuntimeEndpoint {
        base_url,
        token,
        insecure_tls,
    }
}

pub fn resolve(paths: &Paths) -> RuntimeEndpoint {
    let book = crate::runtime::book::load(paths);
    let saved = crate::runtime::book::current(&book).map(|entry| (entry.url, entry.token));
    let connect = crate::runtime::connect::read(paths).map(|c| (c.url, c.token, c.insecure_tls));
    let inputs = ResolveInputs {
        url_env: env_first(&["RIG_RUNTIME_URL", "KIT_RUNTIME_URL"]),
        token_env: env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]),
        insecure_env: env_first(&["RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS"]),
        saved,
        connect,
    };
    resolution(&inputs, "https://127.0.0.1:7443")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_localhost_hosts() {
        assert!(is_local_url("https://127.0.0.1:7443"));
        assert!(is_local_url("https://localhost:7443"));
        assert!(is_local_url("https://[::1]:7443"));
        assert!(!is_local_url("https://rig-runtime.slopkit.dev"));
        // Unparseable URLs are treated as local, matching the TypeScript fallback.
        assert!(is_local_url("not a url"));
    }

    #[test]
    fn env_url_wins_and_localhost_is_insecure() {
        let inputs = ResolveInputs {
            url_env: Some("https://example.test".into()),
            ..Default::default()
        };
        let ep = resolution(&inputs, "https://127.0.0.1:7443");
        assert_eq!(ep.base_url, "https://example.test");
        assert_eq!(ep.token, "dev");
        assert!(!ep.insecure_tls);
    }

    #[test]
    fn insecure_env_off_disables_local_insecure() {
        let inputs = ResolveInputs {
            insecure_env: Some("false".into()),
            ..Default::default()
        };
        assert!(!resolution(&inputs, "https://127.0.0.1:7443").insecure_tls);
    }
}
