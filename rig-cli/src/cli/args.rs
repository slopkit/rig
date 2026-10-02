use clap::{ArgAction, Args, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Print machine-readable JSON instead of human text.
    #[arg(long, global = true)]
    pub json: bool,

    /// Colorize output.
    #[arg(long, global = true, value_enum, default_value = "auto")]
    pub color: ColorWhen,

    /// Increase log verbosity (repeatable).
    #[arg(short = 'v', long, global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Suppress human output.
    #[arg(short = 'q', long, global = true)]
    pub quiet: bool,
}

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "rig", about = "SlopKit Rig CLI", disable_version_flag = true)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print release version, build date, and commit.
    Version,
}
