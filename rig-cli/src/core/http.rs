//! Shared `reqwest` client construction with explicit whole-request timeouts.

use std::time::Duration;

use crate::core::error::RigError;

/// A client with a whole-request timeout and no redirect limit.
pub fn client(timeout: Duration) -> Result<reqwest::Client, RigError> {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(build_error)
}

/// A client with a whole-request timeout and a bounded redirect chain (the
/// public card/catalog/installer fetchers follow up to 10 redirects).
pub fn redirecting_client(timeout: Duration) -> Result<reqwest::Client, RigError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(timeout)
        .build()
        .map_err(build_error)
}

fn build_error(e: reqwest::Error) -> RigError {
    RigError::new(format!("cannot build HTTP client: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_both_clients() {
        assert!(client(Duration::from_secs(30)).is_ok());
        assert!(redirecting_client(Duration::from_secs(30)).is_ok());
    }
}
