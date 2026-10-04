//! Session records and the status machine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::schemas::WorkdirSpec;
use crate::session_fs::SessionFs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    #[default]
    Creating,
    Running,
    Idle,
    Suspended,
    Stopped,
    Failed,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::Running => "running",
            Self::Idle => "idle",
            Self::Suspended => "suspended",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "creating" => Self::Creating,
            "running" => Self::Running,
            "idle" => Self::Idle,
            "suspended" => Self::Suspended,
            "stopped" => Self::Stopped,
            "failed" => Self::Failed,
            _ => return None,
        })
    }

    /// Statuses a client may still attach to or prompt.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Creating | Self::Running | Self::Idle | Self::Suspended
        )
    }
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

/// Applied sandbox policy summary attached to a session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedSandbox {
    pub mode: String,
    pub backend: String,
    pub policy_path: Option<String>,
    pub policy: Value,
    pub gaps: Vec<String>,
}

/// A session as returned by the API and persisted. Unknown fields round-trip
/// through `extra`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionRecord {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub agent: String,
    pub backend: String,
    pub status: SessionStatus,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<SessionWork>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<WorkdirSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attach_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<AppliedSandbox>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs: Option<SessionFs>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionRecord {
    pub fn new(
        id: String,
        name: Option<String>,
        agent: String,
        backend: String,
        created_at: String,
    ) -> Self {
        Self {
            id,
            name,
            agent,
            backend,
            status: SessionStatus::Creating,
            created_at,
            ..Default::default()
        }
    }

    /// `name` if set, else the id — the CLI/UI address for this session.
    pub fn address(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    pub fn attach_url(&self) -> String {
        format!("/v1/sessions/{}/attach", self.id)
    }

    pub fn acp_url(&self) -> String {
        format!("/v1/sessions/{}/acp", self.id)
    }

    pub fn web_url(&self) -> String {
        format!("/sessions/{}", self.address())
    }
}

/// Spec passed to a backend to create a session.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub id: String,
    pub name: Option<String>,
    pub agent: String,
    pub backend: String,
    pub work: Option<SessionWork>,
    pub workdir: Option<WorkdirSpec>,
    pub env: BTreeMap<String, String>,
}
