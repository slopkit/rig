//! Anonymous product analytics over plain HTTP.
//!
//! Replaces the `@slopkit/analytics` npm package and the native collector
//! binary: the CLI posts `track` events to `/v1/batch` and metric points to
//! `/v1/metrics` with `Authorization: Basic base64("<writeKey>:")`.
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
