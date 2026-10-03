//! Shared `reqwest` client construction with explicit timeouts.

use std::time::Duration;

use crate::core::error::RigError;
use crate::core::tls;

/// A client with a whole-request timeout and the default redirect policy.
pub fn client(timeout: Duration) -> Result<reqwest::Client, RigError> {
    tls::with_extra_roots(reqwest::Client::builder())
        .timeout(timeout)
        .build()
        .map_err(build_error)
}

/// A client for large transfers: bounded connect and per-read idle time but no
/// whole-request deadline, so a big body on a slow link is not aborted.
pub fn streaming_client(connect: Duration, read: Duration) -> Result<reqwest::Client, RigError> {
    tls::with_extra_roots(reqwest::Client::builder())
        .connect_timeout(connect)
        .read_timeout(read)
        .build()
        .map_err(build_error)
}

/// A client with a whole-request timeout and a bounded redirect chain (the
/// public card/catalog/installer fetchers follow up to 10 redirects).
pub fn redirecting_client(timeout: Duration) -> Result<reqwest::Client, RigError> {
    tls::with_extra_roots(reqwest::Client::builder())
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
    fn builds_all_clients() {
        assert!(client(Duration::from_secs(30)).is_ok());
        assert!(redirecting_client(Duration::from_secs(30)).is_ok());
        assert!(streaming_client(Duration::from_secs(10), Duration::from_secs(60)).is_ok());
    }
}
