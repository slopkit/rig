//! ACP option shaping: model and session choices, editor-facing JSON, and the
//! model-change plan and application.

use std::sync::Arc;

use agent_client_protocol::schema::v1::{Meta, SessionId};
use agent_client_protocol::{Client, ConnectionTo};
use rig_runtime_core::acp_catalog::{
    composite, same_agent, split_model_value, CatalogAgent, MODEL_CONFIG_ID,
};
use rig_runtime_core::acp_work::HarnessModel;
use rig_runtime_core::session::{SessionRecord, SessionStatus};
use rig_runtime_core::sessions::SessionRegistry;
use rig_runtime_core::tokens::{Token, TokenStore};
use serde_json::{json, Value};

use super::admission::reseal;
use super::notifications::{notification_for, send_ext};
use super::{internal_error, invalid_params};

/// The `_meta.rig` a client reads for a session's files.
///
/// The editor proxy starts its file sync from these paths, so it never has to
/// read the session over HTTP — which a token scoped to one session cannot do.
/// The values are host paths on the runtime; the guest path is where the
/// client finds them inside the sandbox.
pub(super) fn rig_fs_meta(session: &SessionRecord) -> Option<Meta> {
    let fs = session.fs.as_ref()?;
    let mut rig = serde_json::Map::new();
    rig.insert("homeDir".to_string(), json!(fs.home_dir));
    rig.insert("workdirHostPath".to_string(), json!(fs.workdir_host_path));
    rig.insert("guestWorkdir".to_string(), json!(fs.guest_workdir()));
    let mut meta = Meta::new();
    meta.insert("rig".to_string(), Value::Object(rig));
    Some(meta)
}

/// The runner's agent catalog as `caller` may see it.
pub(super) fn catalog_for(registry: &SessionRegistry, caller: Option<&Token>) -> Vec<CatalogAgent> {
    registry
        .acp_catalog()
        .into_iter()
        .filter(|agent| caller.is_none_or(|token| token.admits_agent(&agent.value)))
        .collect()
}

/// The `model` option a session offers, as plain values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelChoices {
    /// The picked value; empty while the session is unbound, which is not one
    /// of the options, so a client applies whatever its user picked.
    current: String,
    /// `(value, name)` in picker order.
    options: Vec<(String, String)>,
}

/// What a session's `model` option offers.
///
/// A session created without an agent offers the catalog; one created with an
/// agent (`rig acp --agent`) offers only that agent. Each agent is followed by
/// `<agent> · <model>` for every model its harness reports.
fn model_choices(
    record: &SessionRecord,
    catalog: &[CatalogAgent],
    models_of: &dyn Fn(&str) -> Vec<HarnessModel>,
) -> ModelChoices {
    let unbound = record.status == SessionStatus::Unbound;
    let selectable = unbound || record.acp.as_ref().is_some_and(|acp| acp.selectable);
    let mut agents: Vec<CatalogAgent> = if selectable {
        catalog.to_vec()
    } else {
        Vec::new()
    };
    if !unbound && !agents.iter().any(|agent| agent.value == record.agent) {
        let name = catalog
            .iter()
            .find(|agent| same_agent(&agent.value, &record.agent))
            .map(|agent| agent.name.clone())
            .unwrap_or_else(|| record.agent.clone());
        agents.insert(
            0,
            CatalogAgent {
                value: record.agent.clone(),
                name,
            },
        );
    }
    let mut options = Vec::new();
    for agent in &agents {
        options.push((agent.value.clone(), agent.name.clone()));
        for model in models_of(&agent.value) {
            options.push((
                composite(&agent.value, &model.id),
                composite(&agent.name, &model.name),
            ));
        }
    }
    let current = if unbound {
        String::new()
    } else {
        match record
            .acp
            .as_ref()
            .and_then(|acp| acp.inner_model.as_deref())
        {
            Some(model) => composite(&record.agent, model),
            None => record.agent.clone(),
        }
    };
    if !current.is_empty() && !options.iter().any(|(value, _)| *value == current) {
        options.push((current.clone(), current.clone()));
    }
    ModelChoices { current, options }
}

/// [`model_choices`] with the runner's catalog and what harnesses reported. The
/// session's own harness, when it is connected, is the freshest source for its
/// agent.
///
/// A caller limited to some agents is offered only those (the session's own
/// agent is always shown, as the current value).
pub(super) fn session_choices(
    registry: &SessionRegistry,
    record: &SessionRecord,
    caller: Option<&Token>,
) -> ModelChoices {
    let live = rig_runtime_core::session_services::get_acp_work(&record.id)
        .and_then(|client| client.models());
    let models_of = |agent: &str| -> Vec<HarnessModel> {
        if agent == record.agent {
            if let Some(live) = &live {
                return live.models.clone();
            }
        }
        registry.agent_models(agent)
    };
    model_choices(record, &catalog_for(registry, caller), &models_of)
}

