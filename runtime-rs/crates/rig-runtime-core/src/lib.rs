//! Runtime domain: sessions, backends, filesystem, ACP, triggers, secret-guard,
//! and the web data the server renders. The server binary lives in
//! `rig-runtime`.

pub mod acp;
pub mod acp_work;
pub mod analytics;
pub mod backends;
pub mod bwrap;
pub mod config;
pub mod gc;
pub mod harness_runner;
pub mod lifecycle;
pub mod log;
pub mod sandbox;
pub mod schemas;
pub mod secret_guard;
pub mod session;
pub mod session_context;
pub mod session_fs;
pub mod session_git;
pub mod session_logs;
pub mod session_names;
pub mod session_part;
pub mod session_processes;
pub mod session_services;
pub mod session_turn;
pub mod sessions;
pub mod store;
pub mod triggers;
pub mod version;
pub mod web;
