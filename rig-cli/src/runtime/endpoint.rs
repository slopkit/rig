use crate::core::env::env_first;
use crate::core::error::RigError;
use crate::core::paths::Paths;

/// Whether `url` is the local runtime: a loopback URL that is not an SSH
/// tunnel this process opened to a remote runner.
pub fn is_local_url(url: &str) -> bool {
    crate::core::url::is_local_url(url) && !crate::runtime::ssh::is_tunnel(url)
}

/// An `ssh://` runner URL becomes its loopback tunnel; anything else is
/// returned as is. A tunnel that cannot open ends the command here, with
/// ssh's own words: every caller would fail on the next request anyway.
fn through_tunnel(url: &str) -> String {
    if !crate::runtime::ssh::is_ssh_url(url) {
        return url.to_string();
    }
    let Some(target) = crate::runtime::ssh::SshTarget::parse(url) else {
        eprintln!("error: '{url}' is not ssh://[user@]host[:port]");
        std::process::exit(2);
    };
    match crate::runtime::ssh::tunnel(&target) {
        Ok(base) => base,
        Err(err) => {
            eprintln!("error: {}", err.message);
            if let Some(hint) = &err.hint {
                eprintln!("hint: {hint}");
            }
            std::process::exit(1);
        }
    }
}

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
    let base_url = through_tunnel(&base_url);
    let insecure_tls = !insecure_off && (insecure_explicit || is_local_url(&base_url));
    RuntimeEndpoint {
        base_url,
        token,
        insecure_tls,
    }
}

/// A runner addressed by name: `RIG_RUNNER_<NAME>` (with
/// `RIG_RUNNER_<NAME>_TOKEN`) first, so CI needs no saved book, then the
/// runner book.
pub fn saved(paths: &Paths, name: &str) -> Option<RuntimeEndpoint> {
    if let Some(endpoint) = from_runner_env(name, |key| std::env::var(key).ok()) {
        return Some(endpoint);
    }
    let book = crate::runtime::book::load(paths);
    book.get(name)
        .map(|entry| endpoint_for(&entry.url, &entry.token))
}

/// `RIG_RUNNER_PROD=https://…` names runner `prod`; dashes become `_`.
fn from_runner_env(name: &str, get: impl Fn(&str) -> Option<String>) -> Option<RuntimeEndpoint> {
    let key: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let url = get(&format!("RIG_RUNNER_{key}")).filter(|u| !u.is_empty())?;
    let token = get(&format!("RIG_RUNNER_{key}_TOKEN")).unwrap_or_default();
    Some(endpoint_for(&url, &token))
}

/// Set the env the resolver reads, for a `--runtime` flag that names a URL.
pub fn apply_flag(url: &str) {
    std::env::set_var("RIG_RUNTIME_URL", url);
    std::env::set_var("KIT_RUNTIME_URL", url);
}

/// The endpoint a `--runtime` flag names: a URL, or a runner name. `None`
/// resolves the default, so one flag answers for `rig acp` and for
/// `rig session list|get|suspend|resume`.
pub fn resolve_flag(paths: &Paths, runtime: Option<&str>) -> Result<RuntimeEndpoint, RigError> {
    let Some(value) = runtime else {
        return Ok(resolve(paths));
    };
    let value = value.strip_prefix('@').unwrap_or(value);
    if crate::runtime::ssh::is_ssh_url(value) {
        // The tunnel injects the credential; a saved runner at the same URL
        // still lends its token for the built-in server's bearer layer.
        let token = crate::runtime::book::load(paths)
            .runners
            .into_iter()
            .find(|r| r.url == value)
            .map(|r| r.token)
            .unwrap_or_default();
        return Ok(endpoint_for(value, &token));
    }
    if value.contains("://") {
        apply_flag(value);
        return Ok(resolve(paths));
    }
    if let Some(endpoint) = saved(paths, value) {
        return Ok(endpoint);
    }
    // `--runtime local` is the `@local` runner: the background runtime.
    if value == "local" {
        return Ok(local(paths));
    }
    Err(unknown_runner(paths, value))
}

/// No runner by that name: say which exist and the command that adds it.
pub fn unknown_runner(paths: &Paths, name: &str) -> RigError {
    let mut names = saved_names(paths);
    names.sort();
    let saved = if names.is_empty() {
        "none are saved".to_string()
    } else {
        format!("saved: {}", names.join(", "))
    };
    RigError::with_hint(
        format!("no runner named '{name}' ({saved})"),
        format!(
            "add it with `rig runner add {name} <https://…>`, or set RIG_RUNNER_{}",
            name.to_ascii_uppercase().replace('-', "_")
        ),
    )
}

pub(crate) fn endpoint_for(url: &str, token: &str) -> RuntimeEndpoint {
    let base_url = through_tunnel(url.trim_end_matches('/'));
    let insecure = matches!(
        env_first(&["RIG_RUNTIME_INSECURE_TLS", "KIT_RUNTIME_INSECURE_TLS"]).as_deref(),
        Some("1") | Some("true")
    );
    RuntimeEndpoint {
        insecure_tls: insecure || is_local_url(&base_url),
        base_url,
        token: token.to_string(),
    }
}

/// The names a user could have meant, for an error that names them.
pub fn saved_names(paths: &Paths) -> Vec<String> {
    crate::runtime::book::load(paths).names()
}

/// The local background runtime, whatever the current saved runtime is: the
/// `@local` runner. A runtime saved under the name `local` wins.
pub fn local(paths: &Paths) -> RuntimeEndpoint {
    if let Some(endpoint) = saved(paths, "local") {
        return endpoint;
    }
    let connect = crate::runtime::connect::read(paths).map(|c| (c.url, c.token, c.insecure_tls));
    let inputs = ResolveInputs {
        connect,
        ..ResolveInputs::default()
    };
    resolution(&inputs, "https://127.0.0.1:7443")
}

pub fn resolve(paths: &Paths) -> RuntimeEndpoint {
    let book = crate::runtime::book::load(paths);
    let saved = crate::runtime::book::default_runner(&book).map(|entry| (entry.url, entry.token));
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
    fn a_runner_resolves_from_env_without_a_book() {
        let env = |key: &str| match key {
            "RIG_RUNNER_CI_BOX" => Some("https://ci.example/".to_string()),
            "RIG_RUNNER_CI_BOX_TOKEN" => Some("t".to_string()),
            _ => None,
        };
        let endpoint = from_runner_env("ci-box", env).expect("from env");
        assert_eq!(endpoint.base_url, "https://ci.example");
        assert_eq!(endpoint.token, "t");
        assert!(!endpoint.insecure_tls);
        assert!(from_runner_env("other", env).is_none());
        let local = endpoint_for("https://127.0.0.1:7443", "x");
        assert!(local.insecure_tls, "localhost credentials are self-signed");
    }

    #[test]
    fn an_unknown_runtime_name_names_the_saved_ones() {
        let paths = Paths::from_env();
        let err = resolve_flag(&paths, Some("definitely-not-saved")).expect_err("unknown name");
        assert!(
            err.message.contains("definitely-not-saved"),
            "{}",
            err.message
        );
        assert!(err.message.contains("saved"), "{}", err.message);
    }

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
