//! Inbound ACP over the official SDK transport (`agent-client-protocol-http`).
//!
//! Mounted at `/v1/acp` with our auth middleware. A runtime session id is the
//! ACP `sessionId`: `session/new` creates a runtime session, `session/load`
//! attaches and replays the transcript, `session/prompt` streams updates, and
//! `session/cancel` cancels.
//!
//! The agent is the session's `model` config option. `session/new` without
//! `_meta.rig.agent` creates an unbound session that offers the runner's agents
//! (see `rig_runtime_core::acp_catalog`); `session/set_config_option` or
//! `session/set_model` binds it, and the agent is fixed once a turn has run.
//! `_rig/agents` lists the catalog without a session.
//!
//! The WebSocket handshake also accepts a short-lived, session-scoped token (in
//! addition to the global bearer token / cookie). A token authenticates exactly
//! one session: the connection may `session/load` that session and prompt it,
//! but it may not create a session or reach another one. The token travels in
//! the `Sec-WebSocket-Protocol` handshake (preferred), the URL query (fallback),
//! or the first ACP message (`initialize._meta.sessionToken`).
//!
//! A token that is not bound to a session (a JWT from `rig runner add` or
//! `rig token mint`, or an editor connect token) and holds `acp` may also
//! arrive as the `Authorization` header. It reaches the sessions it may (a JWT:
//! the ones it created), creates sessions when it holds `session:create`, and
//! offers and binds only the agents its `agents` claim admits. A JWT's secret
//! bag goes into every session it creates, and is resealed whenever the token
//! loads, prompts or binds one of them.

mod admission;
mod notifications;
mod operations;
mod options;
#[cfg(test)]
mod test_support;

pub use admission::{acp_auth, acp_router, HttpRouters};

use rig_runtime_core::tokens::Token;

/// What a connection is allowed to reach.
#[derive(Debug, Clone)]
pub enum AcpScope {
    /// Global bearer/cookie auth: every session.
    Global,
    /// Auth arrives in the first ACP message; restrict until then.
    FirstMessage,
    /// Session token auth: exactly this session.
    Session(String),
    /// A token bound to no session that is not the administrative one: the
    /// sessions it may reach, the agents it admits, and its bag.
    Caller(Box<Token>),
}

impl AcpScope {
    pub(super) fn is_first_message(&self) -> bool {
        matches!(self, AcpScope::FirstMessage)
    }
}

/// An `invalid params` error whose message names the problem.
///
/// JSON-RPC fixes the message for `-32602` as "Invalid params" and puts the
/// detail in `data`; an editor that renders only `message` (T3 Code does) would
/// otherwise show "Provider error: Invalid params" and nothing else. The detail
/// goes in both fields.
fn invalid_params(detail: impl Into<String>) -> agent_client_protocol::Error {
    let detail = detail.into();
    agent_client_protocol::Error::new(-32602, detail.clone()).data(detail)
}

/// An `internal error` that names the problem, for the same reason as
/// [`invalid_params`]. A turn that fails reports why in `data`, and an editor
/// that renders only `message` would otherwise show "Internal error".
fn internal_error(detail: impl Into<String>) -> agent_client_protocol::Error {
    let detail = detail.into();
    agent_client_protocol::Error::new(-32603, detail.clone()).data(detail)
}

#[cfg(test)]
mod tests {
    use super::{internal_error, invalid_params};

    #[test]
    fn invalid_params_names_the_problem_in_the_message() {
        // T3 Code renders only `error.message`, so a canonical "Invalid params"
        // tells a user nothing. The detail belongs in the message too.
        let error = invalid_params("unknown session review-mr-42");
        assert_eq!(i32::from(error.code), -32602);
        assert_eq!(error.message, "unknown session review-mr-42");
        assert_eq!(
            error.data,
            Some(serde_json::json!("unknown session review-mr-42"))
        );
    }

    #[test]
    fn internal_error_names_the_problem_in_the_message() {
        // A failed turn's output used to reach T3 as "Internal error" alone.
        let error = internal_error("service 'flue' exited with code 1");
        assert_eq!(i32::from(error.code), -32603);
        assert_eq!(error.message, "service 'flue' exited with code 1");
        assert_eq!(
            error.data,
            Some(serde_json::json!("service 'flue' exited with code 1"))
        );
    }
}
