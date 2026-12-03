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
        RuntimeCmd::Start { port, foreground } => start(out, *port, *foreground),
        RuntimeCmd::Restart => restart(out),
        RuntimeCmd::Stop => stop(out),
        RuntimeCmd::Gc => gc(out),
    }
}

fn gc(out: &Output) -> i32 {
    let paths = Paths::from_env();
    let endpoint = resolve(&paths);
    let client = match RuntimeClient::new(endpoint) {
        Ok(client) => client,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    match block_on(client.gc()) {
        Ok(report) => {
            out.print_json(&report);
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn start(out: &Output, port: Option<u16>, foreground: bool) -> i32 {
    let paths = Paths::from_env();
    if foreground {
        return match crate::runtime::supervisor::foreground(&paths, port) {
            Ok(code) => code,
            Err(err) => {
                out.error(&err);
                1
            }
        };
    }
    match crate::runtime::supervisor::background(&paths, port, None) {
        Ok(result) => {
            if out.json {
                out.print_json(&serde_json::json!({
                    "started": result.started,
                    "url": result.url,
                    "connect": result.connect_path.to_string_lossy(),
                }));
            } else {
                let verb = if result.started {
                    "runtime started (background)"
                } else {
                    "runtime already up"
                };
                out.human(&format!("{verb} → {}", result.url));
                out.human(&format!("  config {}", result.connect_path.display()));
                out.human(&format!("  log {}", paths.runtime_log_path().display()));
            }
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn restart(out: &Output) -> i32 {
    let paths = Paths::from_env();
    match crate::runtime::supervisor::restart_background(&paths, None) {
        Ok(result) if result.started => {
            out.human(&format!("runtime restarted → {}", result.url));
            out.human(&format!("  config {}", result.connect_path.display()));
            out.human(&format!("  log {}", paths.runtime_log_path().display()));
            0
        }
        Ok(result) => {
            out.error(&RigError::new(format!(
                "runtime restart did not replace a running runtime ({})",
                result.url
            )));
            1
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn stop(out: &Output) -> i32 {
    let paths = Paths::from_env();
    let endpoint = crate::runtime::endpoint::resolve(&paths);
    match crate::runtime::supervisor::stop(&paths) {
        Ok(()) => {
            // Wait out the drain instead of returning while the runtime is
            // still shutting its sessions down.
            crate::runtime::supervisor::stop_and_wait(&paths, &endpoint);
            out.human(&format!(
                "runtime stopped (pid file {})",
                paths.runtime_pid_path().display()
            ));
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn status(out: &Output) -> i32 {
    let paths = Paths::from_env();
    // A book that names a runtime it cannot load would otherwise be silent: the
    // probe below would quietly target the local default instead.
    let book = crate::runtime::book::load(&paths);
    if let Some(name) = crate::runtime::book::unusable_default(&book) {
        eprintln!(
            "rig: the default runner '{name}' is not saved, so it is not in use; \
             `rig runner add {name} <url>` or `rig runner default <name>`"
        );
    }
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
