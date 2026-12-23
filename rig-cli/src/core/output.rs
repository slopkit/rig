use std::io::{IsTerminal, Write};

use serde::Serialize;

use crate::core::error::RigError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

pub struct Output {
    pub json: bool,
    pub color: bool,
    pub quiet: bool,
    /// Carried from `-v`. Internals (store paths, cache URLs) print only when
    /// it is set; see [`Output::detail`].
    pub verbose: u8,
}

impl Output {
    pub fn new(json: bool, color: ColorChoice, quiet: bool, verbose: u8) -> Self {
        let color = match color {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => std::io::stdout().is_terminal(),
        };
        Self {
            json,
            color,
            quiet,
            verbose,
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

    /// A progress line on stderr, suppressed by `--quiet`. Goes to stderr so
    /// stdout stays the answer a script reads.
    pub fn progress(&self, line: &str) {
        if !self.quiet {
            eprintln!("{line}");
        }
    }

    /// A line for `-v` only: store paths, cache URLs and other internals a user
    /// does not need to run an agent. Goes to stderr so stdout stays the answer.
    pub fn detail(&self, line: &str) {
        if self.verbose > 0 && !self.quiet {
            eprintln!("{line}");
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

    #[test]
    fn always_and_never_override_tty_detection() {
        assert!(Output::new(false, ColorChoice::Always, false, 0).color);
        assert!(!Output::new(false, ColorChoice::Never, false, 0).color);
    }
}
