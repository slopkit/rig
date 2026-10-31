//! Editor ACP proxy: `rig acp` serves an ACP agent over stdio and relays frames
//! to a rig runtime's `/v1/acp` WebSocket.

pub mod relay;
pub mod sync;
