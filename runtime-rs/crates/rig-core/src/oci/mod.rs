//! OCI encoding of rig images: one deterministic tar layer per Nix store path,
//! a minimal image config, and a per-system index. A lossless encoding of what
//! a Nix build produced, never a second build system.

pub mod archive;
pub mod distribution;
pub mod image;
pub mod import;
pub mod layer;
pub mod manifest;
pub mod nar;
pub mod overlay;
pub mod registry;
pub mod runnable;
