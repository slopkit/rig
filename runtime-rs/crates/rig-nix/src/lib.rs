//! What rig knows about invoking nix.
//!
//! `rig-nix` owns the subprocess: which binary, which system triple, which argv,
//! and how a failure reads. It depends on no other rig crate, so changing how rig
//! talks to nix does not mean reasoning about rig's model or its state.
//!
//! `nix eval` is the only path to module data; `source` is the only place that
//! inspects Nix source text (via `rnix`); `narinfo` owns the binary-cache metadata
//! format the writer and the reader share; `process` is the one description of
//! what a failed `nix` command tells the user; `system` is the pure half of the
//! system table; `tls` collects the PEM fragments and points a nix child at them;
//! `command` is the one place a nix command line is spelled and the only place a
//! nix child is started, so a new flag or a new call is one edit and no spawn can
//! miss the CA bundle; `store_path` is what a store path from a card or an image must look
//! like before it becomes an argument.

pub mod bin;
pub mod build;
pub mod cache;
pub mod command;
pub mod error;
pub mod eval;
pub mod hash;
pub mod narinfo;
pub mod path_info;
pub mod prefetch;
pub mod process;
pub mod source;
pub mod store_path;
pub mod system;
pub mod tls;

pub use error::Error;