/// The ACP `configOptions` for a session: one `model` select.
pub(super) fn config_options_json(choices: &ModelChoices) -> Value {
    let options: Vec<Value> = choices
        .options
        .iter()
        .map(|(value, name)| json!({"value": value, "name": name}))
        .collect();
    json!([{
        "id": MODEL_CONFIG_ID,
        "name": "Agent",
        "description": "The rig agent this thread runs, and its harness model. \
                        The agent is fixed once the thread has run a turn.",
        "category": "model",
        "type": "select",
        "currentValue": choices.current,
        "options": options,
    }])
}

/// The same choices as `SessionModelState`, for clients that read `models`.
fn model_state_json(choices: &ModelChoices) -> Value {
    let models: Vec<Value> = choices
        .options
        .iter()
        .map(|(value, name)| json!({"modelId": value, "name": name}))
        .collect();
    json!({"currentModelId": choices.current, "availableModels": models})
}

/// A `session/new` or `session/load` answer with the session's model choices.
pub(super) fn session_answer(
    mut answer: Value,
    registry: &SessionRegistry,
    record: &SessionRecord,
    caller: Option<&Token>,
) -> Value {
    let choices = session_choices(registry, record, caller);
    if let Some(object) = answer.as_object_mut() {
        object.insert("configOptions".to_string(), config_options_json(&choices));
        object.insert("models".to_string(), model_state_json(&choices));
    }
    answer
}

/// What a `model` pick does to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelChange {
    /// Give the session this agent (first bind, or a rebind before any turn).
    Bind {
        agent: String,
        inner: Option<String>,
    },
    /// Same agent: only the harness model changes (`None`: the bare agent).
    Inner(Option<String>),
}

/// The pick with its agent replaced by the one the catalog offers in its place
/// now ([`SessionRegistry::replacement_agent`]). An editor sends the value it
/// remembered; one that is still offered stays as it is.
fn current_value(
    value: &str,
    choices: &ModelChoices,
    replacement: impl Fn(&str) -> Option<String>,
) -> String {
    let (agent, inner) = split_model_value(value);
    if choices.options.iter().any(|(offered, _)| offered == agent) {
        return value.to_string();
    }
    match (replacement(agent), inner) {
        (Some(current), Some(model)) => composite(&current, model),
        (Some(current), None) => current,
        (None, _) => value.to_string(),
    }
}

/// Decide what a picked `value` means for a session.
///
/// | Session | `A` | `A · m` |
/// |---|---|---|
/// | unbound | bind A | bind A, forward m |
/// | bound to A | harness back to its own model | forward m |
/// | bound to B, no turn yet | rebind to A | rebind to A, forward m |
/// | bound to B, after a turn | refused | refused |
///
/// A session created with an agent offers no other, so another one is refused
/// whether or not it has run.
fn plan_model_change(
    record: &SessionRecord,
    locked: bool,
    value: &str,
    choices: &ModelChoices,
) -> Result<ModelChange, agent_client_protocol::Error> {
    let (agent, inner) = split_model_value(value);
    if agent.is_empty() {
        return Err(invalid_params(format!(
            "{MODEL_CONFIG_ID} needs an agent name"
        )));
    }
    let inner = inner.map(str::to_string);
    if record.status != SessionStatus::Unbound && same_agent(&record.agent, agent) {
        return Ok(ModelChange::Inner(inner));
    }
    let selectable = record.status == SessionStatus::Unbound
        || record.acp.as_ref().is_some_and(|acp| acp.selectable);
    if !selectable || locked {
        return Err(invalid_params(format!(
            "This thread runs {}. Start a new thread to use {agent}.",
            record.agent
        )));
    }
    if !choices.options.iter().any(|(offered, _)| offered == agent) {
        let offered: Vec<&str> = choices
            .options
            .iter()
            .map(|(value, _)| value.as_str())
            .filter(|value| split_model_value(value).1.is_none())
            .collect();
        return Err(invalid_params(format!(
            "{agent} is not an agent on this runner; offered: {}",
            offered.join(", ")
        )));
    }
    Ok(ModelChange::Bind {
        agent: agent.to_string(),
        inner,
    })
}

