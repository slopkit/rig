//! Shared library used by both the `rig` CLI and the Rust runtime.
//!
//! One source of truth for image refs, cards, paths, Nix evaluation/build/pull,
//! the S3 registry client, local image inventory, analytics, and session
//! secrets. The runtime must not reimplement any of this.

pub mod analytics;
pub mod core;
pub mod nix;
pub mod registry;
pub mod session;
