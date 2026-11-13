//! What a failed Nix invocation tells the user.
//!
//! Every call site that shells out to `nix` has to answer the same question when
//! the exit status is non-zero: which bytes does the error carry? `eval`,
//! `build`, `copy`, `flake prefetch` and the CLI's own `flake update` each used
//! to spell that rule out, so a change to how a failure reads — trimming, order,
//! the fallback when `nix` printed nothing — meant editing five copies and hoping
//! the sixth was remembered. The rule lives here instead.

use std::process::Output;

/// A failed command's message: its stderr, then its stdout, each trimmed and
/// joined by a newline, or `exit N` when it printed neither.
///
/// stdout is kept because `nix` does not put every failure on stderr: a `nix
/// copy` that cannot reach a substituter reports the missing store path there.
/// The exit code is the fallback so the message never ends in `failed: ` with
/// nothing after it.
pub fn failure_detail(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = [stderr.trim(), stdout.trim()]
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if detail.is_empty() {
        format!("exit {}", output.status.code().unwrap_or(-1))
    } else {
        detail
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    fn failed(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn stderr_then_stdout_each_trimmed() {
        let output = failed(1, "  second\n", "\nfirst  \n");
        assert_eq!(failure_detail(&output), "first\nsecond");
    }

    #[test]
    fn stdout_alone_is_kept() {
        let output = failed(1, "path '/nix/store/x' is not valid\n", "");
        assert_eq!(failure_detail(&output), "path '/nix/store/x' is not valid");
    }

    #[test]
    fn a_silent_failure_names_the_exit_code() {
        assert_eq!(failure_detail(&failed(2, " \n", "")), "exit 2");
    }
}
