//! Shared modules live in `rig_core::core`; CLI-only modules stay here.

pub use rig_core::core::{
    async_rt, atomic, card, env, error, http, image_ref, nix_system, paths, tls, url,
};

pub mod output;
pub mod root;
pub mod version;
