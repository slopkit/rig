//! Nix integration. `nix eval` is the only path to module data; `source` is the
//! only place that inspects Nix source text (via `rnix`).

pub mod source;
