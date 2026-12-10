//! Row 682: this kernel's presence source on the ordinary notification router. It belongs to the
//! kernel's owner, not to a Room: the kernels this one sees are the owner's, so nobody else has it.
use super::*;
use crate::durable_state::workflow_notifications::NotificationOperation;
use crate::runtime::kernel_presence::KernelPresenceChange;

/// The source's place in the rows a Room's sources are keyed by.
const KERNEL_PRESENCE: &str = "kernel_presence";

/// The presence source of `owner` on kernel `kernel_id`.
pub(super) fn kernel_presence_source(
    kernel_id: &str,
    owner: &str,
) -> crate::local::WorkflowNotificationSource {
    use sha2::{Digest, Sha256};
    crate::local::WorkflowNotificationSource {
        kind: crate::local::NotificationSourceKind::KernelPresence,
        source_id: format!(
            "kernel_presence_{:x}",
            Sha256::digest(serde_json::to_vec(&(kernel_id, owner)).expect("identities serialize"))
        ),
        owner_user_id: owner.into(),
        kernel_id: kernel_id.into(),
        session_id: KERNEL_PRESENCE.into(),
        workflow_id: KERNEL_PRESENCE.into(),
        exit_node_id: "event".into(),
        enabled: true,
        available: true,
        name: KERNEL_PRESENCE.into(),
        display_name: "Kernel presence".into(),
        exit_ordinal: 0,
        options: Vec::new(),
    }
}

/// The presence source tells what this kernel sees, to followers attached to this kernel: another
/// kernel neither lists nor follows it, it has its own.
pub(super) fn local_only(source: &crate::local::WorkflowNotificationSource) -> bool {
    source.kind == crate::local::NotificationSourceKind::KernelPresence
}

impl KernelRuntimeOwnedState {
    /// Registers the presence source of `owner` unless `stored` holds it, so it can be followed
    /// before the first change. Anyone but this kernel's owner gets none.
    pub(super) fn ensure_kernel_presence_notification_source(
        &self,
        owner: &str,
        stored: &[crate::local::WorkflowNotificationSource],
    ) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        if !self.config_projection.is_kernel_owner(&home, owner) {
            return Ok(());
        }
        self.register_notification_source_if_changed(stored, kernel_presence_source(&home, owner))
    }

    /// One change becomes one occurrence on the presence source of each identity the owner has
    /// here. A source nobody listed yet has no follower and gets nothing.
    pub(crate) fn emit_kernel_presence(
        &self,
        change: &KernelPresenceChange,
    ) -> Result<(), DaemonError> {
        let home = self.config_projection.snapshot().daemon_id;
        let enrolled = self.config_projection.local_owner_user_id();
        let mut owners = vec![crate::session::DEFAULT_LOCAL_USER_ID.to_owned()];
        if enrolled != owners[0] {
            owners.push(enrolled);
        }
        for owner in owners {
            let wanted = kernel_presence_source(&home, &owner);
            let (stored, _, _) = self.durable_state_store.notification_inventory(&owner)?;
            if !stored.iter().any(|source| {
                source.kind == wanted.kind && source.source_id == wanted.source_id && source.enabled
            }) {
                continue;
            }
            self.durable_state_store
                .notify(NotificationOperation::EmitKernelPresence {
                    source_id: wanted.source_id,
                    occurrence_id: change.occurrence_id(),
                    output: crate::session::WorkflowOutputPayload::new(
                        change.message(),
                        Vec::new(),
                    ),
                    at: change.at_ms,
                })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
