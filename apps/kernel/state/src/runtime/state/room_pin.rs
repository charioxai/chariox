//! Room stars are persisted and published through the ordinary session projection.
use super::*;
use crate::session::RuntimeSession;

impl KernelRuntimeState {
    pub async fn set_room_pinned(
        &self,
        session_id: &str,
        pinned: bool,
        caller_user_id: &str,
    ) -> Result<RuntimeSession, DaemonError> {
        self.owned.session_store.change_room(
            &self.owned.durable_state_store,
            session_id,
            "room_pin_changed",
            |sessions| {
                let session = sessions.active_session_mut(session_id, "pin Room")?;
                if !self.acts_for_room_owner(session, caller_user_id) {
                    return Err(DaemonError::OwnershipAccessDenied {
                        user_id: caller_user_id.to_string(),
                        owner_user_id: session.owner_user_id().to_string(),
                        resource: session_id.to_string(),
                        operation: "pin Room",
                    });
                }
                session.set_pinned(pinned);
                Ok(())
            },
        )?;
        let session = self
            .owned
            .session_snapshot_without_projection_update(session_id)?;
        self.owned.runtime_projection_changes.record_change();
        Ok(session)
    }
}
