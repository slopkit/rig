use clap::Parser;

use crate::cli::args::{Cli, Command};
use crate::core::output::Output;
use crate::core::version::{format_version, BUILD_INFO};

pub fn run() -> i32 {
    let argv: Vec<String> = std::env::args().collect();

    if argv.get(1).map(String::as_str) == Some("--version")
        || argv.get(1).map(String::as_str) == Some("-V")
    {
        println!("{}", format_version(&BUILD_INFO));
        return 0;
    }

    let cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return err.exit_code();
        }
    };

    let out = Output::from_global(&cli.global);
    match cli.command {
        Some(Command::Version) => {
            if out.json {
                #[derive(serde::Serialize)]
                struct VersionJson<'a> {
                    version: &'a str,
                    built: &'a str,
                    commit: &'a str,
                }
                out.print_json(&VersionJson {
                    version: BUILD_INFO.version,
                    built: BUILD_INFO.date,
                    commit: BUILD_INFO.sha,
                });
            } else {
                println!("{}", format_version(&BUILD_INFO));
            }
            0
        }
        None => {
            // `rig` with no subcommand prints help (Task 3); for now, usage.
            use clap::CommandFactory;
            let _ = Cli::command().print_help();
            println!();
            0
        }
    }
}
