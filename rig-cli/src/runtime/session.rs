//! Runtime session wire types (mirrors `runtime/src/backends/types.ts` and the
//! CLI's `RuntimeSession` / `WorkdirSpec` in `rig/src/lib/runtime-client.ts`).

use serde::{Deserialize, Serialize};

/// A workdir request attached to `session create`. Tagged by `kind`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WorkdirSpec {
    Host {
        path: String,
    },
    Clone {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#ref: Option<String>,
        /// `0` fetches the full history; absent leaves the runtime default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth: Option<u32>,
    },
    Persistent {
        name: String,
    },
}

/// Prepared session filesystem paths (present after a successful create).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionFs {
    pub home_dir: String,
    pub workdir_host_path: String,
    #[serde(default)]
    pub root_store_path: String,
    /// Where the workdir appears inside the sandbox; older runtimes omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
}

/// A runtime session, as returned by the session HTTP routes.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSession {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<WorkdirSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs: Option<SessionFs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl RuntimeSession {
    /// The name-or-id label used in human output.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.id.clone())
    }
}

/// Body for `POST /v1/sessions`.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CreateSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<WorkdirSpec>,
    /// Guest path the workdir is bound onto inside the sandbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_workdir: Option<String>,
    /// Workspace a catalog agent builds from; the CLI's project root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// `missing`, `always` or `never`; absent lets the runtime pick per ref.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull: Option<rig_core::registry::pull::PullPolicy>,
}

/// `attachInfo` / `shellInfo` response.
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
