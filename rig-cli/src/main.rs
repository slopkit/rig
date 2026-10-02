// Phase 0 scaffolds public API that later phases consume (verbose/quiet output,
// color rules, error hints). Silence dead-code until those callers exist.
#![allow(dead_code)]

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
    let cli_version = std::env::var("RIG_VERSION")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| core::version::BUILD_INFO.version.to_string());
    let code = analytics::lifecycle::with_analytics(&args, &cli_version, cli::run);
    std::process::exit(code);
}