/// Apply a `model` pick to a session and return the updated record.
///
/// A bind answers before the create runs, like `session/new` with an agent:
/// the first prompt waits for it, and the paths follow as `_rig/session_fs`.
///
/// A caller's `agents` claim holds here as it does at `POST /v1/sessions`, and
/// its bag is resealed onto the session before the create reads it.
pub(super) async fn apply_model(
    registry: &Arc<SessionRegistry>,
    tokens: &TokenStore,
    cx: &ConnectionTo<Client>,
    session: SessionRecord,
    value: &str,
    caller: Option<Token>,
) -> Result<SessionRecord, agent_client_protocol::Error> {
    let choices = session_choices(registry, &session, caller.as_ref());
    let locked = session.status != SessionStatus::Unbound && registry.has_run_a_turn(&session.id);
    let value = current_value(value, &choices, |agent| registry.replacement_agent(agent));
    match plan_model_change(&session, locked, &value, &choices)? {
        ModelChange::Bind { agent, inner } => {
            if let Some(token) = &caller {
                if !token.admits_agent(&agent) {
                    return Err(invalid_params(format!(
                        "this token cannot create {agent} sessions"
                    )));
                }
            }
            reseal(registry, tokens, caller.as_ref(), &session);
            let record = registry
                .bind_agent(&session.id, &agent, inner)
                .await
                .map_err(|err| internal_error(err.message))?;
            let watcher = cx.clone();
            let watch_registry = registry.clone();
            let id = record.id.clone();
            cx.spawn(async move {
                watch_session_fs(watch_registry, watcher, id, caller).await;
                Ok::<(), agent_client_protocol::Error>(())
            })?;
            Ok(record)
        }
        // A harness that refuses the model answers with invalid params, which
        // an editor reads as "the agent did not accept the model".
        ModelChange::Inner(inner) => registry
            .set_inner_model(&session.id, inner)
            .await
            .map_err(|err| invalid_params(err.message)),
    }
}

/// How often the fs watcher checks whether a create settled, and for how long.
const FS_WATCH_INTERVAL_MS: u64 = 5_000;
const FS_WATCH_TICKS: u32 = 720;

