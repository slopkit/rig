//! Shared library used by both the `rig` CLI and the Rust runtime.
//!
//! One source of truth for image refs, cards, paths, the S3 registry client,
//! local image inventory, analytics, and session secrets. What rig knows about
//! invoking nix lives beside this crate in `rig-nix`. The runtime must not
//! reimplement any of this.

pub mod acp_config;
pub mod analytics;
pub mod core;
pub mod oci;
pub mod registry;
pub mod runner;
pub mod session;
pub mod session_wire;
