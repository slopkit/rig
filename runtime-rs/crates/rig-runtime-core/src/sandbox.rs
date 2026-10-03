//! Sandbox policy loading for the backends. Default-deny; gaps documented.

use std::path::Path;

use serde_json::{json, Value};

use crate::session::AppliedSandbox;

/// Load `.agent/sandbox.enforce.json` (or `.agent/sandbox.json`) from the
/// session root and attach it to the session record.
pub fn apply_sandbox_policy(workspace_root: &Path, backend: &str) -> AppliedSandbox {
    let enforce = workspace_root.join(".agent/sandbox.enforce.json");
    let sandbox = workspace_root.join(".agent/sandbox.json");
    let mut policy = json!({ "networkAllow": [], "fsWriteAllow": [] });
    let mut policy_path: Option<String> = None;

    if enforce.exists() {
        policy_path = Some(enforce.to_string_lossy().into_owned());
        match std::fs::read_to_string(&enforce)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        {
            Some(raw) => policy = raw.get("policy").cloned().unwrap_or(raw),
            None => {
                return AppliedSandbox {
                    mode: "default-deny".into(),
                    backend: backend.to_string(),
                    policy_path,
                    policy: json!({ "error": "invalid sandbox.enforce.json" }),
                    gaps: vec!["sandbox policy file unreadable — default deny assumed".into()],
                }
            }
        }
    } else if sandbox.exists() {
        policy_path = Some(sandbox.to_string_lossy().into_owned());
        match std::fs::read_to_string(&sandbox)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        {
            Some(raw) => policy = raw,
            None => {
                return AppliedSandbox {
                    mode: "default-deny".into(),
                    backend: backend.to_string(),
                    policy_path,
                    policy: json!({ "error": "invalid sandbox.json" }),
                    gaps: vec!["sandbox policy file unreadable — default deny assumed".into()],
                }
            }
        }
    }

    let gaps = if backend == "nix" {
        vec![
            "nix backend: no host network namespace isolation in v1".to_string(),
            "nix backend: writeAllow is enforced with landlock (fs) where available; network remains advisory".to_string(),
        ]
    } else {
        vec!["firecracker: guest LSM/landlock + net filter apply when VMM is wired".to_string()]
    };

    AppliedSandbox {
        mode: "default-deny".into(),
        backend: backend.to_string(),
        policy_path,
        policy,
        gaps,
    }
}
