//! ACP protocol session operations: the connection builder and its request
//! handlers.

use std::collections::HashMap;
use std::sync::Arc;

use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, CloseSessionRequest, CloseSessionResponse,
    InitializeRequest, InitializeResponse, ListSessionsRequest, ListSessionsResponse,
    LoadSessionRequest, LoadSessionResponse, Meta, NewSessionRequest, PromptRequest,
    SessionCapabilities, SessionCloseCapabilities, SessionId, SessionInfo, SessionListCapabilities,
};
use agent_client_protocol::{
    on_receive_request, Agent, Client, ConnectTo, ConnectionTo, JsonRpcRequest,
};
use rig_core::session_wire::{PromptAuthor, WorkdirSpec};
use rig_runtime_core::acp_catalog::{same_agent, MODEL_CONFIG_ID};
use rig_runtime_core::session::{ListedSession, SessionRecord, SessionSpec, SessionStatus};
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::store::SessionUsage;
use rig_runtime_core::tokens::{scope, Token, TokenStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use crate::workdir_authority::{home_mapping, MappedWorkdir};

use super::admission::{
    adopt_acp_creator, allowed_session, authorized_session, caller_bag, caller_of, creator_of,
    reseal, token_scope, SharedScope, META_SESSION_TOKEN,
};
use super::notifications::{
    expired_notice, relay_session_updates, run_prompt_turn, send_ext, send_git_state_later,
    send_session_context, transcript_notifications, turn_event_json, Follower, LiveSessions,
    RelayBarrier, TurnRegistry,
};
use super::options::{
    apply_model, catalog_for, config_options_json, rig_fs_meta, session_answer, session_choices,
    watch_session_fs,
};
use super::{internal_error, invalid_params};

/// `session/new`, answered as JSON so the answer can carry `models`
/// (`SessionModelState`) next to `configOptions`: the schema crate dropped the
/// field from its typed response, and clients that do not read config options
/// (and T3 Code as a fallback) still read it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/new", response = Value)]
#[serde(transparent)]
struct NewSession(NewSessionRequest);

/// `session/load`, answered as JSON for the same reason as [`NewSession`].
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/load", response = Value)]
#[serde(transparent)]
struct LoadSession(LoadSessionRequest);

/// `session/set_config_option`. The only option is `model`, which picks the
/// agent (and the harness model of a composite value).
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/set_config_option", response = Value)]
#[serde(rename_all = "camelCase")]
struct SetConfigOption {
    session_id: SessionId,
    config_id: String,
    value: Value,
}

/// `session/set_model`: the same switch for clients that read
/// `SessionModelState` instead of config options.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "session/set_model", response = Value)]
#[serde(rename_all = "camelCase")]
struct SetModel {
    session_id: SessionId,
    model_id: String,
}

/// `_rig/agents`: the catalog a session's `model` option offers, without a
/// session. Takes no parameters.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_rig/agents", response = Value)]
#[serde(transparent)]
struct ListAgents(Value);

/// `_rig/cancel_turn`: stop a turn whoever started it. `session/cancel` stops
/// only what this connection asked for. Answers `{ "cancelled": bool }`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_rig/cancel_turn", response = Value)]
#[serde(rename_all = "camelCase")]
struct CancelTurn {
    session_id: SessionId,
    turn_id: String,
}

/// `_rig/follow_turns`: from now on this connection receives a `_rig/turn`
/// notification for every turn that starts or ends in a session it reaches.
/// Answers the turns running now.
#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcRequest)]
#[request(method = "_rig/follow_turns", response = Value)]
#[serde(transparent)]
struct FollowTurns(Value);
#[derive(Clone)]
struct ConnectionContext {
    registry: Arc<SessionRegistry>,
    tokens: Arc<TokenStore>,
    scope: SharedScope,
    live_sessions: LiveSessions,
    cancels: TurnRegistry,
}

impl ConnectionContext {
    /// Every session, whoever asks: the caller filters. The records are
    /// decoded on a thread that serves no requests.
    async fn all_sessions(&self) -> Result<Vec<ListedSession>, agent_client_protocol::Error> {
        let registry = self.registry.clone();
        tokio::task::spawn_blocking(move || registry.list_without_secrets())
            .await
            .map_err(|err| internal_error(format!("the session list stopped: {err}")))?
            .map_err(|err| internal_error(err.message))
    }
}

pub(super) fn build_agent(
    registry: Arc<SessionRegistry>,
    tokens: Arc<TokenStore>,
    scope: SharedScope,
) -> impl ConnectTo<agent_client_protocol::Client> {
    let context = ConnectionContext {
        registry,
        tokens,
        scope,
        live_sessions: LiveSessions::default(),
        cancels: TurnRegistry::default(),
    };
    let initialize_context = context.clone();
    let new_context = context.clone();
    let config_context = context.clone();
    let model_context = context.clone();
    let agents_context = context.clone();
    let cancel_turn_context = context.clone();
    let follow_context = context.clone();
    let close_context = context.clone();
    let load_context = context.clone();
    let list_context = context.clone();
    let prompt_context = context.clone();
    let cancel_context = context.clone();

    Agent
        .builder()
        .name("rig-runtime")
        .on_receive_request(
            async move |req: InitializeRequest, responder, _cx| {
                let first_message = initialize_context
                    .scope
                    .lock()
                    .expect("acp scope")
                    .is_first_message();
                if first_message {
                    let token = req
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get(META_SESSION_TOKEN))
                        .and_then(|value| value.as_str());
                    let Some(token) = token else {
                        return Err(invalid_params("initialize must carry _meta.sessionToken"));
                    };
                    let Some(token) = initialize_context.tokens.validate(token) else {
                        return Err(invalid_params("invalid or expired session token"));
                    };
                    let Some(scope) = token_scope(token) else {
                        return Err(invalid_params("session token is missing the acp scope"));
                    };
                    *initialize_context.scope.lock().expect("acp scope") = scope;
                }
                let mut capabilities = AgentCapabilities::new().load_session(true);
                capabilities.session_capabilities = SessionCapabilities::new()
                    .list(SessionListCapabilities::new())
                    // Closing stops a session this client created and keeps it
                    // loadable, which is what an editor's thread teardown
                    // wants. Any other session is only let go of.
                    .close(SessionCloseCapabilities::new());
                responder.respond(
                    InitializeResponse::new(req.protocol_version).agent_capabilities(capabilities),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |NewSession(req): NewSession, responder, cx| {
                // A session token is bound to an existing session; it may not
                // create new sessions.
                match allowed_session(&new_context.scope) {
                    Ok(None) => {}
                    Ok(Some(_)) => {
                        return Err(invalid_params("session token cannot create sessions"));
                    }
                    Err(err) => return Err(err),
                }
                let caller = caller_of(&new_context.scope);
                if caller
                    .as_ref()
                    .is_some_and(|token| !token.allows(scope::SESSION_CREATE))
                {
                    return Err(invalid_params(
                        "this token cannot create sessions (it lacks session:create)",
                    ));
                }
                let registry = new_context.registry.clone();
                let rig = rig_meta(&req.meta)?;
                // A session of a home's owner may work in the home; an
                // explicit `_meta.rig.workdir` keeps its own meaning.
                let mapped = match (caller.as_ref(), rig.workdir.is_none()) {
                    (Some(token), true) => {
                        home_mapping(token, &registry, &req.cwd.to_string_lossy())
                            .map_err(invalid_params)?
                    }
                    _ => None,
                };
                let (workdir, cwd) = session_target(&req, &rig, mapped.as_ref())?;
                // The mapping is the runtime's own `host` workdir: a holder's
                // home, which it already owns. Any other needs the authority
                // main's rule asks for.
                if mapped.is_none() && matches!(workdir, Some(WorkdirSpec::Host { .. })) {
                    let administrative = caller.as_ref().is_none_or(Token::is_administrative);
                    if let Some(reason) =
                        rig_runtime_core::session_ns::host_workdir_refusal(administrative)
                    {
                        return Err(invalid_params(reason));
                    }
                }
                let backend = rig.backend.clone().unwrap_or_else(|| "nix".to_string());
                let id = uuid::Uuid::new_v4().to_string();
                if let (Some(token), Some(agent)) = (caller.as_ref(), rig.agent.as_deref()) {
                    if !token.admits_agent(agent) {
                        return Err(invalid_params(format!(
                            "this token cannot create {agent} sessions"
                        )));
                    }
                }
                registry
                    .claim_workdir(
                        workdir.as_ref(),
                        &id,
                        caller.as_ref().and_then(Token::tenant).as_deref(),
                    )
                    .map_err(|err| invalid_params(err.message))?;
                let bag = caller_bag(&new_context.tokens, caller.as_ref())?;
                let Some(agent) = rig.agent.clone() else {
                    // No agent: the client picks one from the `model` option.
                    // Nothing starts until it does. The caller's bag waits on
                    // the row for the bind.
                    let mut record = registry
                        .begin_unbound(&id, &backend, workdir, Some(cwd))
                        .map_err(|err| internal_error(err.message))?;
                    if let Some(bag) = &bag {
                        if let Some(adopted) = registry
                            .adopt_bag(&id, bag)
                            .map_err(|err| internal_error(err.message))?
                        {
                            record = adopted;
                        }
                    }
                    if let Some(creator) = caller.as_ref().and_then(Token::creator_token) {
                        if let Some(adopted) = registry
                            .adopt_creator(&id, &creator)
                            .map_err(|err| internal_error(err.message))?
                        {
                            record = adopted;
                        }
                    }
                    if let Some(adopted) = adopt_acp_creator(&registry, &new_context.scope, &id)? {
                        record = adopted;
                    }
                    return responder.respond(session_answer(
                        json!({"sessionId": id}),
                        &registry,
                        &record,
                        caller.as_ref(),
                    ));
                };
                let mut spec = new_session_spec(agent, backend, workdir, cwd, id);
                spec.bag = bag;
                spec.creator_token = caller.as_ref().and_then(Token::creator_token);
                if let Some(name) = rig.name.as_deref() {
                    if name.trim().is_empty() {
                        return Err(invalid_params("_meta.rig.name is empty"));
                    }
                    spec.name = Some(name.to_string());
                }
                // An editor's `session/new` must not wait for an image pull or
                // a build. The record exists as `creating` right away; the first
                // prompt waits for it to settle, and the paths arrive as a
                // `_rig/session_fs` notification once they exist.
                let mut record = registry
                    .begin_create(&mut spec)
                    .map_err(|err| internal_error(err.message))?;
                let id = record.id.clone();
                if let Some(adopted) = adopt_acp_creator(&registry, &new_context.scope, &id)? {
                    record = adopted;
                }
                let registry_for_create = registry.clone();
                tokio::spawn(async move {
                    registry_for_create.run_create(spec).await;
                });
                responder.respond(session_answer(
                    json!({"sessionId": id}),
                    &registry,
                    &record,
                    caller.as_ref(),
                ))?;
                let watcher = cx.clone();
                cx.spawn(async move {
                    watch_session_fs(registry, watcher, id, caller).await;
                    Ok::<(), agent_client_protocol::Error>(())
                })?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: SetConfigOption, responder, cx| {
                if req.config_id != MODEL_CONFIG_ID {
                    return Err(invalid_params(format!(
                        "unknown config option {}; this agent offers only {MODEL_CONFIG_ID}",
                        req.config_id
                    )));
                }
                let Some(value) = req.value.as_str() else {
                    return Err(invalid_params(format!(
                        "{MODEL_CONFIG_ID} takes an agent name, not {}",
                        req.value
                    )));
                };
                let registry = config_context.registry.clone();
                let session =
                    authorized_session(&config_context.scope, &registry, &req.session_id)?;
                let caller = caller_of(&config_context.scope);
                let record = apply_model(
                    &registry,
                    &config_context.tokens,
                    &cx,
                    session,
                    value,
                    caller.clone(),
                )
                .await?;
                responder.respond(json!({
                    "configOptions": config_options_json(&session_choices(
                        &registry,
                        &record,
                        caller.as_ref(),
                    )),
                }))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: SetModel, responder, cx| {
                let registry = model_context.registry.clone();
                let session = authorized_session(&model_context.scope, &registry, &req.session_id)?;
                let caller = caller_of(&model_context.scope);
                apply_model(
                    &registry,
                    &model_context.tokens,
                    &cx,
                    session,
                    &req.model_id,
                    caller,
                )
                .await?;
                responder.respond(json!({}))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_req: ListAgents, responder, _cx| {
                allowed_session(&agents_context.scope)?;
                let registry = agents_context.registry.clone();
                let caller = caller_of(&agents_context.scope);
                let agents: Vec<Value> = catalog_for(&registry, caller.as_ref())
                    .into_iter()
                    .map(|agent| {
                        let models = registry.agent_models(&agent.value);
                        json!({
                            "value": agent.value,
                            "name": agent.name,
                            "models": models,
                        })
                    })
                    .collect();
                responder.respond(json!({ "agents": agents }))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: CancelTurn, responder, _cx| {
                let session = authorized_session(
                    &cancel_turn_context.scope,
                    &cancel_turn_context.registry,
                    &req.session_id,
                )?;
                let cancelled = cancel_turn_context
                    .registry
                    .bridge()
                    .cancel_turn(&session.id, &req.turn_id);
                responder.respond(json!({ "cancelled": cancelled }))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_req: FollowTurns, responder, cx: ConnectionTo<Client>| {
                allowed_session(&follow_context.scope)?;
                let mut events = follow_context.registry.bridge().turn_events();
                let running: Vec<Value> = follow_context
                    .all_sessions()
                    .await?
                    .iter()
                    .map(AsRef::<SessionRecord>::as_ref)
                    .filter_map(|record| {
                        let turn = follow_context.registry.bridge().active_turn(&record.id)?;
                        // Reads the session whole, so only one that has a turn.
                        authorized_session(
                            &follow_context.scope,
                            &follow_context.registry,
                            &SessionId::from(record.id.clone()),
                        )
                        .ok()?;
                        Some(json!({"sessionId": record.id, "turnId": turn}))
                    })
                    .collect();
                responder.respond(json!({ "running": running }))?;
                let relay = cx.clone();
                let registry = follow_context.registry.clone();
                let scope = follow_context.scope.clone();
                cx.spawn(async move {
                    loop {
                        tokio::select! {
                            _ = relay.incoming_closed() => break,
                            event = events.recv() => match event {
                                Ok(event) => {
                                    let id = SessionId::from(event.session_id.clone());
                                    if authorized_session(&scope, &registry, &id).is_ok() {
                                        send_ext(&relay, "_rig/turn", turn_event_json(&event));
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => {}
                                Err(broadcast::error::RecvError::Closed) => break,
                            },
                        }
                    }
                    Ok::<(), agent_client_protocol::Error>(())
                })
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: CloseSessionRequest, responder, _cx| {
                let registry = close_context.registry.clone();
                let requested = req.session_id.clone();
                let session = authorized_session(&close_context.scope, &registry, &requested)?;
                // This connection stops following the session either way.
                let relay = close_context
                    .live_sessions
                    .lock()
                    .expect("acp live sessions")
                    .remove(&session.id);
                if let Some((Some(relay), _)) = relay {
                    relay.end();
                }
                // A client that opened a session someone else started (a
                // trigger, the API, another editor) lets go of it, and its
                // work goes on. The one that created it is done with it:
                // closing stops the processes and keeps the session loadable.
                let created_by = session.acp.as_ref().and_then(|acp| acp.created_by.clone());
                if created_by.is_some() && created_by == creator_of(&close_context.scope) {
                    registry
                        .stop(&session.id)
                        .await
                        .map_err(|err| internal_error(err.message))?;
                }
                responder.respond(CloseSessionResponse::new())?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |LoadSession(req): LoadSession, responder, cx| {
                let registry = load_context.registry.clone();
                let requested = req.session_id.clone();
                let mut session = authorized_session(&load_context.scope, &registry, &requested)?;
                let caller = caller_of(&load_context.scope);
                reseal(&registry, &load_context.tokens, caller.as_ref(), &session);
                let id = session.id.clone();
                // A recycled session lost its home, not its thread: start it
                // over under the same id and say so once.
                // An editor reopens a thread long after the session settled.
                // Attaching to a dead session would answer prompts into
                // nothing, so bring it back first, unless the client only
                // reads until it prompts.
                let rig = rig_meta(&req.meta)?;
                let resume = rig.resume.unwrap_or(true);
                let renewed = resume && session.status == SessionStatus::Recycled;
                if resume {
                    session = bring_back(&registry, session).await?;
                }
                // Subscribe before taking the snapshot, under one bridge lock:
                // everything that already happened is replayed, everything after
                // it is live, and nothing is sent twice or lost in between.
                let bridge = registry.bridge().clone();
                // A client that says how far it is gets the rest only, row by
                // row with their positions.
                enum Updates {
                    Live(broadcast::Receiver<Value>),
                    Numbered(Follower, u64),
                }
                let updates = match rig.after {
                    Some(after) => {
                        let (follower, total) =
                            Follower::start(&cx, &bridge, &id, &requested, after)?;
                        Updates::Numbered(follower, total)
                    }
                    None => {
                        // A long transcript takes a while to decode, and what
                        // this thread would do next waits for it.
                        let (bridge, id, shown) = (bridge.clone(), id.clone(), requested.clone());
                        let (updates, history) = tokio::task::spawn_blocking(move || {
                            let (updates, history) = bridge.subscribe_with_snapshot(&id);
                            (updates, transcript_notifications(&shown, &history))
                        })
                        .await
                        .map_err(|err| internal_error(err.to_string()))?;
                        for notification in history {
                            let _ = cx.send_notification(notification);
                        }
                        Updates::Live(updates)
                    }
                };
                // Push the session's context when the transcript attaches. It
                // stays before the answer: the chat takes an idle one that
                // comes later for the end of a turn. The Git and Diff tabs get
                // their state last (`send_git_state_later`).
                send_session_context(&cx, &session);
                if renewed {
                    if let Some(notice) = expired_notice(&requested) {
                        let _ = cx.send_notification(notice);
                    }
                }
                let mut answer =
                    serde_json::to_value(LoadSessionResponse::new().meta(rig_fs_meta(&session)))
                        .unwrap_or_else(|_| json!({}));
                answer["_meta"]["rig"]["activeTurn"] = json!(bridge.active_turn(&id));
                if let Updates::Numbered(_, total) = &updates {
                    answer["_meta"]["rig"]["position"] = json!(total);
                }
                responder.respond(session_answer(answer, &registry, &session, caller.as_ref()))?;
                if renewed {
                    // Like `session/new`: the fresh home's paths arrive once
                    // the create settles.
                    let watcher = cx.clone();
                    let watch_registry = registry.clone();
                    let watch_id = id.clone();
                    let watch_caller = caller.clone();
                    cx.spawn(async move {
                        watch_session_fs(watch_registry, watcher, watch_id, watch_caller).await;
                        Ok::<(), agent_client_protocol::Error>(())
                    })?;
                }

                // A browser refresh drops the connection mid-turn. Without a
                // relay the new connection only sees the replay snapshot and
                // never the chunks the running turn keeps producing, because
                // those go to the connection that sent the prompt. Follow the
                // session until this connection closes so a reloaded page
                // streams again.
                let (barrier, barriers) = mpsc::unbounded_channel();
                let first_attach = {
                    let mut live = load_context
                        .live_sessions
                        .lock()
                        .expect("acp live sessions");
                    let (relay, _) = live.entry(id).or_default();
                    let first = relay.is_none();
                    if first {
                        *relay = Some(RelayBarrier(barrier));
                    }
                    first
                };
                if first_attach {
                    let relay = cx.clone();
                    // The transcript keeps the client's own session id, which
                    // may be the name it pinned.
                    let session_id = requested;
                    cx.spawn(async move {
                        match updates {
                            Updates::Live(updates) => {
                                relay_session_updates(relay, session_id, updates, barriers).await
                            }
                            Updates::Numbered(follower, _) => follower.relay(barriers).await,
                        }
                    })?;
                }
                send_git_state_later(&cx, load_context.live_sessions.clone(), session)
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: ListSessionsRequest, responder, _cx| {
                let rig = rig_meta(&req.meta)?;
                let cwd = req
                    .cwd
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned());
                // A session token lists its own session only, and a connection
                // that has not authorized yet lists nothing.
                let allowed = allowed_session(&list_context.scope)?;
                let caller = caller_of(&list_context.scope);
                let sessions: Vec<ListedSession> = list_context
                    .all_sessions()
                    .await?
                    .into_iter()
                    .filter(|record| allowed.as_ref().is_none_or(|id| record.as_ref().id == *id))
                    .filter(|record| {
                        caller
                            .as_ref()
                            .is_none_or(|token| token.reaches_session(record.as_ref()))
                    })
                    .collect();
                let usage = list_context
                    .registry
                    .session_usage()
                    .map_err(|err| internal_error(err.message))?;
                responder.respond(ListSessionsResponse::new(list_infos(
                    sessions,
                    &usage,
                    cwd.as_deref(),
                    rig.agent.as_deref(),
                )))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |req: PromptRequest, responder, cx| {
                let registry = prompt_context.registry.clone();
                let requested = req.session_id.clone();
                let session = authorized_session(&prompt_context.scope, &registry, &requested)?;
                let caller = caller_of(&prompt_context.scope);
                reseal(&registry, &prompt_context.tokens, caller.as_ref(), &session);
                // ADR rule: a session never falls back to a default agent. The
                // first prompt needs the one the client picked.
                if session.status == SessionStatus::Unbound {
                    return Err(invalid_params(format!(
                        "session {} has no agent yet; pick one in the model picker ({})",
                        session.id,
                        rig_runtime_core::acp_catalog::describe(&catalog_for(
                            &registry,
                            caller.as_ref()
                        ))
                    )));
                }
                // A client that loaded with `resume: false` may prompt a session
                // no turn can wake by itself.
                let session = if session.status.is_resumable() {
                    session
                } else {
                    bring_back(&registry, session).await?
                };
                let prompt = prompt_text(&req);
                let rig = rig_meta(&req.meta)?;
                let author = rig.author;
                let turn_id = rig.turn_id.unwrap_or_else(uuid::Uuid::new_v4).to_string();
                let cancellation = responder.cancellation();
                let cancels = prompt_context.cancels.clone();
                let live = prompt_context.live_sessions.clone();
                let cx_task = cx.clone();
                // Run the turn off the dispatch loop so a second prompt is read
                // immediately and queues behind this one (the per-session FIFO
                // in `harness_runner`), instead of blocking the reader.
                cx.spawn(async move {
                    run_prompt_turn(
                        registry,
                        cancels,
                        cx_task,
                        session,
                        requested,
                        prompt,
                        author,
                        turn_id,
                        responder,
                        cancellation,
                        live,
                    )
                    .await
                })?;
                Ok(())
            },
            on_receive_request!(),
        )
        .on_receive_notification(
            async move |notif: CancelNotification, _cx| {
                // A scoped connection may only cancel its own session; a
                // cross-session cancel is dropped rather than surfaced. The
                // client may name the session instead of using its id.
                let Ok(session) = authorized_session(
                    &cancel_context.scope,
                    &cancel_context.registry,
                    &notif.session_id,
                ) else {
                    return Ok::<(), agent_client_protocol::Error>(());
                };
                if let Some(turn_id) = cancel_context.registry.bridge().active_turn(&session.id) {
                    cancel_context.cancels.cancel(&turn_id);
                }
                // A prompt queued behind the running turn belongs to the same
                // request to stop, so it settles as cancelled instead of
                // running after the editor moved on.
                cancel_context.cancels.cancel_session(&session.id);
                Ok::<(), agent_client_protocol::Error>(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
}

/// Start a session that is not live again: a recycled one over under the same
/// id, any other from where it stopped. An unbound session has nothing to
/// bring back, it waits for its agent.
async fn bring_back(
    registry: &Arc<SessionRegistry>,
    session: SessionRecord,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    match session.status {
        SessionStatus::Recycled => renew_recycled(registry, &session.id).await,
        SessionStatus::Unbound => Ok(session),
        status if status.is_live() => Ok(session),
        _ => registry.resume(&session.id).await.map_err(|err| {
            internal_error(format!(
                "cannot resume session {}: {}",
                session.id, err.message
            ))
        }),
    }
}

/// Start a recycled session over under its own id and begin its create in the
/// background, as `session/new` does. The first prompt waits for it to settle.
async fn renew_recycled(
    registry: &Arc<SessionRegistry>,
    id: &str,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    let (record, spec) = registry
        .renew_recycled(id)
        .await
        .map_err(|err| internal_error(format!("cannot restart session {id}: {}", err.message)))?;
    let create = registry.clone();
    tokio::spawn(async move {
        create.run_create(spec).await;
    });
    Ok(record)
}

/// Where a `session/new` puts the files: the workdir and the guest path.
///
/// `cwd` is the guest workdir, because that is where the client has the
/// project; the host side is the same path on a runtime that shares the
/// machine, or whatever `_meta.rig.workdir` names. Checked at `session/new`
/// whether or not an agent comes with it, so a mistake fails there instead of
/// at the first turn.
///
/// A home mapping (`mapped`, [`home_mapping`]) puts the files in the home
/// session's worktree. Who may ask for any other `host` workdir is the
/// caller's check (`session_ns::host_workdir_refusal`).
fn session_target(
    req: &NewSessionRequest,
    rig: &RigMeta,
    mapped: Option<&MappedWorkdir>,
) -> Result<(Option<WorkdirSpec>, String), agent_client_protocol::Error> {
    if let Some(mapped) = mapped {
        let workdir = WorkdirSpec::Host {
            path: mapped.host_path.clone(),
        };
        return Ok((Some(workdir), req.cwd.to_string_lossy().into_owned()));
    }
    if let Some(reason) = rig_runtime_core::bwrap::guest_workdir_error(&req.cwd.to_string_lossy()) {
        return Err(invalid_params(reason));
    }
    // Name mistakes are the client's, so they fail `session/new` instead of
    // surfacing as a create failure on the first turn.
    if let Some(WorkdirSpec::Persistent { name }) = rig.workdir.as_ref() {
        rig_runtime_core::session_fs::validate_workdir_name(name)
            .map_err(|err| invalid_params(err.message))?;
    }
    let cwd = req.cwd.to_string_lossy().into_owned();
    let workdir = match rig.workdir.clone() {
        Some(workdir) => Some(workdir),
        None => {
            if !std::path::Path::new(&cwd).is_dir() {
                return Err(invalid_params(format!(
                    "cwd {cwd} does not exist on the runtime host; pass _meta.rig.workdir \
                     to clone it or use a persistent workdir"
                )));
            }
            Some(WorkdirSpec::Host { path: cwd.clone() })
        }
    };
    Ok((workdir, cwd))
}

/// The session a `session/new` with an agent creates.
fn new_session_spec(
    agent: String,
    backend: String,
    workdir: Option<WorkdirSpec>,
    cwd: String,
    id: String,
) -> SessionSpec {
    SessionSpec {
        id,
        name: None,
        agent,
        backend,
        work: None,
        workdir,
        guest_workdir: Some(cwd),
        env: Default::default(),
        workspace: None,
        pull: Default::default(),
        home_seed: None,
        bag: None,
        creator_token: None,
        trigger_key: None,
    }
}

/// The `session/list` view: live and settled sessions for one editor project.
/// A session that reported its tokens carries them in `_meta.rig`: `usage`
/// (`used`, `size` and the last turn's `breakdown`) and `lastRequestAt`.
fn list_infos(
    sessions: Vec<impl AsRef<SessionRecord>>,
    usage: &HashMap<String, SessionUsage>,
    cwd: Option<&str>,
    agent: Option<&str>,
) -> Vec<SessionInfo> {
    let mut infos = Vec::new();
    for session in &sessions {
        let session = session.as_ref();
        // An unbound session is an editor's probe or a thread that never
        // picked an agent: nothing to list.
        if matches!(
            session.status,
            SessionStatus::Recycled | SessionStatus::Unbound
        ) {
            continue;
        }
        let guest = session
            .fs
            .as_ref()
            .map(|fs| fs.guest_workdir().to_string())
            .unwrap_or_else(|| rig_runtime_core::bwrap::GUEST_WORKDIR.to_string());
        if cwd.is_some_and(|cwd| guest != cwd) {
            continue;
        }
        if agent.is_some_and(|agent| !same_agent(&session.agent, agent)) {
            continue;
        }
        let mut info = SessionInfo::new(SessionId::from(session.id.clone()), guest);
        info.title = session.name.clone();
        info.updated_at = Some(
            session
                .last_active_at
                .clone()
                .unwrap_or_else(|| session.created_at.clone()),
        );
        if let Some(report) = usage.get(&session.id) {
            let mut meta = Meta::new();
            meta.insert(
                "rig".to_string(),
                json!({"usage": report.usage, "lastRequestAt": report.last_request_at}),
            );
            info.meta = Some(meta);
        }
        infos.push(info);
    }
    infos
}

/// `_meta.rig` on a request: what the proxy knows and ACP does not.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RigMeta {
    agent: Option<String>,
    backend: Option<String>,
    workdir: Option<WorkdirSpec>,
    /// The session's name, as `POST /v1/sessions` takes it. Names are unique
    /// on the runner, so a taken one fails `session/new`; a client that
    /// shares one session between processes (the memory layer's `ask`)
    /// creates by name and looks the session up with `session/list`, whose
    /// `title` is the name. Without it the runner allocates one.
    name: Option<String>,
    /// On `session/load`: `false` attaches to a session without starting it
    /// (or starting a recycled one over). A prompt does that when it comes.
    resume: Option<bool>,
    /// On `session/prompt`: the turn's id, a UUID the client picked, so it
    /// recognizes its own turn from the first event. Without it the runtime
    /// picks one.
    turn_id: Option<uuid::Uuid>,
    /// On `session/load`: how many of the session's updates the client has.
    /// Only the ones behind them are sent, and every update, replayed or live,
    /// says its position in `_meta.position`. The first load of a session on a
    /// connection decides this for the connection.
    after: Option<u64>,
    /// On `session/prompt`: who wrote the prompt. Shown in the transcript,
    /// never used to decide anything.
    author: Option<PromptAuthor>,
}

fn rig_meta(meta: &Option<Meta>) -> Result<RigMeta, agent_client_protocol::Error> {
    let Some(value) = meta.as_ref().and_then(|meta| meta.get("rig")) else {
        return Ok(RigMeta::default());
    };
    serde_json::from_value(value.clone())
        .map_err(|err| invalid_params(format!("invalid _meta.rig: {err}")))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp_transport::admission::ws_scope;
    use crate::acp_transport::test_support::{bound_record, frame_text, upgrade_headers};
    use crate::acp_transport::AcpScope;
    use crate::test_support::{
        init_repo, sandboxed_git_available, seed_session_as, seed_session_with_fs, test_state,
    };
    use crate::AppState;
    use agent_client_protocol::{Channel, RawJsonRpcMessage, TransportFrame};
    use axum::http::header;
    use axum::http::header::HeaderValue;
    use futures_util::StreamExt as _;
    use rig_runtime_core::store::SessionStore;
    use rig_runtime_core::tokens::ADMIN_OWNER;
    use serde_json::json;
    use std::sync::Mutex;

    fn new_request(cwd: &str) -> NewSessionRequest {
        NewSessionRequest::new(std::path::PathBuf::from(cwd))
    }

    fn record(id: &str, agent: &str, guest: &str, status: SessionStatus) -> SessionRecord {
        let mut record = SessionRecord::new(
            id.to_string(),
            Some(id.to_string()),
            agent.to_string(),
            "nix".to_string(),
            "2026-10-31T00:00:00.000Z".to_string(),
        );
        record.status = status;
        record.fs = Some(rig_runtime_core::session_fs::SessionFs {
            home_dir: "/data/home".to_string(),
            workdir_host_path: "/data/workdir".to_string(),
            guest_workdir: guest.to_string(),
            root_store_path: "/nix/store/root".to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        record
    }

    #[test]
    fn session_new_without_an_agent_still_checks_where_the_files_go() {
        // An unbound session starts nothing, but a cwd it could never bind
        // fails at `session/new`, not when the agent is picked.
        let err = session_target(&new_request("/home/dev/missing"), &RigMeta::default(), None)
            .expect_err("missing cwd");
        assert!(format!("{err:?}").contains("_meta.rig.workdir"));
    }

    #[test]
    fn session_new_maps_cwd_to_the_guest_workdir() {
        // Not `tempfile`: /tmp is reserved inside the sandbox (it is a tmpfs),
        // so a project there is refused by design.
        let home = rig_core::core::env::var("HOME").expect("HOME");
        let cwd =
            std::path::Path::new(&home).join(format!("rig-acp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cwd).expect("project dir");
        let (workdir, guest) = session_target(
            &new_request(&cwd.to_string_lossy()),
            &RigMeta::default(),
            None,
        )
        .expect("target");
        let spec = new_session_spec(
            "deepwriter".to_string(),
            "nix".to_string(),
            workdir,
            guest,
            "s1".to_string(),
        );
        assert_eq!(spec.agent, "deepwriter");
        assert_eq!(
            spec.guest_workdir.as_deref(),
            Some(cwd.to_string_lossy().as_ref())
        );
        match spec.workdir {
            Some(WorkdirSpec::Host { path }) => assert_eq!(path, cwd.to_string_lossy()),
            other => panic!("expected a host workdir, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn session_new_honours_a_workdir_override_for_a_missing_cwd() {
        let rig = RigMeta {
            agent: Some("deepwriter".to_string()),
            backend: Some("nix".to_string()),
            workdir: Some(WorkdirSpec::Persistent {
                name: "editor".to_string(),
            }),
            name: None,
            ..Default::default()
        };
        let (workdir, guest) =
            session_target(&new_request("/home/dev/project"), &rig, None).expect("target");
        assert_eq!(guest, "/home/dev/project");
        assert!(matches!(workdir, Some(WorkdirSpec::Persistent { .. })));
    }

    #[test]
    fn session_new_refuses_a_guest_path_the_sandbox_needs() {
        let err = session_target(&new_request("/etc"), &RigMeta::default(), None)
            .expect_err("reserved path");
        assert!(format!("{err:?}").contains("guest workdir"));
    }

    #[test]
    fn a_home_mapping_binds_the_home_worktree_at_the_cwd() {
        let mapped = MappedWorkdir {
            home_session: "h1".to_string(),
            host_path: "/data/sessions/h1/home/.t3/worktrees/p/t1".to_string(),
        };
        let (workdir, guest) = session_target(
            &new_request("/home/agent/.t3/worktrees/p/t1"),
            &RigMeta::default(),
            Some(&mapped),
        )
        .expect("mapped");
        assert_eq!(guest, "/home/agent/.t3/worktrees/p/t1");
        assert_eq!(
            workdir,
            Some(WorkdirSpec::Host {
                path: mapped.host_path.clone()
            })
        );
        // Without the mapping the same cwd is the agent home, refused.
        let err = session_target(
            &new_request("/home/agent/.t3/worktrees/p/t1"),
            &RigMeta::default(),
            None,
        )
        .expect_err("inside the home");
        assert!(format!("{err:?}").contains("agent home"), "{err:?}");
    }

    #[test]
    fn session_list_filters_by_project_agent_and_recycled() {
        let sessions = vec![
            record("a", "deepwriter", "/home/dev/one", SessionStatus::Idle),
            record(
                "b",
                "repo.slopkit.dev/deepwriter:latest",
                "/home/dev/one",
                SessionStatus::Stopped,
            ),
            record("c", "slack-agent", "/home/dev/one", SessionStatus::Idle),
            record("d", "deepwriter", "/home/dev/two", SessionStatus::Idle),
            record("e", "deepwriter", "/home/dev/one", SessionStatus::Recycled),
        ];

        let none = HashMap::new();
        let all = list_infos(sessions.clone(), &none, None, None);
        assert_eq!(all.len(), 4, "recycled sessions are hidden");

        let project = list_infos(sessions.clone(), &none, Some("/home/dev/one"), None);
        let ids: Vec<String> = project.iter().map(|i| i.session_id.to_string()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);

        let mine = list_infos(
            sessions.clone(),
            &none,
            Some("/home/dev/one"),
            Some("deepwriter"),
        );
        let ids: Vec<String> = mine.iter().map(|i| i.session_id.to_string()).collect();
        assert_eq!(ids, vec!["a", "b"], "the image ref matches the bare name");

        let stopped = list_infos(sessions, &none, None, Some("slack-agent"));
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].title.as_deref(), Some("c"));
    }

    #[test]
    fn session_meta_rejects_malformed_values() {
        let mut meta = Meta::new();
        meta.insert("rig".to_string(), serde_json::json!({"agent": 7}));
        assert!(rig_meta(&Some(meta)).is_err());
        let mut meta = Meta::new();
        meta.insert(
            "rig".to_string(),
            serde_json::json!({
                "agent": "deepwriter",
                "turnId": "0b54bbd5-22a6-4b8f-b54e-1ad8bcf2ba39",
                "unknown": true,
            }),
        );
        let parsed = rig_meta(&Some(meta)).expect("unknown keys are ignored");
        assert_eq!(parsed.agent.as_deref(), Some("deepwriter"));
        assert_eq!(
            parsed.turn_id.map(|id| id.to_string()).as_deref(),
            Some("0b54bbd5-22a6-4b8f-b54e-1ad8bcf2ba39")
        );
        assert!(rig_meta(&None).expect("absent meta").agent.is_none());
    }

    /// One ACP connection to [`build_agent`] over an in-memory channel.
    struct Wire {
        peer: Channel,
        next_id: u64,
        connection: tokio::task::JoinHandle<()>,
    }

    impl Wire {
        fn connect(registry: Arc<SessionRegistry>) -> Self {
            let tokens = Arc::new(TokenStore::new(
                "global",
                TokenStore::DEFAULT_SESSION_TTL_MS,
            ));
            Self::connect_as(registry, tokens, AcpScope::Global)
        }

        fn connect_as(
            registry: Arc<SessionRegistry>,
            tokens: Arc<TokenStore>,
            scope: AcpScope,
        ) -> Self {
            let (transport, peer) = Channel::duplex();
            let agent = build_agent(registry, tokens, Arc::new(Mutex::new(scope)));
            let connection = tokio::spawn(async move {
                let _ = agent.connect_to(transport).await;
            });
            Self {
                peer,
                next_id: 1,
                connection,
            }
        }

        /// Send a request without waiting for its response; returns its id.
        fn send(&mut self, method: &str, params: Value) -> u64 {
            let id = self.next_id;
            self.next_id += 1;
            let message: RawJsonRpcMessage = serde_json::from_value(
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            )
            .expect("a request");
            self.peer
                .tx
                .unbounded_send(TransportFrame::Single(message))
                .expect("send");
            id
        }

        /// Every frame that arrives until the connection is quiet for a second,
        /// far longer than git takes on a test repository.
        async fn frames(&mut self) -> Vec<Value> {
            let mut frames = Vec::new();
            while let Ok(Some(TransportFrame::Single(message))) =
                tokio::time::timeout(std::time::Duration::from_secs(1), self.peer.rx.next()).await
            {
                frames.push(serde_json::to_value(&message).expect("json"));
            }
            frames
        }

        /// The next frame, waiting as long as a loaded runner needs.
        async fn frame(&mut self) -> Value {
            loop {
                let next =
                    tokio::time::timeout(std::time::Duration::from_secs(60), self.peer.rx.next());
                let frame = next.await.expect("a frame in time").expect("a frame");
                if let TransportFrame::Single(message) = frame {
                    return serde_json::to_value(&message).expect("json");
                }
            }
        }

        /// Send a request and return its response, skipping notifications.
        async fn call(&mut self, method: &str, params: Value) -> Value {
            let id = self.send(method, params);
            loop {
                let frame =
                    tokio::time::timeout(std::time::Duration::from_secs(5), self.peer.rx.next())
                        .await
                        .expect("an answer in time")
                        .expect("a frame");
                let TransportFrame::Single(message) = frame else {
                    continue;
                };
                let value = serde_json::to_value(&message).expect("json");
                if value.get("method").is_none() && value["id"] == json!(id) {
                    return value;
                }
            }
        }
    }

    #[tokio::test]
    async fn session_list_carries_the_last_usage_and_request_time() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let asked = seed_session_as(&state, "oracle", Some("asked"));
        let fresh = seed_session_as(&state, "oracle", Some("fresh"));
        // Straight to this runtime's store: the tests share one bridge, whose
        // store is the last registry's.
        let usage = json!({
            "used": 963, "size": 1000000,
            "breakdown": {"inputTokens": 3, "outputTokens": 60, "cachedReadTokens": 900},
        });
        let asked_at = "2026-12-25T13:11:21.153Z";
        SessionStore::open(dir.path())
            .expect("store")
            .record_session_usage(
                &asked,
                &SessionUsage {
                    usage: usage.clone(),
                    last_request_at: asked_at.into(),
                },
            )
            .expect("recorded");

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let listed = wire.call("session/list", json!({})).await;
        let sessions = listed["result"]["sessions"].as_array().expect("sessions");
        assert_eq!(sessions.len(), 2);
        let meta = |id: &str| {
            sessions
                .iter()
                .find(|session| session["sessionId"] == *id)
                .expect("listed")["_meta"]
                .clone()
        };
        assert_eq!(
            meta(&asked),
            json!({"rig": {"usage": usage, "lastRequestAt": asked_at}})
        );
        assert_eq!(meta(&fresh), Value::Null, "nothing reported yet");
    }

    #[tokio::test]
    async fn closing_a_session_stops_it_only_for_the_client_that_created_it() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let started_by = |creator: Option<&str>| {
            let id = seed_session_as(&state, "echo", None);
            if let Some(creator) = creator {
                state
                    .registry
                    .adopt_acp_creator(&id, creator)
                    .expect("adopted");
            }
            let mut record = store.get(&id).expect("get").expect("record");
            record.status = SessionStatus::Idle;
            record.token_jti = Some("owner".into());
            store.upsert(&record).expect("upsert");
            id
        };
        let caller = |jti: &str, delegate_of: Option<&str>| {
            AcpScope::Caller(Box::new(Token {
                jti: Some(jti.into()),
                delegate_of: delegate_of.map(str::to_string),
                scopes: vec![scope::ACP.into()],
                ..Default::default()
            }))
        };
        let owner = || caller("owner", None);
        let home = || caller("home", Some("owner"));
        let session = |id: &str| AcpScope::Session(id.to_string());

        for (creator, scope, stops) in [
            (Some("owner"), Some(owner()), true),
            (Some("home"), Some(home()), true),
            (Some(ADMIN_OWNER), None, true),
            // A trigger or the API started it.
            (None, Some(owner()), false),
            (None, None, false),
            // The home's client opened what its owner's editor started.
            (Some("owner"), Some(home()), false),
            (Some("owner"), None, false),
        ] {
            let id = started_by(creator);
            let case = format!("created by {creator:?}, closed by {scope:?}");
            let mut wire = Wire::connect_as(
                state.registry.clone(),
                state.tokens.clone(),
                scope.unwrap_or(AcpScope::Global),
            );
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            let closed = wire.call("session/close", json!({"sessionId": id})).await;
            assert!(closed.get("error").is_none(), "{case}: {closed}");
            let status = store.get(&id).expect("get").expect("record").status;
            let expected = if stops {
                SessionStatus::Stopped
            } else {
                SessionStatus::Idle
            };
            assert_eq!(status, expected, "{case}");
        }

        // A session-bound token creates nothing, so it ends nothing.
        let id = started_by(Some("owner"));
        let mut wire = Wire::connect_as(state.registry.clone(), state.tokens.clone(), session(&id));
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        wire.call("session/close", json!({"sessionId": id})).await;
        assert_eq!(
            store.get(&id).expect("get").expect("record").status,
            SessionStatus::Idle
        );
    }

    /// Every `_rig/turn` that arrives within a moment, as (session, turn, state).
    async fn turns_seen(wire: &mut Wire) -> Vec<(String, String, String)> {
        let mut seen = Vec::new();
        while let Ok(Some(TransportFrame::Single(message))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), wire.peer.rx.next()).await
        {
            let value = serde_json::to_value(&message).expect("json");
            if value["method"] == "_rig/turn" {
                let text = |key: &str| value["params"][key].as_str().unwrap_or("").to_string();
                seen.push((text("sessionId"), text("turnId"), text("state")));
            }
        }
        seen
    }

    #[tokio::test]
    async fn a_client_follows_and_cancels_only_the_turns_of_sessions_it_reaches() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let owned_by = |jti: &str| {
            let id = seed_session_as(&state, "echo", None);
            let mut record = store.get(&id).expect("get").expect("record");
            record.status = SessionStatus::Idle;
            record.token_jti = Some(jti.into());
            store.upsert(&record).expect("upsert");
            id
        };
        let (mine, theirs) = (owned_by("me"), owned_by("them"));
        let bridge = state.registry.bridge().clone();
        bridge.begin_turn(&mine, "running-mine");
        let their_turn = bridge.begin_turn(&theirs, "running-theirs");

        let scope = AcpScope::Caller(Box::new(Token {
            jti: Some("me".into()),
            scopes: vec![scope::ACP.into()],
            ..Default::default()
        }));
        let mut wire = Wire::connect_as(state.registry.clone(), state.tokens.clone(), scope);
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let followed = wire.call("_rig/follow_turns", json!({})).await;
        assert_eq!(
            followed["result"]["running"],
            json!([{"sessionId": mine, "turnId": "running-mine"}])
        );

        bridge.end_turn(&theirs, "end_turn");
        bridge.end_turn(&mine, "end_turn");
        let cancelled = bridge.begin_turn(&mine, "next");
        assert_eq!(
            turns_seen(&mut wire).await,
            [
                (mine.clone(), "running-mine".into(), "ended".into()),
                (mine.clone(), "next".into(), "running".into()),
            ]
        );

        let cancel = |session: &str, turn: &str| json!({"sessionId": session, "turnId": turn});
        let stale = wire
            .call("_rig/cancel_turn", cancel(&mine, "running-mine"))
            .await;
        assert_eq!(stale["result"], json!({"cancelled": false}));
        let done = wire.call("_rig/cancel_turn", cancel(&mine, "next")).await;
        assert_eq!(done["result"], json!({"cancelled": true}));
        cancelled.notified().await;

        bridge.begin_turn(&theirs, "again");
        let refused = wire
            .call("_rig/cancel_turn", cancel(&theirs, "again"))
            .await;
        assert!(refused["error"].is_object(), "{refused}");
        drop(their_turn);
        bridge.end_turn(&mine, "cancelled");
        bridge.end_turn(&theirs, "end_turn");
    }

    /// A harness that writes down what it is asked, and works on a prompt until
    /// the file `<asked>.done` is there.
    async fn busy_harness(session: &str, asked: &std::path::Path) -> tokio::process::Child {
        const SCRIPT: &str = r#"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"session/new"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fresh"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      until [ -e "$0.done" ]; do sleep 0.05; done
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  esac
done
"#;
        let mut child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(SCRIPT)
            .arg(asked)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("a harness");
        let client = rig_runtime_core::acp_work::connect_acp_work(
            child.stdin.take().expect("stdin"),
            child.stdout.take().expect("stdout"),
            Some(5_000),
            "/home/agent/workdir",
            &[],
            None,
        )
        .await
        .expect("connected");
        rig_runtime_core::session_services::register_acp_work(session, client);
        child
    }

    async fn until(what: &str, holds: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !holds() {
            assert!(std::time::Instant::now() < deadline, "{what}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn a_running_turn_outlives_its_connection_and_a_waiting_one_does_not() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (home, workdir) = (dir.path().join("home"), dir.path().join("workdir"));
        for dir in [&home, &workdir] {
            std::fs::create_dir_all(dir).expect("directory");
        }
        // No command: the runtime starts nothing beside the harness below.
        let services = json!({"services": {"harness": {"command": [], "work": {"kind": "acp"}}}});
        std::fs::write(home.join("services.json"), services.to_string()).expect("services");
        std::fs::write(home.join("harness.json"), r#"{"mode":"service"}"#).expect("harness");
        let id = crate::test_support::seed_session_with_fs(&state, dir.path(), &home, &workdir);
        let asked = dir.path().join("asked");
        let _harness = busy_harness(&id, &asked).await;
        let heard =
            |what: &str| std::fs::read_to_string(&asked).is_ok_and(|asked| asked.contains(what));
        let bridge = state.registry.bridge().clone();

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let prompt =
            |text: &str| json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]});
        wire.send("session/prompt", prompt("the first"));
        until("the harness works", || heard("the first")).await;
        wire.send("session/prompt", prompt("the second"));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let running = bridge.active_turn(&id);
        wire.connection.abort();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(bridge.active_turn(&id), running);
        let status = || {
            let record = state.registry.get(&id).expect("get");
            record.expect("record").status
        };
        assert_eq!(status(), SessionStatus::Running);

        // Who comes back asks for more, and waits for the harness like anyone.
        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let third = wire.send("session/prompt", prompt("the third"));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!heard("the third"), "the harness is at work");
        std::fs::write(dir.path().join("asked.done"), "").expect("done");
        let frames = wire.frames().await;
        let answer = frames.iter().find(|frame| frame["id"] == json!(third));
        assert_eq!(
            answer.expect("answered")["result"]["stopReason"],
            "end_turn"
        );
        assert!(heard("the third") && !heard("the second"), "{frames:?}");
        assert!(!heard("session/cancel"));
        assert_eq!(status(), SessionStatus::Idle);
    }

    /// `session/list`, `_rig/follow_turns` and `GET /v1/sessions` as they
    /// answered when each read every session whole (`all`) and then asked, one
    /// by one, whether the caller reaches it.
    fn lists_before(
        state: &AppState,
        all: Vec<SessionRecord>,
        scope: &AcpScope,
        token: &Token,
    ) -> [Value; 3] {
        let scope: SharedScope = Arc::new(Mutex::new(scope.clone()));
        let allowed = allowed_session(&scope).expect("authorized");
        let caller = caller_of(&scope);
        let running: Vec<Value> = all
            .iter()
            .filter(|record| {
                let id = SessionId::from(record.id.clone());
                authorized_session(&scope, &state.registry, &id).is_ok()
            })
            .filter_map(|record| {
                let turn = state.registry.bridge().active_turn(&record.id)?;
                Some(json!({"sessionId": record.id, "turnId": turn}))
            })
            .collect();
        let rest: Vec<SessionRecord> = all
            .iter()
            .filter(|record| crate::ws::may_enter(token, record) || token.manages_session(record))
            .cloned()
            .collect();
        let listed: Vec<SessionRecord> = all
            .into_iter()
            .filter(|record| allowed.as_ref().is_none_or(|id| record.id == *id))
            .filter(|record| {
                caller
                    .as_ref()
                    .is_none_or(|token| token.reaches_session(record))
            })
            .collect();
        [
            json!(list_infos(listed, &HashMap::new(), None, None)),
            json!(running),
            json!(rest),
        ]
    }

    #[tokio::test]
    async fn every_caller_lists_and_follows_what_it_did_with_the_secrets_opened() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let mut crowd = crate::test_support::crowd(&state).await;
        for id in crowd.sessions.iter().step_by(3) {
            state
                .registry
                .bridge()
                .begin_turn(id, &format!("turn {id}"));
        }
        // Connected once: a change must reach a connection that is open.
        let mut wires = Vec::new();
        for (who, credential) in &crowd.callers {
            let token = state.tokens.validate(credential);
            let Some(scope) = token.clone().and_then(token_scope) else {
                continue;
            };
            let (registry, tokens) = (state.registry.clone(), state.tokens.clone());
            let mut wire = Wire::connect_as(registry, tokens, scope.clone());
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            wires.push((who.clone(), credential.clone(), scope, token.unwrap(), wire));
        }
        let callers: Vec<&str> = wires.iter().map(|wire| wire.0.as_str()).collect();
        assert_eq!(callers.len(), 9, "{callers:?}");

        let mut after = "nothing";
        for step in 0.. {
            let all = state.registry.list().expect("list");
            for (who, credential, scope, token, wire) in &mut wires {
                let [listed, running, rest] = lists_before(&state, all.clone(), scope, token);
                let case = format!("{who} after: {after}");
                let answer = wire.call("session/list", json!({})).await;
                assert_eq!(answer["result"]["sessions"], listed, "{case}");
                let answer = wire.call("_rig/follow_turns", json!({})).await;
                assert_eq!(answer["result"]["running"], running, "{case}");
                let uri = "/v1/sessions?include=all";
                let request = crate::test_support::get(uri, Some(credential));
                let (status, answer) = crate::test_support::call(state.clone(), request).await;
                if status.is_success() {
                    assert_eq!(answer["sessions"], rest, "{case}");
                }
                if step == 0 {
                    let some = |list: &Value| !list.as_array().unwrap().is_empty();
                    assert!(some(&listed), "{case}: compares nothing");
                }
            }
            match crowd.change(&state, step).await {
                Some(change) => after = change,
                None => break,
            }
        }
        // Nothing at all before the first message brought a token.
        let (registry, tokens) = (state.registry.clone(), state.tokens.clone());
        let mut wire = Wire::connect_as(registry, tokens, AcpScope::FirstMessage);
        for method in ["session/list", "_rig/follow_turns"] {
            let refused = wire.call(method, json!({})).await;
            assert!(refused["error"].is_object(), "{method}: {refused}");
        }
    }

    /// A client in the middle of a turn, and what it was told so far.
    struct Reader {
        wire: Wire,
        text: String,
        positions: Vec<u64>,
        ended: bool,
        /// The load has been answered.
        loaded: bool,
        /// The position in the last answer to a load.
        total: Value,
    }

    impl Reader {
        /// Loads `id`, or loads it again on a new connection.
        async fn load(&mut self, state: &AppState, id: &str, after: Option<u64>) {
            self.wire = Wire::connect(state.registry.clone());
            let init = json!({"protocolVersion": 1});
            self.wire.call("initialize", init).await;
            let mut rig = json!({"resume": false});
            if let Some(after) = after {
                rig["after"] = json!(after);
            }
            self.wire.send(
                "session/load",
                json!({"sessionId": id, "cwd": "/w", "mcpServers": [], "_meta": {"rig": rig}}),
            );
            self.loaded = false;
            self.until(|client| client.loaded).await;
            self.read().await;
        }

        /// Reads what arrives until `done`, however long a busy machine takes:
        /// a quiet second proves nothing when the whole suite shares few cores.
        async fn until(&mut self, done: impl Fn(&Reader) -> bool) {
            while !done(self) {
                let frame = self.wire.frame().await;
                self.take(frame);
            }
        }

        /// Reads what arrives until the connection has been quiet for a second.
        async fn read(&mut self) {
            for frame in self.wire.frames().await {
                self.take(frame);
            }
        }

        fn take(&mut self, frame: Value) {
            if frame["method"] == "session/update" {
                assert!(!self.ended, "after the end of the turn: {frame}");
                let params = &frame["params"];
                let text = params["update"]["content"]["text"].as_str();
                self.text.push_str(text.expect("text"));
                self.positions.extend(params["_meta"]["position"].as_u64());
            } else if frame["params"]["state"] == "ended" {
                self.ended = true;
            } else if frame.get("result").is_some() {
                self.loaded = true;
                self.total = frame["result"]["_meta"]["rig"]["position"].clone();
            }
        }
    }

    /// Clients with a position get the stored rows of a running turn's text, the
    /// others every chunk, and all of them the same text: also after a lost
    /// connection, and when more came at once than the channel holds.
    #[tokio::test]
    async fn a_load_goes_on_after_a_position() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let id = seed_session_as(&state, "echo", None);
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Idle;
        store.upsert(&record).expect("upsert");
        let bridge = state.registry.bridge().clone();
        // Two of them fill a row.
        let chunk = |n: u64| format!("{n:>100}");
        let whole = |to: u64| (1..=to).map(chunk).collect::<String>();
        let push = |n: u64| {
            let content = json!({"type": "text", "text": chunk(n)});
            let update = json!({"sessionUpdate": "agent_message_chunk", "content": content});
            bridge.push_update(&id, update);
        };
        let reader = || Reader {
            wire: Wire::connect(state.registry.clone()),
            text: String::new(),
            positions: Vec::new(),
            ended: false,
            loaded: false,
            total: Value::Null,
        };

        bridge.begin_turn(&id, "t1");
        (1..=5).for_each(push);
        // Something no client can read keeps its number.
        bridge.push_update(&id, json!({"sessionUpdate": "from_the_future"}));
        push(6);
        let mut late = reader();
        late.load(&state, &id, Some(2)).await;
        // The sixth waited for more, and does not wait for a new client.
        assert_eq!(late.text, chunk(5) + &chunk(6));
        assert_eq!((&late.positions[..], &late.total), (&[3, 5][..], &json!(5)));
        let mut numbered = reader();
        numbered.load(&state, &id, Some(0)).await;
        assert_eq!(numbered.positions, [1, 2, 3, 5]);
        let mut plain = reader();
        plain.load(&state, &id, None).await;
        assert_eq!((&plain.text, &numbered.text), (&whole(6), &whole(6)));

        (7..=501).for_each(push);
        plain
            .until(|client| client.text.len() == whole(501).len())
            .await;
        assert_eq!(plain.text, whole(501));
        numbered.read().await;
        assert!(whole(501).starts_with(&numbered.text));
        // The connection is lost, and in the meantime a row has begun.
        push(502);
        push(503);
        push(504);
        let last = numbered.positions.last().copied();
        numbered.load(&state, &id, last).await;
        assert_eq!(numbered.text, whole(504));
        assert_eq!(numbered.total, json!(numbered.positions.last()));

        // More than the channel holds, at once, and the end right behind it.
        (505..=4000).for_each(push);
        bridge.end_turn(&id, "end_turn");
        for client in [&mut numbered, &mut late] {
            client.until(|client| client.ended).await;
        }
        assert_eq!(numbered.text, whole(4000));
        assert!(whole(4000).ends_with(&late.text));
        assert_eq!(late.text.len(), whole(4000 - 4).len());
        let total = store.count_session_updates(&id).expect("count");
        let all: Vec<u64> = (1..=total).filter(|position| *position != 4).collect();
        assert_eq!(numbered.positions, all);

        // A place behind the end is no place: the answer tells, and what comes
        // is sent all the same.
        let mut lost = reader();
        lost.load(&state, &id, Some(99_999)).await;
        assert_eq!((lost.text.as_str(), &lost.total), ("", &json!(total)));
        push(1);
        lost.until(|client| !client.text.is_empty()).await;
        assert_eq!((lost.text, lost.positions), (chunk(1), vec![total + 1]));
        // Nobody else hears of positions.
        assert_eq!((plain.positions, plain.total), (Vec::new(), Value::Null));
    }

    #[tokio::test]
    async fn an_author_is_shown_and_a_wrong_one_is_refused() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let id = seed_session_as(&state, "echo", None);
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Idle;
        store.upsert(&record).expect("upsert");
        let prompt = |author: Value| {
            json!({
                "sessionId": id, "prompt": [{"type": "text", "text": "hi"}],
                "_meta": {"rig": {"author": author}},
            })
        };
        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        for wrong in [
            json!("Mia"),
            json!({"id": "p1"}),
            json!({"id": "", "name": "Mia"}),
            json!({"id": "p1", "name": "Mia\nadmin"}),
            json!({"id": "p1", "name": "x".repeat(201)}),
        ] {
            let refused = wire.call("session/prompt", prompt(wrong)).await;
            assert_eq!(refused["error"]["code"], json!(-32602), "{refused}");
        }
        // The harness is not there; the prompt is in the transcript anyway.
        let author = json!({"id": "p1", "name": "Mia"});
        wire.call("session/prompt", prompt(author.clone())).await;
        let bridge = state.registry.bridge();
        let first = bridge.transcript(&id).remove(0).update.clone();
        assert_eq!(first["sessionUpdate"], json!("user_message_chunk"));
        assert_eq!(first["_meta"]["author"], author);
        let shown = transcript_notifications(&SessionId::from(id), &bridge.transcript(&record.id));
        let shown = serde_json::to_value(&shown[0]).unwrap();
        assert_eq!(shown["update"]["_meta"]["author"], author, "{shown}");
    }

    #[tokio::test]
    async fn a_load_that_only_reads_starts_nothing() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        for status in [
            SessionStatus::Stopped,
            SessionStatus::Archived,
            SessionStatus::Failed,
            SessionStatus::Recycled,
        ] {
            let id = seed_session_as(&state, "echo", None);
            let mut record = store.get(&id).expect("get").expect("record");
            record.status = status;
            store.upsert(&record).expect("upsert");
            let mut wire = Wire::connect(state.registry.clone());
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            let loaded = wire
                .call(
                    "session/load",
                    json!({
                        "sessionId": id, "cwd": "/w", "mcpServers": [],
                        "_meta": {"rig": {"resume": false}},
                    }),
                )
                .await;
            assert!(loaded.get("error").is_none(), "{loaded}");
            assert_eq!(
                loaded["result"]["_meta"]["rig"]["activeTurn"],
                Value::Null,
                "{loaded}"
            );
            assert_eq!(
                store.get(&id).expect("get").expect("record").status,
                status,
                "reading left it as it was"
            );
        }
    }

    #[tokio::test]
    async fn a_closed_session_sends_its_client_nothing_more() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let store = SessionStore::open(dir.path()).expect("store");
        let id = seed_session_as(&state, "echo", None);
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Idle;
        store.upsert(&record).expect("upsert");
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            })
        };

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let load = json!({"sessionId": id, "cwd": "/w", "mcpServers": []});
        let loaded = wire.call("session/load", load.clone()).await;
        assert!(loaded.get("error").is_none(), "{loaded}");
        wire.call("session/close", json!({"sessionId": id})).await;
        // Give the relay the turn it needs to end.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        state.registry.bridge().push_update(&id, chunk("after"));
        let quiet =
            tokio::time::timeout(std::time::Duration::from_millis(200), wire.peer.rx.next()).await;
        assert!(quiet.is_err(), "{quiet:?}");

        // Opening it again follows it again, once.
        wire.call("session/load", load).await;
        state.registry.bridge().push_update(&id, chunk("again"));
        let mut texts = Vec::new();
        while let Ok(Some(TransportFrame::Single(message))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), wire.peer.rx.next()).await
        {
            let message = serde_json::to_value(&message).expect("json");
            texts.extend(frame_text(&message).map(str::to_string));
        }
        assert_eq!(texts, ["again"]);
    }

    /// An idle session on a real repository with one commit, and the `session/load`
    /// that opens it.
    fn repository_session(state: &AppState, dir: &std::path::Path) -> (std::path::PathBuf, Value) {
        let (home, workdir) = (dir.join("home"), dir.join("workdir"));
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&workdir).expect("workdir");
        init_repo(&workdir);
        let id = seed_session_with_fs(state, dir, &home, &workdir);
        let load = json!({"sessionId": id, "cwd": "/w", "mcpServers": []});
        (workdir, load)
    }

    /// A frame's method, or the id of the request it answers.
    fn frame_names(frames: &[Value]) -> Vec<String> {
        frames
            .iter()
            .map(|frame| match frame["method"].as_str() {
                Some(method) => method.to_string(),
                None => format!("answer {}", frame["id"]),
            })
            .collect()
    }

    #[tokio::test]
    async fn a_load_answers_before_it_sends_the_git_state() {
        if !sandboxed_git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (_, load) = repository_session(&state, dir.path());
        state.registry.bridge().push_update(
            load["sessionId"].as_str().expect("an id"),
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "history"},
            }),
        );

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let answer = format!("answer {}", wire.send("session/load", load));
        assert_eq!(
            frame_names(&wire.frames().await),
            [
                "session/update",
                "_rig/session_context",
                answer.as_str(),
                "_rig/git_status",
                "_rig/file_diff",
            ]
        );
    }

    #[tokio::test]
    async fn a_session_closed_right_after_its_load_sends_no_git_state() {
        if !sandboxed_git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (_, load) = repository_session(&state, dir.path());
        let close = json!({"sessionId": load["sessionId"]});

        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        let loaded = format!("answer {}", wire.send("session/load", load));
        let closed = format!("answer {}", wire.send("session/close", close));
        assert_eq!(
            frame_names(&wire.frames().await),
            ["_rig/session_context", loaded.as_str(), closed.as_str()]
        );
    }

    #[tokio::test]
    async fn only_the_newest_load_sends_its_git_state() {
        if !sandboxed_git_available() {
            return;
        }
        for close_between in [false, true] {
            let dir = crate::test_support::tempdir().expect("tempdir");
            let state = test_state(dir.path());
            let (workdir, load) = repository_session(&state, dir.path());
            let mut wire = Wire::connect(state.registry.clone());
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            wire.call("session/load", load.clone()).await;
            if close_between {
                let close = json!({"sessionId": load["sessionId"]});
                wire.call("session/close", close).await;
            }
            std::fs::write(workdir.join("tracked.txt"), "newer\n").expect("write");
            wire.call("session/load", load).await;

            let frames = wire.frames().await;
            assert_eq!(
                frame_names(&frames),
                ["_rig/git_status", "_rig/file_diff"],
                "closed in between: {close_between}"
            );
            let diff = frames[1]["params"]["diff"]["diff"].as_str();
            assert!(diff.is_some_and(|diff| diff.contains("+newer")), "{diff:?}");
        }
    }

    /// Prompt a session with no harness to run: its turn ends at once.
    fn prompt_of(load: &Value) -> Value {
        json!({
            "sessionId": load["sessionId"],
            "prompt": [{"type": "text", "text": "go"}],
        })
    }

    #[tokio::test]
    async fn a_turn_answers_before_it_sends_the_git_state() {
        if !sandboxed_git_available() {
            return;
        }
        for loaded in [false, true] {
            let dir = crate::test_support::tempdir().expect("tempdir");
            let state = test_state(dir.path());
            let (workdir, load) = repository_session(&state, dir.path());
            let mut wire = Wire::connect(state.registry.clone());
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            if loaded {
                wire.call("session/load", load.clone()).await;
                wire.frames().await;
            }
            std::fs::write(workdir.join("tracked.txt"), "newer\n").expect("write");
            let answer = format!("answer {}", wire.send("session/prompt", prompt_of(&load)));

            let frames = wire.frames().await;
            let names = frame_names(&frames);
            assert!(
                names.ends_with(&[
                    "_rig/session_context".into(),
                    answer,
                    "_rig/git_status".into(),
                    "_rig/file_diff".into()
                ]),
                "loaded: {loaded}, {names:?}"
            );
            let diff = frames[frames.len() - 1]["params"]["diff"]["diff"].as_str();
            assert!(diff.is_some_and(|diff| diff.contains("+newer")), "{diff:?}");
        }
    }

    #[tokio::test]
    async fn only_the_last_of_two_quick_turns_sends_its_git_state() {
        if !sandboxed_git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (workdir, load) = repository_session(&state, dir.path());
        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        wire.call("session/prompt", prompt_of(&load)).await;
        std::fs::write(workdir.join("tracked.txt"), "newer\n").expect("write");
        let answer = format!("answer {}", wire.send("session/prompt", prompt_of(&load)));

        let frames = wire.frames().await;
        let names = frame_names(&frames);
        assert!(
            names.ends_with(&[answer, "_rig/git_status".into(), "_rig/file_diff".into()]),
            "{names:?}"
        );
        assert_eq!(
            names
                .iter()
                .filter(|name| *name == "_rig/file_diff")
                .count(),
            1,
            "{names:?}"
        );
        let diff = frames[frames.len() - 1]["params"]["diff"]["diff"].as_str();
        assert!(diff.is_some_and(|diff| diff.contains("+newer")), "{diff:?}");
    }

    #[tokio::test]
    async fn a_session_loaded_after_a_prompt_is_followed() {
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let id = seed_session_as(&state, "echo", None);
        let store = SessionStore::open(dir.path()).expect("store");
        let mut record = store.get(&id).expect("get").expect("record");
        record.status = SessionStatus::Idle;
        store.upsert(&record).expect("upsert");
        let load = json!({
            "sessionId": id, "cwd": "/w", "mcpServers": [],
            "_meta": {"rig": {"resume": false}},
        });
        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        wire.call("session/prompt", prompt_of(&load)).await;
        wire.call("session/load", load).await;
        wire.frames().await;
        state.registry.bridge().push_update(
            &id,
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "live"},
            }),
        );
        assert_eq!(frame_names(&wire.frames().await), ["session/update"]);
    }

    #[tokio::test]
    async fn a_turns_git_state_is_not_followed_by_that_of_an_earlier_load() {
        if !sandboxed_git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (workdir, load) = repository_session(&state, dir.path());
        let prompt = prompt_of(&load);
        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        wire.call("session/load", load).await;
        std::fs::write(workdir.join("tracked.txt"), "newer\n").expect("write");
        // The session has no harness to run, so its turn ends at once, while
        // the load's git still runs.
        let answer = format!("answer {}", wire.send("session/prompt", prompt));

        let frames = wire.frames().await;
        let names = frame_names(&frames);
        assert!(
            names.ends_with(&[answer, "_rig/git_status".into(), "_rig/file_diff".into()]),
            "{names:?}"
        );
        assert_eq!(
            names
                .iter()
                .filter(|name| *name == "_rig/file_diff")
                .count(),
            1,
            "{names:?}"
        );
        let diff = frames[frames.len() - 1]["params"]["diff"]["diff"].as_str();
        assert!(diff.is_some_and(|diff| diff.contains("+newer")), "{diff:?}");
    }

    #[tokio::test]
    async fn a_connection_that_drops_while_git_runs_ends_cleanly() {
        if !sandboxed_git_available() {
            return;
        }
        let dir = crate::test_support::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (_, load) = repository_session(&state, dir.path());
        let mut wire = Wire::connect(state.registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;
        wire.call("session/load", load).await;
        let Wire {
            peer, connection, ..
        } = wire;
        drop(peer);
        tokio::time::timeout(std::time::Duration::from_secs(5), connection)
            .await
            .expect("the connection ends")
            .expect("without a panic");
    }

    #[tokio::test]
    async fn a_load_sends_no_git_state_for_a_mapped_home_or_a_plain_folder() {
        for mapped in [true, false] {
            let dir = crate::test_support::tempdir().expect("tempdir");
            let state = test_state(dir.path());
            let (workdir, load) = repository_session(&state, dir.path());
            if mapped {
                let store = SessionStore::open(dir.path()).expect("store");
                let id = load["sessionId"].as_str().expect("an id");
                let mut record = store.get(id).expect("get").expect("record");
                record.fs.as_mut().expect("files").guest_workdir = "/home/agent/project".into();
                store.upsert(&record).expect("upsert");
            } else {
                std::fs::remove_dir_all(workdir.join(".git")).expect("a plain folder");
            }
            let mut wire = Wire::connect(state.registry.clone());
            wire.call("initialize", json!({"protocolVersion": 1})).await;
            let answer = format!("answer {}", wire.send("session/load", load));
            assert_eq!(
                frame_names(&wire.frames().await),
                ["_rig/session_context", answer.as_str()],
                "mapped home: {mapped}"
            );
        }
    }

    #[tokio::test]
    async fn an_editor_opens_an_unbound_session_and_cannot_prompt_it() {
        // The only test in this crate that replaces the shared `RIG_USER_CONFIG`.
        let shared_config = crate::test_support::dead_repository_config();
        let dir = crate::test_support::tempdir().expect("tempdir");
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!(
                "{}[acp]\nagents = [\"echo\", \"deepwriter\"]\n",
                crate::test_support::DEAD_REPOSITORY
            ),
        )
        .unwrap();
        std::env::set_var("RIG_USER_CONFIG", &config);
        let registry = SessionRegistry::new(
            dir.path(),
            dir.path(),
            rig_runtime_core::sessions::LifecycleDefaults {
                idle_timeout_ms: 0,
                recycle_after_ms: 0,
            },
        )
        .expect("registry");
        let mut wire = Wire::connect(registry.clone());
        wire.call("initialize", json!({"protocolVersion": 1})).await;

        let agents = wire.call("_rig/agents", json!({})).await;
        assert_eq!(agents["result"]["agents"][0]["value"], json!("echo"));
        assert_eq!(agents["result"]["agents"][1]["value"], json!("deepwriter"));

        let created = wire
            .call(
                "session/new",
                json!({
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": {"rig": {"workdir": {"kind": "persistent", "name": "project"}}},
                }),
            )
            .await;
        let result = &created["result"];
        let id = result["sessionId"].as_str().expect("an id").to_string();
        assert_eq!(result["configOptions"][0]["currentValue"], json!(""));
        assert_eq!(
            result["configOptions"][0]["options"],
            json!([{"value": "echo", "name": "echo"}, {"value": "deepwriter", "name": "deepwriter"}])
        );
        assert_eq!(
            result["models"]["availableModels"][0]["modelId"],
            json!("echo")
        );
        let record = registry.get(&id).unwrap().expect("a record");
        assert_eq!(record.status, SessionStatus::Unbound);
        assert!(record.fs.is_none(), "an unbound session has no files");

        let prompt = wire
            .call(
                "session/prompt",
                json!({"sessionId": id, "prompt": [{"type": "text", "text": "hi"}]}),
            )
            .await;
        let message = prompt["error"]["message"].as_str().expect("refused");
        assert!(message.contains("no agent yet"), "{message}");
        assert!(
            message.contains("echo, deepwriter"),
            "names the catalog: {message}"
        );

        let wrong = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": id, "configId": "model", "value": "slack-agent"}),
            )
            .await;
        assert_eq!(wrong["error"]["code"], json!(-32602));
        let mode = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": id, "configId": "mode", "value": "x"}),
            )
            .await;
        assert_eq!(mode["error"]["code"], json!(-32602));

        let loaded = wire
            .call(
                "session/load",
                json!({"sessionId": id, "cwd": "/home/dev/project", "mcpServers": []}),
            )
            .await;
        assert_eq!(
            loaded["result"]["configOptions"][0]["currentValue"],
            json!("")
        );
        let listed = wire.call("session/list", json!({})).await;
        assert_eq!(
            listed["result"]["sessions"],
            json!([]),
            "unbound sessions are not listed"
        );

        // A bound session that ran a turn keeps its agent, and a load reports
        // the agent and harness model it was left on.
        let mut bound = bound_record("echo", true, Some("small"));
        bound.id = uuid::Uuid::new_v4().to_string();
        let store = SessionStore::open(dir.path()).unwrap();
        store.upsert(&bound).unwrap();
        store
            .append_session_update(
                &bound.id,
                "2026-12-19T00:00:00.000Z",
                &json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "hi"}}),
            )
            .unwrap();
        let loaded = wire
            .call(
                "session/load",
                json!({"sessionId": bound.id, "cwd": "/home/dev/project", "mcpServers": []}),
            )
            .await;
        assert_eq!(
            loaded["result"]["configOptions"][0]["currentValue"],
            json!("echo · small")
        );
        let refused = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": bound.id, "configId": "model", "value": "deepwriter"}),
            )
            .await;
        assert_eq!(refused["error"]["code"], json!(-32602));
        assert_eq!(
            refused["error"]["message"],
            json!("This thread runs echo. Start a new thread to use deepwriter.")
        );

        // Same catalog, seen through a JWT limited to one agent.
        a_jwt_editor_sees_and_binds_only_its_agents(dir.path(), registry.clone(), &bound.id).await;
        std::env::set_var("RIG_USER_CONFIG", shared_config);
    }

    /// A JWT from `rig token mint` (here limited to `echo`, with a bag)
    /// arrives as the bearer on the WebSocket upgrade. It may create sessions,
    /// sees only `echo` in the catalog and the `model` option, cannot bind
    /// `deepwriter`, cannot reach a session it did not create, and the session
    /// it creates carries its bag.
    async fn a_jwt_editor_sees_and_binds_only_its_agents(
        dir: &std::path::Path,
        registry: Arc<SessionRegistry>,
        someone_elses: &str,
    ) {
        let bags = rig_runtime_core::token_bags::TokenBags::load(
            registry.identity().clone(),
            &dir.join("runner"),
        )
        .expect("bags");
        let tokens =
            Arc::new(TokenStore::new("global", TokenStore::DEFAULT_SESSION_TTL_MS).with_jwt(bags));
        let request: rig_runtime_core::token_bags::MintRequest = serde_json::from_value(json!({
            "label": "editor",
            "scopes": ["acp", "session:create"],
            "agents": ["echo"],
        }))
        .unwrap();
        let minted = tokens
            .jwt()
            .unwrap()
            .mint(&Token::administrative(), request)
            .expect("mint");
        tokens
            .jwt()
            .unwrap()
            .set_secret(
                &Token::administrative(),
                &minted.jti,
                "GITLAB_TOKEN",
                "glpat-bag",
            )
            .expect("secret");

        // `rig acp` sends the token as the bearer on the upgrade.
        let mut headers = upgrade_headers();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", minted.token)).unwrap(),
        );
        let scope = ws_scope(&tokens, &headers, "").expect("a JWT with acp reaches /v1/acp");
        assert!(matches!(scope, AcpScope::Caller(_)), "{scope:?}");
        let mut wire = Wire::connect_as(registry.clone(), tokens.clone(), scope);
        wire.call("initialize", json!({"protocolVersion": 1})).await;

        let agents = wire.call("_rig/agents", json!({})).await;
        assert_eq!(agents["result"]["agents"].as_array().unwrap().len(), 1);
        assert_eq!(agents["result"]["agents"][0]["value"], json!("echo"));

        let refused = wire
            .call(
                "session/new",
                json!({
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": {"rig": {
                        "agent": "deepwriter",
                        "workdir": {"kind": "persistent", "name": "jwt-project"},
                    }},
                }),
            )
            .await;
        assert_eq!(
            refused["error"]["message"],
            json!("this token cannot create deepwriter sessions")
        );

        let created = wire
            .call(
                "session/new",
                json!({
                    "cwd": "/home/dev/project",
                    "mcpServers": [],
                    "_meta": {"rig": {"workdir": {"kind": "persistent", "name": "jwt-project"}}},
                }),
            )
            .await;
        let result = &created["result"];
        assert!(
            !created.to_string().contains("glpat-bag"),
            "values never travel"
        );
        assert_eq!(
            result["configOptions"][0]["options"],
            json!([{"value": "echo", "name": "echo"}])
        );
        let id = result["sessionId"].as_str().expect("an id").to_string();
        let record = registry.get(&id).unwrap().expect("a record");
        assert_eq!(record.token_jti.as_deref(), Some(minted.jti.as_str()));
        assert_eq!(record.secret_env()["GITLAB_TOKEN"], "glpat-bag");

        let wrong = wire
            .call(
                "session/set_config_option",
                json!({"sessionId": id, "configId": "model", "value": "deepwriter"}),
            )
            .await;
        assert_eq!(wrong["error"]["code"], json!(-32602));
        let model = wire
            .call(
                "session/set_model",
                json!({"sessionId": id, "modelId": "deepwriter"}),
            )
            .await;
        assert_eq!(model["error"]["code"], json!(-32602));
        assert_eq!(
            registry.get(&id).unwrap().unwrap().status,
            SessionStatus::Unbound,
            "nothing was bound"
        );

        // A rotated value is resealed when the token comes back for the session.
        tokens
            .jwt()
            .unwrap()
            .set_secret(
                &Token::administrative(),
                &minted.jti,
                "GITLAB_TOKEN",
                "glpat-rotated",
            )
            .expect("rotate");
        wire.call(
            "session/load",
            json!({"sessionId": id, "cwd": "/home/dev/project", "mcpServers": []}),
        )
        .await;
        assert_eq!(
            registry.get(&id).unwrap().unwrap().secret_env()["GITLAB_TOKEN"],
            "glpat-rotated"
        );

        // Another token's session is as unknown as one that does not exist.
        let foreign = wire
            .call(
                "session/load",
                json!({"sessionId": someone_elses, "cwd": "/home/dev/project", "mcpServers": []}),
            )
            .await;
        assert_eq!(
            foreign["error"]["message"],
            json!(format!("unknown session {someone_elses}"))
        );

        // `_meta.rig.name` names the session: `session/list` shows it as the
        // title, and a second create under the same name fails.
        let named_new = json!({
            "cwd": "/home/dev/project",
            "mcpServers": [],
            "_meta": {"rig": {
                "agent": "echo",
                "name": "memory-ask-shared",
                "workdir": {"kind": "persistent", "name": "jwt-project"},
            }},
        });
        let named = wire.call("session/new", named_new.clone()).await;
        let named_id = named["result"]["sessionId"]
            .as_str()
            .expect("an id")
            .to_string();
        assert_eq!(
            registry.get(&named_id).unwrap().unwrap().name.as_deref(),
            Some("memory-ask-shared")
        );
        let listed = wire
            .call("session/list", json!({"_meta": {"rig": {"agent": "echo"}}}))
            .await;
        assert!(
            listed["result"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["sessionId"] == json!(named_id)
                    && s["title"] == json!("memory-ask-shared")),
            "{listed}"
        );
        let taken = wire.call("session/new", named_new).await;
        assert!(
            taken["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("already exists")),
            "{taken}"
        );
    }
}
