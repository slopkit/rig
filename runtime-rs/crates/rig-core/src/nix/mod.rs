//! Nix integration. `nix eval` is the only path to module data; `source` is the
//! only place that inspects Nix source text (via `rnix`); `process` is the one
//! description of what a failed `nix` command tells the user.

pub mod bin;
pub mod build;
pub mod cache;
pub mod eval;
pub mod process;
pub mod source;
