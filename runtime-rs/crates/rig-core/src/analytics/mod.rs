//! Anonymous product analytics over plain HTTP.
//!
//! Everything here is best-effort. A missing or unreadable config is treated as
//! enabled, and network errors are swallowed so telemetry can never change the
//! result of a command.

pub mod client;
pub mod config;
pub mod event;
pub mod install_id;
pub mod lifecycle;
pub mod sanitize;
#[cfg(target_os = "linux")]
pub mod sender;
