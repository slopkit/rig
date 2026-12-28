//! A rig box: a Linux host that runs `rig-runtime` as a service, and beside it
//! whatever add-ons its owner picked ([`addon`]). These are the pieces `rig box
//! setup` checks and writes; the command itself is `cli::commands::rigbox`.
//! Design: `docs/superpowers/specs/2026-12-19-rig-box-design.md`.

pub mod addon;
pub mod scoped_token;
pub mod step;
pub mod unit;
pub mod userns;
