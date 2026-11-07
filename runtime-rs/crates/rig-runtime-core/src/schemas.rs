//! Request-body schemas (workdir kinds).

use serde::{Deserialize, Serialize};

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

pub fn parse_workdir_spec(value: &serde_json::Value) -> Option<WorkdirSpec> {
    serde_json::from_value(value.clone()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_each_kind_and_rejects_unknown_fields() {
        assert_eq!(
            parse_workdir_spec(&json!({"kind": "host", "path": "/host/project"})),
            Some(WorkdirSpec::Host {
                path: "/host/project".into()
            })
        );
        assert_eq!(
            parse_workdir_spec(&json!({"kind": "clone", "url": "https://x/y", "ref": "main"})),
            Some(WorkdirSpec::Clone {
                url: "https://x/y".into(),
                git_ref: Some("main".into()),
                depth: None
            })
        );
        assert_eq!(
            parse_workdir_spec(&json!({"kind": "clone", "url": "https://x/y", "depth": 0})),
            Some(WorkdirSpec::Clone {
                url: "https://x/y".into(),
                git_ref: None,
                depth: Some(0)
            })
        );
        assert_eq!(
            parse_workdir_spec(&json!({"kind": "persistent", "name": "work"})),
            Some(WorkdirSpec::Persistent {
                name: "work".into()
            })
        );
        assert_eq!(
            parse_workdir_spec(&json!({"kind": "host", "path": "/x", "extra": 1})),
            None
        );
        assert_eq!(parse_workdir_spec(&json!({"kind": "nope"})), None);
    }
}
