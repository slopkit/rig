//! What every setup step shares: its state, asking before a change, and
//! running the host's programs.

use std::cell::Cell;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::core::output::Output;

/// Where a step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Done: nothing to change.
    Ok,
    /// Not done yet; `rig box setup` would do it.
    Todo,
    /// A person has to do it (root, another device), or it is information.
    Manual,
    /// Broken: setup cannot fix it by itself.
    Blocked,
}

#[derive(Serialize)]
pub struct StepStatus {
    pub step: &'static str,
    pub state: State,
    pub detail: String,
}

pub struct Prompt {
    yes: bool,
    interactive: bool,
}

impl Prompt {
    pub fn new(yes: bool) -> Self {
        Self {
            yes,
            interactive: std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        }
    }

    /// Ask before a change. `--yes` answers yes; no terminal answers no.
    pub fn confirm(&self, out: &Output, question: &str) -> bool {
        if self.yes {
            out.human(&format!("  {question} yes (--yes)"));
            return true;
        }
        if !self.interactive {
            out.human(&format!(
                "  {question} skipped (no terminal; rerun with --yes)"
            ));
            return false;
        }
        eprint!("  {question} [y/N] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
}

/// What a step has at hand: where it prints, how it asks, and its number.
pub struct Setup<'a> {
    pub out: &'a Output,
    pub prompt: &'a Prompt,
    next: Cell<usize>,
    total: usize,
}

impl<'a> Setup<'a> {
    pub fn new(out: &'a Output, prompt: &'a Prompt, total: usize) -> Self {
        Self {
            out,
            prompt,
            next: Cell::new(1),
            total,
        }
    }

    /// The header of the next step.
    pub fn header(&self, title: &str) {
        let index = self.next.replace(self.next.get() + 1);
        self.out
            .human(&format!("\n[{index}/{}] {title}", self.total));
    }
}

pub fn line(out: &Output, text: &str) {
    out.human(&format!("  {text}"));
}

/// Run a command and keep its output; `None` when it cannot start.
pub fn capture(program: &Path, args: &[&str]) -> Option<std::process::Output> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()
}

pub fn capture_stdout(program: &Path, args: &[&str]) -> Option<String> {
    capture(program, args)
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run a command with the terminal attached, so its own prompts and progress
/// show. Returns whether it succeeded.
pub fn run_attached(out: &Output, mut cmd: Command, shown: &str) -> bool {
    line(out, &format!("$ {shown}"));
    match cmd.status() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            line(out, &format!("failed: {shown} exited with {status}"));
            false
        }
        Err(err) => {
            line(out, &format!("failed: cannot run {shown}: {err}"));
            false
        }
    }
}

pub fn rig_binary() -> PathBuf {
    std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .unwrap_or_else(|_| PathBuf::from("rig"))
}

pub fn home() -> PathBuf {
    PathBuf::from(crate::core::env::env_first(&["HOME"]).unwrap_or_else(|| "/".into()))
}

pub fn user_name() -> String {
    crate::core::env::env_first(&["USER", "LOGNAME"])
        .or_else(|| rig_nix::bin::which_on_path("id").and_then(|id| capture_stdout(&id, &["-un"])))
        .unwrap_or_else(|| "me".into())
}

pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "this-host".into())
}
