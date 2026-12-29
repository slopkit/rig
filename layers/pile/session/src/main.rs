//! What an agent's session does for Pile. The `pile` layer runs it:
//!
//! - `pile-session credential get`: git's password for the server,
//! - `pile-session mcp`: the Thread's tools, for a harness that starts MCP
//!   servers itself,
//! - `pile-session turns`: a service of the session that the runtime tells
//!   about turns. It looks at the checkouts around every tool call.
//!
//! Pile uploads a new token for every Turn, so each request reads the file
//! again. The token is never an argument, in a variable or in what is logged.

mod calls;
mod credential;
mod edits;
mod mcp;
mod pile;
mod secrets;
mod send;
mod snapshot;
mod turns;
mod wire;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["credential", what] => credential::run(what),
        ["mcp"] => within(mcp::run()),
        ["turns"] => within(turns::run()),
        _ => Err("usage: pile-session credential get | mcp | turns".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("pile-session: {why}");
            ExitCode::FAILURE
        }
    }
}

fn within(work: impl Future<Output = Result<(), String>>) -> Result<(), String> {
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| format!("cannot start: {e}"))?;
    let done = runtime.block_on(work);
    // Reading standard input blocks a thread that nothing can wake.
    runtime.shutdown_background();
    done
}
