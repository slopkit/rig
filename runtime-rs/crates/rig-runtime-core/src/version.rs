//! Runtime contract version and service name.
//!
//! The version a process *reports* is `RIG_RELEASE_VERSION` when the
//! environment sets it, else the value baked in from the repo-root `VERSION`
//! by `build.rs`. The deploy supplies it so the runtime image does not embed
//! the release version: a version bump alone must not change the binary, or the
//! content-addressed image tag in `.gitlab-ci.yml` would change on every push.

use std::sync::OnceLock;

pub const SERVICE: &str = "rig-runtime";

/// Compile-time fallback, baked by `build.rs` from the repo-root `VERSION`.
pub const RUNTIME_VERSION_BAKED: &str = env!("RIG_RUNTIME_VERSION");

/// `RIG_RELEASE_VERSION` when set and non-empty, else the baked value.
pub fn runtime_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            rig_core::core::env::var("RIG_RELEASE_VERSION")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| RUNTIME_VERSION_BAKED.to_string())
        })
        .as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reported_version_falls_back_to_the_baked_one() {
        // The runtime's own tests do not set RIG_RELEASE_VERSION, so this is the
        // fallback the CLI relies on when it starts a background runtime.
        assert!(!RUNTIME_VERSION_BAKED.is_empty());
        assert_eq!(runtime_version(), RUNTIME_VERSION_BAKED);
    }
}
