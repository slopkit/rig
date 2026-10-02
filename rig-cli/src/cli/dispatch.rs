use crate::core::version::{format_version, BUILD_INFO};

/// Minimal entry point for Task 1. clap replaces this in Task 2.
pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();
    match argv.get(1).map(String::as_str) {
        Some("version") | Some("--version") | Some("-V") => {
            println!("{}", format_version(&BUILD_INFO));
            0
        }
        _ => {
            eprintln!("usage: rig version");
            2
        }
    }
}
