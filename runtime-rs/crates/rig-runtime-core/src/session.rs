//! Session records and the status machine.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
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

/// A session as returned by the API. Unknown fields preserved through SQLite
/// live in `extra` (serialized as `record_json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub agent: String,
    pub backend: String,
    pub status: SessionStatus,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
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
            error: None,
            extra: serde_json::Map::new(),
        }
    }
}
