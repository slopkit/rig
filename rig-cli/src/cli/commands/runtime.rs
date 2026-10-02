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

pub fn dispatch(cmd: &RuntimeCmd, out: &Output) -> i32 {
    match cmd {
        RuntimeCmd::Status => status(out),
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
