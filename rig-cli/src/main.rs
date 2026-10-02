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
    std::process::exit(cli::run());
}
