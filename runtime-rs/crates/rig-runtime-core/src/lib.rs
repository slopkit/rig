//! Runtime domain: sessions, backends, filesystem, ACP, triggers, secret-guard,
//! and the web data the server renders. The server binary lives in
//! `rig-runtime`.

pub mod config;
pub mod session;
pub mod store;
