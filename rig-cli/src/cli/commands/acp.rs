//! `rig acp`: an ACP agent over stdio that relays to a runtime.

use crate::acp::relay::{self, RelayOptions};
use crate::cli::commands::session::apply_runtime_flag;
use crate::core::async_rt::block_on;
use crate::core::output::Output;
use crate::core::paths::Paths;
use crate::runtime::{endpoint, supervisor};

use crate::core::version::BUILD_INFO;

pub fn run(out: &Output, agent: Option<&str>, session: Option<&str>, runtime: Option<&str>) -> i32 {
    apply_runtime_flag(runtime);
    let paths = Paths::from_env();
    let endpoint = endpoint::resolve(&paths);
    // An editor launches this cold and shows its own error dialog, so a missing
    // local runtime must start rather than fail.
    if runtime.is_none() && endpoint::is_local_url(&endpoint.base_url) {
        if let Err(err) = supervisor::background(&paths, None, None) {
            out.error(&err);
            return 1;
        }
    }
    let options = RelayOptions {
        agent,
        session,
        version: BUILD_INFO.version,
    };
    match block_on(relay::run(
        &endpoint,
        options,
        tokio::io::stdin(),
        tokio::io::stdout(),
    )) {
        Ok(()) => 0,
        Err(err) => {
            out.error(&err);
            1
        }
    }
}
