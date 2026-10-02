//! Nix integration. `nix eval` is the only path to module data; `source` is the
//! only place that inspects Nix source text (via `rnix`).

pub mod bin;
pub mod build;
pub mod cache;
pub mod eval;
pub mod source;
