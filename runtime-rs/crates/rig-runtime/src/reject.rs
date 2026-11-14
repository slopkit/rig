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
}
