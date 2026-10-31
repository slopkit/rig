// Phase 0 scaffolds public API that later phases consume (verbose/quiet output,
// color rules, error hints). Silence dead-code until those callers exist.
#![allow(dead_code)]

mod acp;
mod analytics;
mod cli;
mod core;
mod nix;
mod registry;
mod runtime;
mod session;

fn main() {
    // `args[0]` is the binary path; the analytics command path starts at `args[1]`.
    let args: Vec<String> = std::env::args().skip(1).collect();
    // TS `process.env.RIG_VERSION ?? "dev"`: unset reports `dev`, while a set but
    // empty/invalid value is sanitized to `unknown`. An absent build version
    // never falls back to the local `VERSION` file value.
    let cli_version = match std::env::var("RIG_VERSION") {
        Ok(raw) => analytics::sanitize::sanitize_version(Some(&raw)),
        Err(_) => "dev".to_string(),
    };
    let code = analytics::lifecycle::with_analytics(&args, &cli_version, cli::run);
    std::process::exit(code);
}
