//! Shared session HTTP wire shapes: workdir kinds, initial work, the create
//! request and attach info.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::registry::pull::PullPolicy;

/// Discriminated union of workdir kinds, strict like the TS Zod schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum WorkdirSpec {
    Host {
        path: String,
    },
    Clone {
        url: String,
        #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
        git_ref: Option<String>,
        /// Clone depth. `0` fetches the full history; `None` falls back to
        /// `RIG_CLONE_DEPTH` and then to a depth of 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth: Option<u32>,
    },
    Persistent {
        name: String,
    },
}

/// Parse a workdir request value, refusing unknown kinds and unknown fields
/// inside a kind.
pub fn parse_workdir_spec(value: &serde_json::Value) -> Option<WorkdirSpec> {
    serde_json::from_value(value.clone()).ok()
}

/// Initial work included in a create request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Context contribution for this turn, deep-merged into the session's
    /// persisted `context.json` before the harness runs. A trigger returns
    /// `{ prompt, contextOverrides? }`; these overrides become this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
}

/// Body for `POST /v1/sessions`: the CLI builds it and the runtime parses it.
///
/// The union of the CLI's and the runtime's create bodies, with `image` gone:
/// the CLI sent it and the runtime never read it. `workdir` stays a raw JSON
/// value so a malformed workdir (an unknown kind or an unknown field inside a
/// kind) is dropped by [`Self::workdir_spec`] instead of failing the whole
/// request; the create then keeps the default persistent workdir. Unknown
/// top-level keys are ignored, and every optional parses from absent or `null`
/// and omits from the output when absent.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<SessionWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<Value>,
    /// Guest path the workdir is bound onto. An editor sends its project
    /// directory so the agent's file paths resolve there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    /// Workspace directory a catalog agent builds from (`rig run` sends its
    /// project root). Ignored for image refs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// `missing`, `always` or `never`; absent picks per ref.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<PullPolicy>,
}

impl CreateSessionRequest {
    /// The request's `workdir` parsed strictly: an unknown kind or an unknown
    /// field inside a kind is `None`, so the create keeps its default
    /// persistent workdir.
    pub fn workdir_spec(&self) -> Option<WorkdirSpec> {
        self.workdir.as_ref().and_then(parse_workdir_spec)
    }

    /// Store a typed workdir as the wire JSON value, or clear it.
    ///
    /// A `WorkdirSpec` is strings and numbers in a tagged enum, so it always
    /// serializes to a JSON value; `expect` keeps that invariant explicit
    /// instead of silently clearing the workdir if a future variant breaks it.
    pub fn set_workdir(&mut self, workdir: Option<WorkdirSpec>) {
        self.workdir = workdir.map(|spec| {
            serde_json::to_value(spec).expect("a WorkdirSpec serializes to a JSON value")
        });
    }
}

impl fmt::Debug for CreateSessionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `env` can carry credentials (a token bag's base value, an operator
        // secret): print its keys only, never its values.
        let env_keys: Option<Vec<&String>> = self.env.as_ref().map(|env| env.keys().collect());
        f.debug_struct("CreateSessionRequest")
            .field("name", &self.name)
            .field("agent", &self.agent)
            .field("backend", &self.backend)
            .field("work", &self.work)
            .field("workdir", &self.workdir)
            .field("guest_workdir", &self.guest_workdir)
            .field("env", &env_keys)
            .field("workspace", &self.workspace)
            .field("pull", &self.pull)
            .finish()
    }
}

/// `attachInfo` / `shellInfo` response.
///
/// Every field carries `#[serde(default)]` so a client still parses a body an
/// older runtime answered with a key omitted. Serialization keeps all eight
/// keys present, with `null` for an absent `name`, `note` or `tty`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AttachInfo {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub websocket_path: String,
    #[serde(default)]
    pub live: bool,
    #[serde(default)]
    pub note: Option<String>,
    /// The harness terminal's socket, when the agent declares a `tty`.
    #[serde(default)]
    pub tty: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn attach_info_serializes_all_eight_keys_with_nulls_for_absent_options() {
        let with_tty = AttachInfo {
            mode: "tty".into(),
            status: "running".into(),
            session_id: "s1".into(),
            name: None,
            websocket_path: "/v1/sessions/s1/attach/ws".into(),
            live: true,
            note: None,
            tty: Some("/v1/sessions/s1/tty/ws".into()),
        };
        assert_eq!(
            serde_json::to_value(&with_tty).unwrap(),
            json!({
                "mode": "tty",
                "status": "running",
                "sessionId": "s1",
                "name": null,
                "websocketPath": "/v1/sessions/s1/attach/ws",
                "live": true,
                "note": null,
                "tty": "/v1/sessions/s1/tty/ws",
            })
        );

        let without_tty = AttachInfo {
            mode: "tty".into(),
            status: "idle".into(),
            session_id: "s2".into(),
            name: Some("writer".into()),
            websocket_path: "/v1/sessions/s2/shell/ws".into(),
            live: true,
            note: Some("no agent process".into()),
            tty: None,
        };
        assert_eq!(
            serde_json::to_value(&without_tty).unwrap(),
            json!({
                "mode": "tty",
                "status": "idle",
                "sessionId": "s2",
                "name": "writer",
                "websocketPath": "/v1/sessions/s2/shell/ws",
                "live": true,
                "note": "no agent process",
                "tty": null,
            })
        );
    }

    #[test]
    fn attach_info_tolerates_a_body_that_omits_keys() {
        let empty: AttachInfo = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, AttachInfo::default());

        let older: AttachInfo = serde_json::from_value(json!({
            "mode": "tty",
            "status": "idle",
            "sessionId": "s1",
            "websocketPath": "/v1/sessions/s1/attach/ws",
            "live": true
        }))
        .unwrap();
        assert_eq!(
            older,
            AttachInfo {
                mode: "tty".into(),
                status: "idle".into(),
                session_id: "s1".into(),
                name: None,
                websocket_path: "/v1/sessions/s1/attach/ws".into(),
                live: true,
                note: None,
                tty: None,
            }
        );
    }
}
