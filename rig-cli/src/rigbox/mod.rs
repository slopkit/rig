//! A rig box: a Linux host that runs `rig-runtime` and `t3 serve` side by side,
//! as the same user, with T3's "Rig" provider pointed at this rig. These are
//! the pieces `rig box setup` checks and writes; the command itself is
//! `cli::commands::rigbox`. Design: `docs/superpowers/specs/2026-12-19-rig-box-design.md`.

pub mod acp_config;
pub mod t3_settings;
pub mod unit;
pub mod userns;
