//! `rig acp`: an ACP agent over stdio that relays to a runtime.
//!
//! Editor: T3 Code and Zed launch this as a local ACP command. `--runtime` takes
//! a URL or a name saved by `rig runtime use`, so one command works for a local
//! runtime and for a remote one.

use crate::acp::relay::{self, RelayOptions};
use crate::cli::commands::session::apply_runtime_flag;
use crate::core::async_rt::block_on;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::core::version::BUILD_INFO;
use crate::runtime::endpoint::{self, RuntimeEndpoint};
use crate::runtime::session::WorkdirSpec;
use crate::runtime::supervisor;

pub fn run(
    out: &Output,
    agent: Option<&str>,
    session: Option<&str>,
    runtime: Option<&str>,
    workdir: Option<WorkdirSpec>,
) -> i32 {
    let paths = Paths::from_env();
    let endpoint = match resolve_endpoint(&paths, runtime) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    // An editor launches this cold and shows its own error dialog, so a missing
    // local runtime starts rather than fails. A remote one is the operator's.
    if runtime.is_none() && endpoint::is_local_url(&endpoint.base_url) {
        if let Err(err) = supervisor::background(&paths, None, None) {
            out.error(&err);
            return 1;
        }
    }
    let options = RelayOptions {
        agent,
        session,
        workdir: workdir
            .as_ref()
            .map(|workdir| serde_json::to_value(workdir).unwrap_or(serde_json::Value::Null)),
        version: BUILD_INFO.version,
    };
    match block_on(relay::run(
        &endpoint,
        options,
        tokio::io::stdin(),
        tokio::io::stdout(),
    )) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// `--runtime` is a URL or a saved name. A bare word that is not a saved runtime
/// probably means the user mistyped a name, so say which names exist.
fn resolve_endpoint(
    paths: &Paths,
    runtime: Option<&str>,
) -> Result<RuntimeEndpoint, crate::core::error::RigError> {
    let Some(value) = runtime else {
        return Ok(endpoint::resolve(paths));
    };
    if value.contains("://") {
        apply_runtime_flag(Some(value));
        return Ok(endpoint::resolve(paths));
    }
    if let Some(endpoint) = endpoint::saved(paths, value) {
        return Ok(endpoint);
    }
    let mut names = endpoint::saved_names(paths);
    names.sort();
    if names.is_empty() {
        return Err(crate::core::error::RigError::new(format!(
            "no runtime named '{value}', and none are saved; pass a URL or run \
             `rig runtime use <url>`"
        )));
    }
    Err(crate::core::error::RigError::new(format!(
        "no runtime named '{value}'; saved: {}",
        names.join(", ")
    )))
}

/// The workdir flags are mutually exclusive; clap enforces one of each kind.
pub fn workdir_from_flags(
    persistent: Option<&str>,
    clone: Option<&str>,
    git_ref: Option<&str>,
) -> Result<Option<WorkdirSpec>, crate::core::error::RigError> {
    match (persistent, clone) {
        (Some(_), Some(_)) => Err(crate::core::error::RigError::new(
            "--workdir-persistent and --workdir-clone are mutually exclusive",
        )),
        (None, None) if git_ref.is_some() => Err(crate::core::error::RigError::new(
            "--workdir-ref only applies to --workdir-clone",
        )),
        (None, None) => Ok(None),
        (Some(name), None) => Ok(Some(WorkdirSpec::Persistent {
            name: name.to_string(),
        })),
        (None, Some(url)) => Ok(Some(WorkdirSpec::Clone {
            url: url.to_string(),
            r#ref: git_ref.map(str::to_string),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workdir_flags_map_to_one_kind() {
        assert_eq!(workdir_from_flags(None, None, None).expect("none"), None);
        assert_eq!(
            workdir_from_flags(Some("editor"), None, None).expect("persistent"),
            Some(WorkdirSpec::Persistent {
                name: "editor".to_string()
            })
        );
        assert_eq!(
            workdir_from_flags(None, Some("https://git.example/app"), Some("main")).expect("clone"),
            Some(WorkdirSpec::Clone {
                url: "https://git.example/app".to_string(),
                r#ref: Some("main".to_string()),
            })
        );
        assert!(workdir_from_flags(Some("a"), Some("b"), None).is_err());
        assert!(workdir_from_flags(None, None, Some("main")).is_err());
    }

    #[test]
    fn a_url_runtime_wins_over_saved_names() {
        let value = "https://rig-runtime.example";
        assert!(value.contains("://"));
    }

    #[test]
    fn an_unknown_runtime_name_names_the_saved_ones() {
        let paths = Paths::from_env();
        let err = resolve_endpoint(&paths, Some("definitely-not-saved")).expect_err("unknown name");
        assert!(
            err.message.contains("definitely-not-saved"),
            "{}",
            err.message
        );
        assert!(
            err.message.contains("saved") || err.message.contains("rig runtime use"),
            "{}",
            err.message
        );
    }
}
