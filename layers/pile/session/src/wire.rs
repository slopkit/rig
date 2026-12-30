//! Pile's side of a snapshot, as its `docs/api.md` says it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub path: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkRepo {
    pub repo: String,
    pub tree: String,
    pub head: Option<String>,
    #[serde(default)]
    pub left_out: Vec<LeftOut>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExactEdit {
    pub call: String,
    pub repo: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Mark {
    pub calls: Vec<String>,
    /// Empty: the agent has a checkout of its own, which a session's is.
    pub checkout: String,
    pub repos: Vec<MarkRepo>,
    pub edits: Vec<ExactEdit>,
}

/// Where to go on.
#[derive(Debug, Clone, Deserialize)]
pub struct SoFar {
    pub next: u32,
    pub repos: Vec<MarkRepo>,
    pub file_bytes: u64,
}

#[derive(Debug, Deserialize)]
pub struct Taken {
    pub next: u32,
}

#[derive(Debug, Deserialize)]
pub struct Repo {
    pub id: String,
    pub path: String,
}

/// Of a Thread, only which repositories belong to it.
#[derive(Debug, Deserialize)]
pub struct Thread {
    pub repos: Vec<ThreadRepo>,
}

#[derive(Debug, Deserialize)]
pub struct ThreadRepo {
    pub repo: String,
}