/// Tell the client where a session's files are once its create settled.
///
/// `session/new` answers before the create runs, so the paths cannot ride the
/// answer. An editor proxy needs them for file sync; a create that failed has
/// none, and its first prompt reports the reason.
pub(super) async fn watch_session_fs(
    registry: Arc<SessionRegistry>,
    cx: ConnectionTo<Client>,
    id: String,
    caller: Option<Token>,
) {
    for _ in 0..FS_WATCH_TICKS {
        let record = registry.when_settled(&id, FS_WATCH_INTERVAL_MS).await;
        if record.status == SessionStatus::Creating {
            continue;
        }
        if let Some(meta) = rig_fs_meta(&record) {
            if let Some(rig) = meta.get("rig") {
                let mut params = rig.clone();
                params["sessionId"] = json!(id);
                send_ext(&cx, "_rig/session_fs", params);
            }
        }
        // The harness reported its models while the session started; offer
        // them as `<agent> · <model>` without waiting for another request.
        let choices = session_choices(&registry, &record, caller.as_ref());
        let update = json!({
            "sessionUpdate": "config_option_update",
            "configOptions": config_options_json(&choices),
        });
        if let Some(notification) = notification_for(&SessionId::from(id.clone()), &update) {
            let _ = cx.send_notification(notification);
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp_transport::test_support::{bound_record, session_record, unbound_record};
    use serde_json::json;

    fn catalog(values: &[&str]) -> Vec<CatalogAgent> {
        values
            .iter()
            .map(|value| CatalogAgent {
                value: value.to_string(),
                name: value.to_string(),
            })
            .collect()
    }

    fn models(ids: &[&str]) -> Vec<HarnessModel> {
        ids.iter()
            .map(|id| HarnessModel {
                id: id.to_string(),
                name: id.to_uppercase(),
            })
            .collect()
    }

    fn values(choices: &ModelChoices) -> Vec<&str> {
        choices
            .options
            .iter()
            .map(|(value, _)| value.as_str())
            .collect()
    }

    #[test]
    fn a_session_response_carries_the_paths_a_client_syncs_from() {
        let mut record = session_record("s1", Some("review-mr-42"));
        assert!(
            rig_fs_meta(&record).is_none(),
            "a session without files has none"
        );
        record.fs = Some(rig_runtime_core::session_fs::SessionFs {
            home_dir: "/data/sessions/s1/home".to_string(),
            workdir_host_path: "/data/sessions/s1/workdir".to_string(),
            guest_workdir: "/home/dev/project".to_string(),
            root_store_path: "/nix/store/root".to_string(),
            nix_upper: None,
            nix_work: None,
            nix_state: None,
            nix_bin: None,
            materialize_path: None,
        });
        let meta = rig_fs_meta(&record).expect("paths");
        let rig = meta.get("rig").expect("rig key");
        assert_eq!(rig["homeDir"], json!("/data/sessions/s1/home"));
        assert_eq!(rig["workdirHostPath"], json!("/data/sessions/s1/workdir"));
        assert_eq!(rig["guestWorkdir"], json!("/home/dev/project"));
    }

    #[test]
    fn an_unbound_session_offers_the_catalog_with_harness_models() {
        let opencode = |agent: &str| {
            if agent == "wito-opencode" {
                models(&["deepseek-v4"])
            } else {
                Vec::new()
            }
        };
        let choices = model_choices(
            &unbound_record(),
            &catalog(&["wito-opencode", "deepwriter"]),
            &opencode,
        );
        assert_eq!(
            values(&choices),
            vec!["wito-opencode", "wito-opencode · deepseek-v4", "deepwriter"]
        );
        assert_eq!(choices.options[1].1, "wito-opencode · DEEPSEEK-V4");
        assert_eq!(
            choices.current, "",
            "no current value: an editor then sends the user's pick instead of skipping it"
        );
        let options = config_options_json(&choices);
        assert_eq!(options[0]["id"], json!("model"));
        assert_eq!(options[0]["category"], json!("model"));
        assert_eq!(options[0]["type"], json!("select"));
        let state = model_state_json(&choices);
        assert_eq!(
            state["availableModels"][1]["modelId"],
            json!("wito-opencode · deepseek-v4")
        );
    }

    #[test]
    fn a_remembered_pick_follows_the_agent_that_replaced_it() {
        let none = |_: &str| Vec::new();
        let (old, new) = (
            "https://r.test/agents/dev@latest",
            "https://r.test/agents/dev/tags/latest",
        );
        let replacement = |agent: &str| (agent == old).then(|| new.to_string());
        let choices = model_choices(&unbound_record(), &catalog(&[new]), &none);
        let pick = |value: &str| current_value(value, &choices, replacement);
        assert_eq!(pick(old), new);
        assert_eq!(pick(&format!("{old} · m")), format!("{new} · m"));
        assert_eq!(pick(new), new);
        assert_eq!(pick("ghost"), "ghost");
        // A thread that already runs the old ref keeps it.
        let thread = bound_record(old, true, None);
        let choices = model_choices(&thread, &catalog(&[new]), &none);
        assert_eq!(current_value(old, &choices, replacement), old);
    }

    #[test]
    fn a_bound_session_reports_its_agent_and_inner_model() {
        let none = |_: &str| Vec::new();
        let record = bound_record("deepwriter", true, Some("large"));
        let choices = model_choices(&record, &catalog(&["echo", "deepwriter"]), &none);
        assert_eq!(choices.current, "deepwriter · large");
        assert!(
            values(&choices).contains(&"deepwriter · large"),
            "the current value is always offered"
        );
        assert!(
            values(&choices).contains(&"echo"),
            "the catalog stays offered"
        );
    }

    #[test]
    fn an_agent_pinned_at_session_new_offers_only_itself() {
        let none = |_: &str| Vec::new();
        let mut record = bound_record("repo.example/echo:latest", false, None);
        record.acp = None;
        let choices = model_choices(&record, &catalog(&["echo", "deepwriter"]), &none);
        assert_eq!(values(&choices), vec!["repo.example/echo:latest"]);
        assert_eq!(choices.options[0].1, "echo", "named like its catalog entry");
    }

    #[test]
    fn model_picks_follow_the_binding_table() {
        let none = |_: &str| Vec::new();
        let catalog = catalog(&["echo", "deepwriter"]);

        let record = unbound_record();
        let choices = model_choices(&record, &catalog, &none);
        assert_eq!(
            plan_model_change(&record, false, "echo · small", &choices).unwrap(),
            ModelChange::Bind {
                agent: "echo".into(),
                inner: Some("small".into())
            }
        );
        let err = plan_model_change(&record, false, "nope", &choices).unwrap_err();
        assert_eq!(i32::from(err.code), -32602);
        assert!(err.message.contains("not an agent"), "{}", err.message);

        let record = bound_record("echo", true, None);
        let choices = model_choices(&record, &catalog, &none);
        assert_eq!(
            plan_model_change(&record, false, "deepwriter", &choices).unwrap(),
            ModelChange::Bind {
                agent: "deepwriter".into(),
                inner: None
            },
            "before the first turn the agent may change"
        );
        assert_eq!(
            plan_model_change(&record, true, "echo · large", &choices).unwrap(),
            ModelChange::Inner(Some("large".into())),
            "after it, the same agent's models still switch"
        );
        assert_eq!(
            plan_model_change(&record, true, "echo", &choices).unwrap(),
            ModelChange::Inner(None)
        );
        let err = plan_model_change(&record, true, "deepwriter", &choices).unwrap_err();
        assert_eq!(
            i32::from(err.code),
            -32602,
            "an editor reads this as a refused model"
        );
        assert_eq!(
            err.message,
            "This thread runs echo. Start a new thread to use deepwriter."
        );

        let mut pinned = bound_record("echo", false, None);
        pinned.acp = None;
        let choices = model_choices(&pinned, &catalog, &none);
        assert!(
            plan_model_change(&pinned, false, "deepwriter", &choices).is_err(),
            "a session created with an agent keeps it"
        );
    }
}
