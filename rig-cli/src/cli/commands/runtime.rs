use serde::Serialize;

use crate::cli::args::RuntimeCmd;
use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::resolve;

#[derive(Serialize)]
struct StatusJson {
    up: bool,
    url: String,
    service: Option<String>,
    version: Option<String>,
}

#[derive(Serialize)]
struct RuntimeListJson<'a> {
    current: Option<&'a str>,
    runtimes: Vec<RuntimeListEntry<'a>>,
}

#[derive(Serialize)]
struct RuntimeListEntry<'a> {
    name: &'a str,
    url: &'a str,
}

pub fn dispatch(cmd: &RuntimeCmd, out: &Output) -> i32 {
    match cmd {
        RuntimeCmd::Status => status(out),
        RuntimeCmd::List => list(out),
        RuntimeCmd::Login { url, name, token } => {
            login(out, url, name.as_deref(), token.as_deref())
        }
        RuntimeCmd::Switch { name } => switch(out, name.as_deref()),
        _ => {
            out.error(&RigError::new(
                "this runtime subcommand is not implemented yet",
            ));
            1
        }
    }
}

fn status(out: &Output) -> i32 {
    let paths = Paths::from_env();
    let endpoint = resolve(&paths);
    let base_url = endpoint.base_url.clone();
    let client = match RuntimeClient::new(endpoint) {
        Ok(client) => client,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    match block_on(client.healthz()) {
        Ok(health) => {
            if out.json {
                out.print_json(&StatusJson {
                    up: true,
                    url: base_url,
                    service: health.service,
                    version: health.version,
                });
            } else {
                out.human(&format!("runtime: up {base_url}"));
                out.human(&format!(
                    "  service: {}",
                    health.service.as_deref().unwrap_or("?")
                ));
                out.human(&format!(
                    "  version: {}",
                    health.version.as_deref().unwrap_or("(none)")
                ));
            }
            0
        }
        Err(err) => {
            if out.json {
                out.print_json(&StatusJson {
                    up: false,
                    url: base_url,
                    service: None,
                    version: None,
                });
            } else {
                out.error(&RigError::new(format!(
                    "runtime: down ({base_url}) — {}",
                    err.message
                )));
            }
            1
        }
    }
}

fn list(out: &Output) -> i32 {
    let paths = Paths::from_env();
    let book = crate::runtime::book::load(&paths);
    if out.json {
        out.print_json(&RuntimeListJson {
            current: book.current.as_deref(),
            runtimes: book
                .runtimes
                .iter()
                .map(|e| RuntimeListEntry {
                    name: &e.name,
                    url: &e.url,
                })
                .collect(),
        });
    } else {
        out.human(&crate::runtime::book::format_list(&book));
    }
    0
}

fn login(out: &Output, url: &str, name: Option<&str>, token: Option<&str>) -> i32 {
    let token = token
        .map(str::to_string)
        .or_else(|| crate::core::env::env_first(&["RIG_RUNTIME_TOKEN", "KIT_RUNTIME_TOKEN"]));
    let token = match token {
        Some(token) => token,
        None => {
            out.error(&RigError::new(
                "runtime login requires --token or RIG_RUNTIME_TOKEN",
            ));
            return 1;
        }
    };
    let paths = Paths::from_env();
    match crate::runtime::book::login(&paths, url, &token, name) {
        Ok(saved) => {
            if out.json {
                out.print_json(&serde_json::json!({ "name": saved.name, "url": saved.url }));
            } else {
                eprintln!("rig: runtime {} → {} (current)", saved.name, saved.url);
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn switch(out: &Output, name: Option<&str>) -> i32 {
    let paths = Paths::from_env();
    let book = crate::runtime::book::load(&paths);
    let name = match name {
        Some(name) => name.to_string(),
        None => {
            let labels: Vec<String> = book.runtimes.iter().map(|e| e.name.clone()).collect();
            if labels.is_empty() {
                out.error(&RigError::new(
                    "no saved runtimes — use `rig runtime login <url>`",
                ));
                return 1;
            }
            match crate::runtime::pick::pick_label(&labels) {
                Ok(Some(label)) => label,
                _ => {
                    out.error(&RigError::new("cancelled"));
                    return 1;
                }
            }
        }
    };
    match crate::runtime::book::switch(&paths, &name) {
        Ok(selected) => {
            eprintln!("rig: current runtime: {} ({})", selected.name, selected.url);
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}
