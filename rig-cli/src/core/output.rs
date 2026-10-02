use std::io::{IsTerminal, Write};

use serde::Serialize;

use crate::cli::args::{ColorWhen, GlobalArgs};
use crate::core::error::RigError;

pub struct Output {
    pub json: bool,
    pub color: bool,
    pub quiet: bool,
    pub verbose: u8,
}

impl Output {
    pub fn from_global(global: &GlobalArgs) -> Self {
        let color = match global.color {
            ColorWhen::Always => true,
            ColorWhen::Never => false,
            ColorWhen::Auto => std::io::stdout().is_terminal(),
        };
        Self {
            json: global.json,
            color,
            quiet: global.quiet,
            verbose: global.verbose,
        }
    }

    pub fn print_json<T: Serialize>(&self, value: &T) {
        println!(
            "{}",
            serde_json::to_string_pretty(value).expect("serialize json")
        );
    }

    pub fn human(&self, line: &str) {
        if !self.quiet {
            println!("{line}");
        }
    }

    pub fn error(&self, err: &RigError) {
        let text = err.format();
        if self.color {
            eprintln!("\x1b[31m{text}\x1b[0m");
        } else {
            eprintln!("{text}");
        }
        let _ = std::io::stderr().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(color: ColorWhen) -> GlobalArgs {
        GlobalArgs {
            json: false,
            color,
            quiet: false,
            verbose: 0,
        }
    }

    #[test]
    fn always_and_never_override_tty_detection() {
        assert!(Output::from_global(&global(ColorWhen::Always)).color);
        assert!(!Output::from_global(&global(ColorWhen::Never)).color);
    }
}
