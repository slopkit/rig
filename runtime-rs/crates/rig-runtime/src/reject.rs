//! The plain-text bodies the runtime answers a rejected request with.
//!
//! Not every refusal is JSON. The WebSocket routes, the auth middleware, the
//! webhook ingress, and the runtime's own API all answer in text, and a client
//! shows that body as it is (`rig attach` quotes it in its own error). The text
//! is therefore wire, and each body has one definition here instead of a
//! literal at every route that can answer it.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// `401` — no credential, a credential the store rejected, or one that lacks the
/// scope this route needs. All three answer the same body: which one failed is
/// not the caller's business. The page routes answer a form submit with it too;
/// the page behind that is where signing in happens.
pub(crate) fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "unauthorized\n").into_response()
}

/// `404` — the route names a session the registry does not have.
pub(crate) fn session_not_found() -> Response {
    (StatusCode::NOT_FOUND, "session not found\n").into_response()
}

/// `404` — the route names a kind of resource and an id that does not exist.
pub(crate) fn not_found(kind: &str, id: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("{kind} '{id}' not found\n")).into_response()
}

/// `409` when the error says the resource already exists or its name is
/// reserved, else `500`.
pub(crate) fn conflict_or_internal(err: rig_core::core::error::RigError) -> Response {
    if err.message.contains("already exists") || err.message.contains("is reserved for") {
        (StatusCode::CONFLICT, format!("{}\n", err.message)).into_response()
    } else {
        internal(err)
    }
}

/// `400` with a plain-text reason line.
pub(crate) fn bad_request(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, format!("{message}\n")).into_response()
}

/// `404` when the error says "not found", else `400`.
pub(crate) fn bad_request_or_not_found(err: rig_core::core::error::RigError) -> Response {
    if err.message.contains("not found") {
        (StatusCode::NOT_FOUND, format!("{}\n", err.message)).into_response()
    } else {
        (StatusCode::BAD_REQUEST, format!("{}\n", err.message)).into_response()
    }
}

/// `500` — an internal failure, logged and answered as plain text.
pub(crate) fn internal(err: rig_core::core::error::RigError) -> Response {
    tracing::error!("{err}");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn status_and_body(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, String::from_utf8(body.to_vec()).expect("utf-8"))
    }

    #[tokio::test]
    async fn each_rejection_keeps_the_bytes_the_client_keys_off() {
        // `rig attach` decides how to explain a failure from the status and the
        // body (`connect_error_message` matches `401`/`unauthorized`), so these
        // bytes are wire. Pinning them here makes the module doc a contract
        // rather than a comment: a reworded body fails this test, not a user's
        // attach.
        assert_eq!(
            status_and_body(unauthorized()).await,
            (StatusCode::UNAUTHORIZED, "unauthorized\n".to_string())
        );
        assert_eq!(
            status_and_body(session_not_found()).await,
            (StatusCode::NOT_FOUND, "session not found\n".to_string())
        );
    }

    #[tokio::test]
    async fn a_name_that_is_taken_or_reserved_is_a_conflict() {
        let dir = crate::test_support::tempdir().unwrap();
        let state = crate::test_support::test_state(dir.path());
        let owner = rig_runtime_core::tokens::ADMIN_OWNER;
        let mut spec = crate::test_support::spec_named("echo");
        spec.name = Some(rig_runtime_core::homes::home_name("desk", owner));
        let reserved = state.registry.begin_create(&mut spec).unwrap_err();
        spec.name = Some("taken".into());
        state.registry.begin_create(&mut spec).unwrap();
        spec.id.push('2');
        let taken = state.registry.begin_create(&mut spec).unwrap_err();
        for err in [reserved, taken] {
            assert_eq!(conflict_or_internal(err).status(), StatusCode::CONFLICT);
        }
    }
}
