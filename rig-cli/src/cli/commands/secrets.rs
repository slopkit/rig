//! `rig secrets check <agent>`.
//!
//! Ports the `secrets` case in `rig/src/index.ts` + `runSecretsCheck` in
//! `rig/src/lib/devenv.ts`: evaluate the agent, collect the secrets declared by
//! its composed layers (compose order, first occurrence wins), resolve values
//! with the secretspec crate, and print one row per secret.

use std::path::Path;

use crate::core::error::RigError;
use crate::core::output::Output;
use crate::core::root::require_kit_root;
use rig_core::session::secrets;

/// Run `rig secrets check`. Returns the process exit code.
pub fn run(root: &Path, agent: &str, out: &Output) -> i32 {
    match check(root, agent) {
        Ok(text) => {
            out.human(&text);
            0
        }
        Err(err) => {
            out.error(&err);
            1
        }
    }
}

fn check(root: &Path, agent: &str) -> Result<String, RigError> {
    require_kit_root(root, "rig secrets")?;
    secrets::check(root, agent)
}
