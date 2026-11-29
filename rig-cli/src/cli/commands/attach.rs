//! `rig attach` and `rig shell`.

use std::io::{IsTerminal, Write};

use crate::core::async_rt::block_on;
use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::attach::{self, AttachOptions, Surface};
use crate::runtime::client::RuntimeClient;
use crate::runtime::endpoint::{is_local_url, resolve_flag};
use crate::runtime::supervisor;

/// Resolve `--runtime` (a URL or a saved name, like every other command) and
/// auto-start the local runtime when no runtime was named.
fn endpoint_and_client(
    out: &Output,
    runtime: Option<&str>,
) -> Result<(crate::runtime::endpoint::RuntimeEndpoint, RuntimeClient), i32> {
    let paths = Paths::from_env();
    let endpoint = match resolve_flag(&paths, runtime) {
        Ok(endpoint) => endpoint,
        Err(err) => {
            out.error(&err);
            return Err(1);
        }
    };
    if runtime.is_none() && is_local_url(&endpoint.base_url) {
        if let Err(err) = supervisor::background(&paths, None, None) {
            out.error(&err);
            return Err(1);
        }
    }
    match RuntimeClient::new(endpoint.clone()) {
        Ok(client) => Ok((endpoint, client)),
        Err(err) => {
            out.error(&err);
            Err(1)
        }
    }
}

pub fn attach(out: &Output, target: &str, runtime: Option<&str>) -> i32 {
    let (endpoint, client) = match endpoint_and_client(out, runtime) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let info = match block_on(client.attach_info(target)) {
        Ok(info) => info,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    if !std::io::stdin().is_terminal() {
        out.print_json(&info);
        eprintln!("hint: run in a TTY for interactive attach");
        return 0;
    }
    let opts = AttachOptions {
        surface: Surface::Attach,
        script_lines: None,
        timeout_ms: 24 * 60 * 60 * 1000,
        raw_secrets: false,
    };
    report(
        out,
        block_on(attach::run(&endpoint, &info, opts)).map(|_| ()),
    )
}

pub fn shell(
    out: &Output,
    target: &str,
    script: Option<&str>,
    raw_secrets: bool,
    runtime: Option<&str>,
) -> i32 {
    let (endpoint, client) = match endpoint_and_client(out, runtime) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let info = match block_on(client.shell_info(target)) {
        Ok(info) => info,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };

    if let Some(script) = script {
        let mut lines: Vec<String> = script
            .split(';')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        lines.push("exit".to_string());
        let opts = AttachOptions {
            surface: Surface::Shell,
            script_lines: Some(lines),
            timeout_ms: 15_000,
            raw_secrets,
        };
        return match block_on(attach::run(&endpoint, &info, opts)) {
            Ok(output) => {
                let stdout = std::io::stdout();
                let mut lock = stdout.lock();
                let _ = lock.write_all(output.as_bytes());
                let _ = lock.flush();
                0
            }
            Err(err) => {
                out.error(&err);
                1
            }
        };
    }

    if !std::io::stdin().is_terminal() {
        out.print_json(&info);
        eprintln!("hint: run in a TTY to attach the session shell");
        return 0;
    }
    let opts = AttachOptions {
        surface: Surface::Shell,
        script_lines: None,
        timeout_ms: 24 * 60 * 60 * 1000,
        raw_secrets,
    };
    report(
        out,
        block_on(attach::run(&endpoint, &info, opts)).map(|_| ()),
    )
}

fn report(out: &Output, result: Result<(), RigError>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}
