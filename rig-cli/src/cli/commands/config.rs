//! `rig config analytics [on|off]`.
//!
//! Ports `runConfigCommand` in `analytics-config.ts`. This command must not pay
//! tokio startup: it only touches the config file.

use crate::cli::args::ConfigCmd;
use crate::core::error::RigError;
use crate::core::output::Output;
use rig_core::analytics::config as analytics_config;

const USAGE: &str = "usage: rig config analytics [on|off]";

pub fn dispatch(cmd: &ConfigCmd, out: &Output) -> i32 {
    match cmd {
        ConfigCmd::Analytics { action } => analytics(action.as_deref(), out),
    }
}

fn analytics(action: Option<&str>, out: &Output) -> i32 {
    let path = analytics_config::config_path();

    let enabled = match action {
        None => match analytics_config::load_from(&path) {
            Ok(config) => config.enabled,
            Err(err) => {
                out.error(&err);
                return 1;
            }
        },
        Some("on") => true,
        Some("off") => false,
        Some(_) => {
            out.error(&RigError::new(USAGE));
            return 1;
        }
    };

    if action.is_some() {
        if let Err(err) = analytics_config::set_enabled(&path, enabled) {
            out.error(&err);
            return 1;
        }
    }

    out.human(&format!(
        "analytics: {}",
        if enabled { "on" } else { "off" }
    ));
    0
}
