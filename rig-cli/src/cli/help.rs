use clap::CommandFactory;

use crate::cli::args::Cli;

/// Print top-level help, or the help for one first-level command.
pub fn print_help(command: Option<&str>) -> i32 {
    let mut root = Cli::command();
    match command {
        None => {
            let _ = root.print_long_help();
            println!();
            0
        }
        Some(name) => match root.find_subcommand_mut(name) {
            Some(sub) => {
                let _ = sub.print_long_help();
                println!();
                0
            }
            None => {
                eprintln!("error: unknown command '{name}'");
                1
            }
        },
    }
}
