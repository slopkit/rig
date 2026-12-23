//! Firecracker backend — API + status machine.
//!
//! Real VMM requires `/dev/kvm`. Without it, create still records a stub
//! session (unless `KIT_FIRECRACKER_STUB=0`) so suspend/resume contracts can be
//! tested. Stub sessions are `idle` (not `running`) — no guest is executing.

use std::path::PathBuf;

use async_trait::async_trait;
use rig_core::core::error::RigError;
use rig_core::core::time::now_rfc3339_millis;

use crate::backends::{Backend, Capabilities};
use crate::sandbox::apply_sandbox_policy;
use crate::session::{SessionRecord, SessionSpec, SessionStatus};

pub struct FirecrackerBackend {
    pub workspace_root: PathBuf,
}

fn kvm_available() -> bool {
    std::path::Path::new("/dev/kvm").exists()
}

#[async_trait]
impl Backend for FirecrackerBackend {
    fn id(&self) -> &'static str {
        "firecracker"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::firecracker()
    }

    async fn create(&self, spec: &SessionSpec) -> Result<SessionRecord, RigError> {
        let allow_stub = rig_core::core::env::var("KIT_FIRECRACKER_STUB").as_deref() != Ok("0");
        let kvm = kvm_available();
        if !kvm && !allow_stub {
            return Err(RigError::new(
                "firecracker backend refused: no /dev/kvm and KIT_FIRECRACKER_STUB=0",
            ));
        }
        let sandbox = apply_sandbox_policy(&self.workspace_root, "firecracker");
        let mut record = SessionRecord::new(
            spec.id.clone(),
            spec.name.clone(),
            spec.agent.clone(),
            "firecracker".to_string(),
            now_rfc3339_millis(),
        );
        record.status = if kvm {
            SessionStatus::Running
        } else {
            SessionStatus::Idle
        };
        record.attach_url = Some(record.attach_url());
        record.acp_url = Some(record.acp_url());
        record.sandbox = Some(sandbox);
        record.error = Some(if kvm {
            "firecracker VMM not fully wired — session recorded on KVM host".to_string()
        } else {
            "firecracker VMM stub — no /dev/kvm; status-only session (idle)".to_string()
        });
        Ok(record)
    }

    async fn suspend(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        if !matches!(record.status, SessionStatus::Running | SessionStatus::Idle) {
            return Err(RigError::new(format!(
                "cannot suspend session in status {}",
                record.status.as_str()
            )));
        }
        record.status = SessionStatus::Suspended;
        if record.error.is_none() {
            record.error = Some(if kvm_available() {
                "firecracker suspend stub — snapshot API not wired".to_string()
            } else {
                "firecracker VMM stub — status-only suspend".to_string()
            });
        }
        Ok(())
    }

    async fn resume(&self, record: &mut SessionRecord) -> Result<(), RigError> {
        if record.status != SessionStatus::Suspended {
            return Err(RigError::new(format!(
                "cannot resume session in status {}",
                record.status.as_str()
            )));
        }
        record.status = if kvm_available() {
            SessionStatus::Running
        } else {
            SessionStatus::Idle
        };
        Ok(())
    }
}
