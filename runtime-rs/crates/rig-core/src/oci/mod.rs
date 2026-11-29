//! OCI encoding of rig images: one deterministic tar layer per Nix store path,
//! the card as the config blob, and a per-system index. A lossless encoding of
//! what a Nix build produced, never a second build system.

pub mod image;
pub mod layer;
pub mod manifest;
