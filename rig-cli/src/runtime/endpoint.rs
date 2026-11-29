use crate::core::env::env_first;
use crate::core::error::RigError;
use crate::core::paths::Paths;
pub use crate::core::url::is_local_url;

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
    let insecure_tls = !insecure_off && (insecure_explicit || is_local_url(&base_url));
    RuntimeEndpoint {
        base_url,
        token,
        insecure_tls,
    }
}

/// A runtime saved by `rig runtime login`, addressed by name.
///
/// `rig acp --runtime <name>` accepts a book name as well as a URL, because the
/// editor command is written once and the name is what the user remembers.
pub fn saved(paths: &Paths, name: &str) -> Option<RuntimeEndpoint> {
    let book = crate::runtime::book::load(paths);
    saved_from_book(&book, name)
}

/// Set the env the resolver reads, for a `--runtime` flag that names a URL.
pub fn apply_flag(url: &str) {
    std::env::set_var("RIG_RUNTIME_URL", url);
    std::env::set_var("KIT_RUNTIME_URL", url);
}

/// The endpoint a `--runtime` flag names: a URL, or a name saved by
/// `rig runtime login`. `None` resolves the default, so one flag answers for
/// `rig acp` and for `rig session list|get|suspend|resume`.
pub fn resolve_flag(paths: &Paths, runtime: Option<&str>) -> Result<RuntimeEndpoint, RigError> {
    let Some(value) = runtime else {
        return Ok(resolve(paths));
    };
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
    // A bare word that is not a saved runtime probably means the user mistyped
    // a name, so say which names exist.
    let mut names = saved_names(paths);
    names.sort();
    if names.is_empty() {
        return Err(RigError::new(format!(
            "no runtime named '{value}', and none are saved; pass a URL or run \
             `rig runtime login <url> --token <token>`"
        )));
    }
    Err(RigError::new(format!(
        "no runtime named '{value}'; saved: {}",
        names.join(", ")
    )))
}

fn saved_from_book(
    book: &crate::runtime::book::RuntimeBook,
    name: &str,
) -> Option<RuntimeEndpoint> {
    book.runtimes
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| endpoint_for(&entry.url, &entry.token))
}

fn endpoint_for(url: &str, token: &str) -> RuntimeEndpoint {
    let base_url = url.trim_end_matches('/').to_string();
    RuntimeEndpoint {
        insecure_tls: is_local_url(&base_url),
        base_url,
        token: token.to_string(),
    }
}

/// The names a user could have meant, for an error that names them.
pub fn saved_names(paths: &Paths) -> Vec<String> {
    crate::runtime::book::load(paths)
        .runtimes
        .into_iter()
        .map(|entry| entry.name)
        .collect()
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
    fn a_saved_runtime_resolves_by_name() {
        let book = crate::runtime::book::RuntimeBook {
            current: Some("omega".to_string()),
            runtimes: vec![
                crate::runtime::book::SavedRuntime {
                    name: "omega".to_string(),
                    url: "https://omega.example".to_string(),
                    token: "omega-token".to_string(),
                },
                crate::runtime::book::SavedRuntime {
                    name: "local".to_string(),
                    url: "https://127.0.0.1:7443".to_string(),
                    token: "local-token".to_string(),
                },
            ],
        };
        let omega = saved_from_book(&book, "omega").expect("saved");
        assert_eq!(omega.base_url, "https://omega.example");
        assert_eq!(omega.token, "omega-token");
        assert!(!omega.insecure_tls);

        let local = saved_from_book(&book, "local").expect("saved");
        assert!(local.insecure_tls, "localhost credentials are self-signed");

        assert!(saved_from_book(&book, "nope").is_none());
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
        assert!(
            err.message.contains("saved") || err.message.contains("rig runtime login"),
            "{}",
            err.message
        );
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
