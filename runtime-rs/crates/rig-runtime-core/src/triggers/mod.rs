//! Layer trigger engine. Vendor-blind: only the catalog decides behavior.
//!
//! Ported from `runtime/src/triggers/*.ts`.

pub mod auth;
pub mod catalog;
pub mod dedup;
pub mod handler;
pub mod matching;
pub mod mustache;
pub mod prompt;

pub use catalog::{
    match_route, read_trigger_providers, read_triggers, HmacAuth, HmacTimestamp, ProviderAuth,
    ProviderKind, ProviderRoute, TriggerProvider, TriggerProvidersFile, TriggersFile,
};
