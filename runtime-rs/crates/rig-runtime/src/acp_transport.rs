//! Inbound ACP over the official SDK transport (`agent-client-protocol-http`).
//!
//! Mounted at `/v1/acp` with our auth middleware. A runtime session id is the
//! ACP `sessionId`: `session/new` creates a runtime session, `session/load`
//! attaches and replays the transcript, `session/prompt` streams updates, and
//! `session/cancel` cancels.

use std::sync::Arc;

use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, InitializeRequest, InitializeResponse,
    LoadSessionRequest, LoadSessionResponse, NewSessionRequest, NewSessionResponse, PromptRequest,
    PromptResponse, SessionId, SessionNotification, SessionUpdate, StopReason,
};
use agent_client_protocol::{on_receive_request, Agent, ConnectTo};
use agent_client_protocol_http::{AcpHttpServer, CorsOptions, ServerOptions};
use axum::Router;
use rig_runtime_core::session::SessionSpec;
use rig_runtime_core::sessions::SessionRegistry;

/// Build the `/v1/acp` router (no auth layer; the caller wraps it).
pub fn acp_router(registry: Arc<SessionRegistry>, default_agent: Option<String>) -> Router {
    let server = AcpHttpServer::new(move || build_agent(registry.clone(), default_agent.clone()))
        .with_options(ServerOptions {
            path: "/v1/acp".to_string(),
            health_endpoint: false,
            // The transcript page opens a same-origin WebSocket from the
            // browser, which always sends an `Origin` header. The default
            // `Disabled` CORS rejects any origin, so accept any origin (the
            // endpoint is still cookie/bearer-authenticated).
            cors: CorsOptions::allow_any_origin(),
            ..Default::default()
        });
    server.into_router()
}

fn build_agent(
    registry: Arc<SessionRegistry>,
    default_agent: Option<String>,
) -> impl ConnectTo<agent_client_protocol::Client> {
    let new_registry = registry.clone();
    let new_default = default_agent.clone();
    let load_registry = registry.clone();
    let prompt_registry = registry.clone();

    Agent
        .builder()
        .name("rig-runtime")
        .on_receive_request(
            async move |req: InitializeRequest, responder, _cx| {
                responder.respond(
                    InitializeResponse::new(req.protocol_version)
                        .agent_capabilities(AgentCapabilities::new().load_session(true)),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_req: NewSessionRequest, responder, _cx| {
                let registry = new_registry.clone();
                let agent = new_default
                    .clone()
                    .unwrap_or_else(|| "deepwriter".to_string());
                let mut spec = SessionSpec {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: None,
                    agent,
                    backend: "nix".to_string(),
                    work: None,
                    workdir: None,
                    env: Default::default(),
                };
                match registry.create(&mut spec).await {
                    Ok(record) => {
                        responder.respond(NewSessionResponse::new(SessionId::from(record.id)))
                    }
                    Err(err) => {
                        Err(agent_client_protocol::Error::internal_error().data(err.message))
                    }
                }
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: LoadSessionRequest, responder, cx| {
                let registry = load_registry.clone();
                let id = req.session_id.to_string();
                if registry.get(&id).ok().flatten().is_none() {
                    return Err(agent_client_protocol::Error::invalid_params()
                        .data(format!("unknown session {id}")));
                }
                for update in registry.bridge().transcript(&id) {
                    if let Ok(typed) = serde_json::from_value::<SessionUpdate>(update.update) {
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            typed,
                        ));
                    }
                }
                responder.respond(LoadSessionResponse::new())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: PromptRequest, responder, cx| {
                let registry = prompt_registry.clone();
                let id = req.session_id.to_string();
                let Some(session) = registry.get(&id).ok().flatten() else {
                    return Err(agent_client_protocol::Error::invalid_params()
                        .data(format!("unknown session {id}")));
                };
                let prompt = prompt_text(&req);
                // Clear stale pending updates so only this turn's are streamed.
                let _ = registry.bridge().drain_updates(&id);
                let result = registry.run_turn_and_wait(session, prompt).await;
                // Stream the turn's updates as `session/update` notifications so
                // the transcript client renders them live (not only on reload).
                for update in registry.bridge().drain_updates(&id) {
                    if let Ok(typed) = serde_json::from_value::<SessionUpdate>(update.update) {
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            typed,
                        ));
                    }
                }
                let stop = if result.stop_reason == "error" {
                    StopReason::Refusal
                } else {
                    StopReason::EndTurn
                };
                responder.respond(PromptResponse::new(stop))
            },
            on_receive_request!(),
        )
        .on_receive_notification(
            async move |_notif: CancelNotification, _cx| Ok::<(), agent_client_protocol::Error>(()),
            agent_client_protocol::on_receive_notification!(),
        )
}

fn prompt_text(req: &PromptRequest) -> String {
    let value = serde_json::to_value(&req.prompt).unwrap_or_default();
    let mut out = String::new();
    if let Some(items) = value.as_array() {
        for item in items {
            if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                out.push_str(text);
            }
        }
    }
    out
}
