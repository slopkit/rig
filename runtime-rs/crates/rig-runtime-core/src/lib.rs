//! Runtime domain: sessions, backends, filesystem, ACP, triggers, secret-guard,
//! and the web data the server renders. The server binary lives in
//! `rig-runtime`.

pub mod acp;
pub mod acp_catalog;
pub mod acp_work;
pub mod analytics;
pub mod backends;
pub mod beneath;
pub mod bwrap;
pub mod config;
pub(crate) mod constant_time;
pub mod dev_env;
pub mod gc;
pub mod harness_runner;
pub mod jwt;
pub mod lifecycle;
pub mod log;
pub mod sandbox;
pub mod schemas;
pub mod secret_guard;
pub mod session;
pub mod session_context;
pub mod session_dns;
pub mod session_files;
pub mod session_fs;
pub mod session_git;
pub mod session_logs;
pub mod session_names;
pub mod session_net;
pub mod session_ns;
pub mod session_origin;
pub mod session_overlay;
pub mod session_part;
pub mod session_processes;
pub mod session_secrets;
pub mod session_services;
pub mod session_turn;
pub mod sessions;
pub mod store;
pub mod t3;
pub mod token_bags;
pub mod tokens;
pub mod transcripts;
pub mod triggers;
pub mod tty;
pub mod version;
pub mod web;
pub mod workdir_claims;

/// Test-only support shared across this crate's modules.
///
/// `NixBackend::resolve_image_outputs` resolves repositories through
/// `load_user_repositories()`, which reads the process-global `RIG_USER_CONFIG`.
/// That is the only seam the backend exposes, and `#[test]` functions in one
/// crate share a process and run in parallel, so any test that points it at a
/// stub repository must hold this lock for the whole span in which it is set.
/// Two tests doing so concurrently would each see the other's repository.
#[cfg(test)]
pub(crate) mod test_support {
    use std::ffi::OsString;

    /// Serializes tests that mutate `RIG_USER_CONFIG`. Pair with [`EnvVarGuard`].
    pub(crate) fn repo_config_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Sets `RIG_USER_CONFIG` to `path` and restores the previous value on drop,
    /// so a panicking test cannot leave the variable pointing at its stub repo.
    pub(crate) struct EnvVarGuard {
        previous: Option<OsString>,
    }

    impl EnvVarGuard {
        pub(crate) fn set_config(path: &std::path::Path) -> Self {
            let previous = rig_core::core::env::var_os("RIG_USER_CONFIG");
            std::env::set_var("RIG_USER_CONFIG", path);
            Self { previous }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("RIG_USER_CONFIG", value),
                None => std::env::remove_var("RIG_USER_CONFIG"),
            }
        }
    }
}
