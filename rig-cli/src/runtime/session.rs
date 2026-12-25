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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn runtime_session_parses_todays_response_and_tolerates_an_unknown_work_key() {
        let session: RuntimeSession = serde_json::from_value(json!({
            "id": "s1",
            "name": "one",
            "agent": "echo",
            "backend": "nix",
            "status": "idle",
            "createdAt": "2026-12-01T00:00:00.000Z",
            "work": {"prompt": "hi", "context": {"mr": 7}, "futureField": true},
            "workdir": {"kind": "clone", "url": "https://gitlab.com/a/b.git", "ref": "main"},
            "fs": {
                "homeDir": "/data/sessions/s1/home",
                "workdirHostPath": "/data/sessions/s1/workdir",
                "guestWorkdir": "/home/dev/project",
                "rootStorePath": "/nix/store/x",
                "nixUpper": "/ignored/nix-upper"
            }
        }))
        .unwrap();
        assert_eq!(session.id, "s1");
        assert_eq!(session.name.as_deref(), Some("one"));
        assert_eq!(session.agent, "echo");
        assert_eq!(session.backend, "nix");
        assert_eq!(session.status, "idle");
        assert_eq!(
            session.created_at.as_deref(),
            Some("2026-12-01T00:00:00.000Z")
        );
        let work = serde_json::to_value(session.work.as_ref().expect("work")).unwrap();
        assert_eq!(work["prompt"], json!("hi"));
        assert_eq!(work["context"], json!({"mr": 7}));
        let workdir = serde_json::to_value(session.workdir.as_ref().expect("workdir")).unwrap();
        assert_eq!(
            workdir,
            json!({"kind": "clone", "url": "https://gitlab.com/a/b.git", "ref": "main"})
        );
        let fs = session.fs.as_ref().expect("fs");
        assert_eq!(fs.home_dir, "/data/sessions/s1/home");
        assert_eq!(fs.workdir_host_path, "/data/sessions/s1/workdir");
        assert_eq!(fs.guest_workdir.as_deref(), Some("/home/dev/project"));
    }

    #[test]
    fn create_session_request_serializes_todays_json_with_image_and_without_env() {
        let body = CreateSession {
            name: Some("demo".into()),
            image: Some("deepwriter:latest".into()),
            agent: "deepwriter:latest".into(),
            backend: Some("nix".into()),
            work: Some(json!({"prompt": "do it"})),
            workdir: Some(WorkdirSpec::Clone {
                url: "https://gitlab.com/a/b.git".into(),
                r#ref: Some("main".into()),
                depth: Some(1),
            }),
            guest_workdir: Some("/home/dev/project".into()),
            workspace: Some("/home/dev/project".into()),
            pull: Some(rig_core::registry::pull::PullPolicy::Always),
        };
        assert_eq!(
            serde_json::to_value(&body).unwrap(),
            json!({
                "name": "demo",
                "image": "deepwriter:latest",
                "agent": "deepwriter:latest",
                "backend": "nix",
                "work": {"prompt": "do it"},
                "workdir": {
                    "kind": "clone",
                    "url": "https://gitlab.com/a/b.git",
                    "ref": "main",
                    "depth": 1
                },
                "guestWorkdir": "/home/dev/project",
                "workspace": "/home/dev/project",
                "pull": "always"
            })
        );
    }
}
