//! Pluggable execution backends.

use async_trait::async_trait;
use rig_core::core::error::RigError;

use crate::session::{SessionRecord, SessionSpec, SessionStatus};

pub mod firecracker;
pub mod nix;

/// What a backend can actually do, surfaced on the API so callers know the
/// limits (e.g. `nix` cannot RAM-suspend, `firecracker` is a stub today).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub ram_suspend: bool,
    pub fs_enforce: bool,
    pub net_enforce: bool,
    pub attach: bool,
}

impl Capabilities {
    pub const fn nix() -> Self {
        Self {
            ram_suspend: false,
            // bwrap is the isolation; fs-write policy is advisory until a
            // guest-side `rig-enter` applies landlock (see follow-up spec).
            fs_enforce: false,
            net_enforce: false,
            attach: true,
        }
    }

    pub const fn firecracker() -> Self {
        Self {
            ram_suspend: false,
            fs_enforce: false,
            net_enforce: false,
            attach: false,
        }
    }
}

/// A session can be suspended only while it is running or idle.
pub(crate) fn ensure_suspendable(record: &SessionRecord) -> Result<(), RigError> {
    if !matches!(record.status, SessionStatus::Running | SessionStatus::Idle) {
        return Err(RigError::new(format!(
            "cannot suspend session in status {}",
            record.status.as_str()
        )));
    }
    Ok(())
}

/// Where resolving an agent may fetch its image from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// Any registry: the operator's sessions, and every session on a runtime
    /// that is not root (one user's own).
    Any,
    /// Only `RIG_TRUSTED_REGISTRIES` (`rig_core::registry::store_trust`): a
    /// tenant's session on a root runtime.
    Trusted,
    /// Nothing: only an image already in the store, and no catalog build.
    /// What a root runtime does for a request that has not authenticated yet
    /// (a webhook before its provider secret is checked).
    StoreOnly,
}

impl Fetch {
    /// What a session created for `tenants` may fetch.
    pub fn for_tenants(tenants: &[String]) -> Self {
        let operator = tenants
            .iter()
            .any(|tenant| tenant == crate::session_origin::OPERATOR_TENANT);
        if operator || !crate::session_ns::runtime_is_root() {
            Fetch::Any
        } else {
            Fetch::Trusted
        }
    }
}

#[async_trait]
pub trait Backend: Send + Sync {
    fn id(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;

    /// Create and start a session. May start processes but does not run initial
    /// work — the registry enqueues that after persisting the record.
    async fn create(&self, spec: &SessionSpec) -> Result<SessionRecord, RigError>;

    /// Resolve (pull if needed) an agent image ref, returning the materialized
    /// store path. Only the `nix` backend supports this today; other backends
    /// error. Used by webhook/trigger ingress to fetch an agent on demand.
    async fn resolve_materialize(&self, _agent: &str, _fetch: Fetch) -> Result<String, RigError> {
        Err(RigError::new(format!(
            "backend '{}' cannot resolve agents",
            self.id()
        )))
    }

    /// The session root an agent's sessions run in, resolved as session
    /// creation resolves it. Trigger handlers that fire before a session
    /// exists run in a throwaway sandbox on it.
    async fn resolve_root(&self, _agent: &str, _fetch: Fetch) -> Result<String, RigError> {
        Err(RigError::new(format!(
            "backend '{}' cannot resolve agents",
            self.id()
        )))
    }

    async fn suspend(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
        Err(RigError::new(format!(
            "backend '{}' cannot suspend",
            self.id()
        )))
    }

    async fn resume(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
        Err(RigError::new(format!(
            "backend '{}' cannot resume",
            self.id()
        )))
    }

    /// Start the session's runtime (its services) if it is not already
    /// running. Unlike [`Backend::resume`], this accepts any live status and
    /// never stops a running session — it only fills the gap left when a
    /// restart or crash killed the processes. Called before delivering work.
    async fn ensure_started(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
        Ok(())
    }

    async fn stop(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
        Ok(())
    }

    /// Stop processes for archiving but leave the status for the caller to set
    /// (unlike `stop`, which marks the session `stopped`).
    ///
    /// The default **errors**: a backend that forgets to override this must not
    /// let `archive_session` flip a record to `archived` while its processes
    /// keep running. A backend with nothing to stop overrides it explicitly
    /// (see [`crate::backends::nix::NixBackend`]).
    async fn park(&self, _record: &mut SessionRecord) -> Result<(), RigError> {
        Err(RigError::new(format!(
            "backend '{}' cannot park sessions",
            self.id()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionSpec;

    struct Stub;

    #[async_trait]
    impl Backend for Stub {
        fn id(&self) -> &'static str {
            "stub"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities::firecracker()
        }

        async fn create(&self, _spec: &SessionSpec) -> Result<SessionRecord, RigError> {
            unreachable!("stub backend is only used to exercise trait defaults")
        }
    }

    #[tokio::test]
    async fn park_default_errors_so_a_backend_cannot_silently_archive() {
        let mut record = SessionRecord::default();
        let err = Stub.park(&mut record).await.unwrap_err();
        assert_eq!(err.message, "backend 'stub' cannot park sessions");
    }
}
