//! Shared session HTTP wire shapes: workdir kinds and initial work.

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
