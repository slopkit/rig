mod acp;
mod cli;
mod core;
mod registry;
mod render;
mod rigbox;
mod runtime;
mod sync;

fn main() {
    // `__rig-telemetry`: this binary as the child that sends an event.
    #[cfg(target_os = "linux")]
    rig_core::analytics::sender::helper_main();
    // reqwest is built with `rustls-no-provider`: install ring before any client.
    rig_core::core::tls::ensure_crypto_provider();
    // `args[0]` is the binary path; the analytics command path starts at `args[1]`.
    let args: Vec<String> = std::env::args().skip(1).collect();
    // TS `process.env.RIG_VERSION ?? "dev"`: unset reports `dev`, while a set but
    // empty/invalid value is sanitized to `unknown`. An absent build version
    // never falls back to the local `VERSION` file value.
    let cli_version = match std::env::var("RIG_VERSION") {
        Ok(raw) => rig_core::analytics::sanitize::sanitize_version(Some(&raw)),
        Err(_) => "dev".to_string(),
    };
    let code = rig_core::analytics::lifecycle::with_analytics(&args, &cli_version, cli::run);
    std::process::exit(code);
}
