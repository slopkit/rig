//! `GET /v1/transcripts/{id}`: a session's stored transcript with each
//! update's time, while the session lives and for
//! `RIG_TRANSCRIPT_RETENTION_MS` after it is deleted. `mem evaluate` reads it
//! (slopkit/mem `docs/rig-source.md`); the wire names below are that contract.

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTranscript {
    pub session_id: String,
    pub name: Option<String>,
    pub agent: String,
    /// As stored. A deleted session is `stopped`.
    pub status: String,
    pub created_at: String,
    /// When `DELETE /v1/sessions/{id}` kept the transcript; `null` while the
    /// session lives.
    pub deleted_at: Option<String>,
    /// Every stored update, in the order the runtime appended it. Streamed text
    /// is merged into chunks of up to 200 characters.
    pub updates: Vec<TranscriptUpdate>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TranscriptUpdate {
    /// When the runtime received the update (`YYYY-MM-DDTHH:MM:SS.mmmZ`), as
    /// stored. For merged text, when its first part arrived.
    pub at: String,
    pub update: Value,
}

/// Whether `presented` is one of `tokens`. Each comparison is constant-time,
/// and every token is compared, so the answer's timing says nothing about
/// which one matched or how close a guess came.
pub fn token_matches(tokens: &[String], presented: &str) -> bool {
    tokens.iter().fold(false, |hit, token| {
        crate::constant_time::eq(token, presented) | hit
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_token_matches_only_itself() {
        let tokens = vec!["a".repeat(32), "b".repeat(32)];
        assert!(token_matches(&tokens, &"b".repeat(32)));
        assert!(!token_matches(&tokens, &"c".repeat(32)));
        assert!(!token_matches(&tokens, ""));
        assert!(!token_matches(&[], &"a".repeat(32)));
    }

    #[test]
    fn the_wire_names_are_the_contract() {
        let transcript = SessionTranscript {
            session_id: "s-1".into(),
            name: None,
            agent: "agency-developer".into(),
            status: "idle".into(),
            created_at: "2026-12-09T09:00:00.000Z".into(),
            deleted_at: None,
            updates: vec![TranscriptUpdate {
                at: "2026-12-09T09:00:01.000Z".into(),
                update: serde_json::json!({"sessionUpdate": "plan"}),
            }],
        };
        assert_eq!(
            serde_json::to_value(&transcript).unwrap(),
            serde_json::json!({
                "sessionId": "s-1", "name": null, "agent": "agency-developer",
                "status": "idle", "createdAt": "2026-12-09T09:00:00.000Z", "deletedAt": null,
                "updates": [{"at": "2026-12-09T09:00:01.000Z", "update": {"sessionUpdate": "plan"}}]
            })
        );
    }
}
