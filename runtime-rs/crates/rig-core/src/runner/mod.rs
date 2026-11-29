//! Runners: the identity a runtime proves itself with, and what it publishes
//! about itself at `/.well-known/rig`.

pub mod identity;

pub use identity::{did_ssh_public_key, RunnerIdentity, WellKnown};
