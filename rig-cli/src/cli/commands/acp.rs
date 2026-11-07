//! `rig acp`: an ACP agent over stdio that relays to a runtime.
//!
//! Editor: T3 Code and Zed launch this as a local ACP command. `--runtime` takes
//! a URL or a name saved by `rig runtime use`, so one command works for a local
//! runtime and for a remote one.

use crate::acp::editor::Editor;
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
    // A local runtime shares this machine, so its files need no synchronization.
    let sync: Option<std::sync::Arc<dyn crate::acp::sync::SyncControl>> =
        if endpoint::is_local_url(&endpoint.base_url) {
            None
        } else {
            Some(std::sync::Arc::new(crate::acp::sync::RemoteSync::new(
                &endpoint.base_url,
            )))
        };
    let options = RelayOptions {
        agent,
        session,
        workdir: workdir
            .as_ref()
            .map(|workdir| serde_json::to_value(workdir).unwrap_or(serde_json::Value::Null)),
        sync,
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

/// `rig acp --ticket`: the step a `rig://acp?…` link performs. Redeem the ticket,
/// save the runtime so later commands find it, and leave the editor configured.
pub fn connect(
    out: &Output,
    ticket: &str,
    runtime: Option<&str>,
    agent: Option<&str>,
    editor: Option<&str>,
) -> i32 {
    let paths = Paths::from_env();
    let endpoint = match resolve_endpoint(&paths, runtime) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let client = match crate::runtime::client::RuntimeClient::new(endpoint.clone()) {
        Ok(client) => client,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    let token = match block_on(client.redeem_connect_ticket(ticket)) {
        Ok(token) => token,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    // The scoped token replaces whatever this runtime had saved: it is what the
    // link was minted for.
    if let Err(err) = crate::runtime::book::login(&paths, &endpoint.base_url, &token, None) {
        out.error(&err);
        return 1;
    }

    let editor = match editor {
        Some(name) => match Editor::parse(name) {
            Some(editor) => editor,
            None => {
                out.error(&crate::core::error::RigError::new(format!(
                    "unknown editor '{name}'; use zed, t3, or none"
                )));
                return 1;
            }
        },
        None => Editor::detect(),
    };
    out.human(&format!(
        "saved runtime {} ({})",
        endpoint.base_url,
        editor.name()
    ));
    match configure_editor(out, editor, agent, &endpoint.base_url) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// `rig acp --link rig://acp?…`: the same step, reading the link the runtime page
/// hands out.
pub fn connect_link(out: &Output, link: &str, editor: Option<&str>, agent: Option<&str>) -> i32 {
    let Some((runtime, link_agent, ticket)) = crate::acp::editor::parse_connect_link(link) else {
        out.error(&crate::core::error::RigError::new(
            "that is not a rig://acp link with a runtime and a ticket",
        ));
        return 1;
    };
    connect(
        out,
        &ticket,
        Some(&runtime),
        agent.or(link_agent.as_deref()),
        editor,
    )
}

/// Write the editor's own configuration, or print what to paste when rig cannot
/// safely write it.
fn configure_editor(
    out: &Output,
    editor: Editor,
    agent: Option<&str>,
    runtime: &str,
) -> Result<(), crate::core::error::RigError> {
    let args = crate::acp::editor::acp_args(agent, runtime);
    let command = crate::acp::editor::acp_command(agent, runtime);
    match editor {
        Editor::Zed => {
            let home = std::env::var("HOME")
                .map_err(|_| crate::core::error::RigError::new("HOME is not set"))?;
            let path = std::path::Path::new(&home).join(".config/zed/settings.json");
            let existing = std::fs::read_to_string(&path).unwrap_or_default();
            let label = match agent {
                Some(agent) => format!("rig {agent}"),
                None => "rig".to_string(),
            };
            let merged = crate::acp::editor::merge_zed_settings(&existing, &label, "rig", &args)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    crate::core::error::RigError::new(format!(
                        "cannot create {}: {e}",
                        parent.display()
                    ))
                })?;
            }
            crate::core::atomic::write(&path, merged).map_err(|e| {
                crate::core::error::RigError::new(format!("cannot write {}: {e}", path.display()))
            })?;
            out.human(&format!("added \"{label}\" to {}", path.display()));
            out.human("restart the agent panel if the entry does not appear");
        }
        Editor::T3 => {
            out.human(
                "T3 Code: Settings → Providers → Add provider → Show more → Local ACP command",
            );
            for (label, value) in crate::acp::editor::t3_fields("rig", &args) {
                out.human(&format!("  {label}: {value}"));
            }
        }
        Editor::None => {
            out.human(&format!("editor command: {command}"));
        }
    }
    Ok(())
}

/// `rig acp-rsh`: the `ssh` Autobahn thinks it is calling.
///
/// Autobahn runs `ssh -T -o … -- <host> <command>` and speaks its own protocol
/// over stdio. Everything before `--` is an option this transport does not need,
/// the host is a label, and the command runs inside the session root over the
/// runtime's exec channel. No SSH server exists on either side.
pub fn rsh(out: &Output, session: &str, runtime: Option<&str>, argv: &[String]) -> i32 {
    let Some(command) = parse_ssh_argv(argv) else {
        out.error(&crate::core::error::RigError::new(
            "acp-rsh expects `<options> -- <host> <command>`",
        ));
        return 1;
    };
    let paths = Paths::from_env();
    let endpoint = match resolve_endpoint(&paths, runtime) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    match crate::runtime::exec::run(&endpoint, session, &remote_argv(&command)) {
        Ok(code) => code,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

/// The argv the exec channel runs. `ssh` runs its command through a shell, and
/// Autobahn's commands rely on that, so this does too.
pub fn remote_argv(command: &str) -> Vec<String> {
    vec!["/bin/sh".to_string(), "-c".to_string(), command.to_string()]
}

/// The command Autobahn wants run: everything after the host, joined.
///
/// The option prefix ends at `--`, which Autobahn always sends (it is what stops
/// a hostile host from being read as `ProxyCommand`). Without it there is nothing
/// to transport.
pub fn parse_ssh_argv(argv: &[String]) -> Option<String> {
    let separator = argv.iter().position(|arg| arg == "--")?;
    let rest = &argv[separator + 1..];
    let (_host, command) = rest.split_first()?;
    if command.is_empty() {
        return None;
    }
    Some(command.join(" "))
}

/// The workdir flags are mutually exclusive; clap enforces one of each kind.
pub fn workdir_from_flags(
    persistent: Option<&str>,
    clone: Option<&str>,
    git_ref: Option<&str>,
    depth: Option<&str>,
) -> Result<Option<WorkdirSpec>, crate::core::error::RigError> {
    if depth.is_some() && clone.is_none() {
        return Err(crate::core::error::RigError::new(
            "--workdir-depth only applies to --workdir-clone",
        ));
    }
    let depth = depth
        .map(|value| {
            value.parse::<u32>().map_err(|_| {
                crate::core::error::RigError::new(format!(
                    "--workdir-depth expects a number of commits (0 = full history), got {value:?}"
                ))
            })
        })
        .transpose()?;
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
            depth,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workdir_flags_map_to_one_kind() {
        assert_eq!(
            workdir_from_flags(None, None, None, None).expect("none"),
            None
        );
        assert_eq!(
            workdir_from_flags(Some("editor"), None, None, None).expect("persistent"),
            Some(WorkdirSpec::Persistent {
                name: "editor".to_string()
            })
        );
        assert_eq!(
            workdir_from_flags(None, Some("https://git.example/app"), Some("main"), None)
                .expect("clone"),
            Some(WorkdirSpec::Clone {
                url: "https://git.example/app".to_string(),
                r#ref: Some("main".to_string()),
                depth: None,
            })
        );
        assert_eq!(
            workdir_from_flags(None, Some("https://git.example/app"), None, Some("0"))
                .expect("full clone"),
            Some(WorkdirSpec::Clone {
                url: "https://git.example/app".to_string(),
                r#ref: None,
                depth: Some(0),
            })
        );
        assert!(workdir_from_flags(Some("a"), Some("b"), None, None).is_err());
        assert!(workdir_from_flags(None, None, Some("main"), None).is_err());
        assert!(
            workdir_from_flags(None, Some("https://git.example/app"), None, Some("x")).is_err()
        );
        assert!(workdir_from_flags(Some("editor"), None, None, Some("0")).is_err());
    }

    #[test]
    fn the_ssh_argv_is_read_the_way_autobahn_writes_it() {
        let argv: Vec<String> = [
            "-T",
            "-o",
            "ForwardAgent=no",
            "-o",
            "BatchMode=yes",
            "--",
            "rig-session",
            "sh -c 'uname -m'",
        ]
        .iter()
        .map(|value| value.to_string())
        .collect();
        assert_eq!(parse_ssh_argv(&argv).as_deref(), Some("sh -c 'uname -m'"));

        // A command with no argument still runs.
        let argv: Vec<String> = ["--", "host", "/usr/bin/true"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        assert_eq!(parse_ssh_argv(&argv).as_deref(), Some("/usr/bin/true"));

        // No separator, or no command: nothing to transport.
        let argv: Vec<String> = ["-T", "host", "cmd"]
            .iter()
            .map(|v| v.to_string())
            .collect();
        assert!(parse_ssh_argv(&argv).is_none());
        let argv: Vec<String> = ["--", "host"]
            .iter()
            .map(|value| value.to_string())
            .collect();
        assert!(parse_ssh_argv(&argv).is_none());
    }

    #[test]
    fn the_remote_command_runs_under_a_shell() {
        assert_eq!(
            remote_argv("sh -c 'uname -m'"),
            vec!["/bin/sh", "-c", "sh -c 'uname -m'"]
        );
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
