//! Whether the source of an agent's notification trigger can reach this kernel. The trigger
//! carries the answer so every client shows the same state without asking the inventory.
use super::workflow_notification_router::source_available;
use super::*;
use crate::session::{AgentTriggerNotificationSource, AgentTriggerSource};

impl KernelRuntimeState {
    /// Recomputes `source_available` of every notification trigger from the notification
    /// inventory and publishes each room whose triggers changed. Call it after the inventory
    /// changes.
    pub fn sync_agent_notification_trigger_availability(&self) -> Result<(), DaemonError> {
        let rooms = self.owned.session_store.read().list_sessions();
        for session in rooms {
            let availability = self.agent_notification_trigger_availability(&session)?;
            if availability.is_empty() {
                continue;
            }
            let changed = match self.owned.session_store.write_room(
                &self.owned.durable_state_store,
                session.id(),
                crate::session::RoomUpdate::Change("agent_trigger_source_availability"),
                |sessions| {
                    Ok(sessions
                        .set_notification_trigger_availability(session.id(), &availability)?
                        .then_some(()))
                },
                |_| Ok(()),
            ) {
                Ok(changed) => changed,
                Err(
                    DaemonError::SessionNotFound { .. }
                    | DaemonError::SessionOperationNotAllowed {
                        status: crate::session::SessionStatus::Ended,
                        ..
                    },
                ) => continue,
                Err(error) => return Err(error),
            };
            if changed.is_some() {
                match self.owned.session_snapshot(session.id()) {
                    Ok(_) | Err(DaemonError::SessionNotFound { .. }) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        self.sync_agent_subscription_errors()
    }

    fn agent_notification_trigger_availability(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> Result<Vec<(String, bool)>, DaemonError> {
        let triggers: Vec<_> = session
            .agent_triggers()
            .iter()
            .filter_map(|trigger| match trigger.source() {
                AgentTriggerSource::Notification {
                    source: AgentTriggerNotificationSource::Workflow { source_id },
                    ..
                } => Some((trigger.id().to_owned(), source_id.clone())),
                _ => None,
            })
            .collect();
        if triggers.is_empty() {
            return Ok(Vec::new());
        }
        let owner = session.owner_user_id();
        let (local, _, _) = self
            .owned
            .durable_state_store
            .notification_inventory(owner)?;
        let cached = self
            .owned
            .durable_state_store
            .notification_cached_sources(owner)?;
        let sessions = self.owned.session_store.read();
        Ok(triggers
            .into_iter()
            .map(|(trigger_id, source_id)| {
                let available = local.iter().any(|s| {
                    s.source_id == source_id && s.enabled && source_available(&sessions, s)
                }) || cached
                    .iter()
                    .any(|s| s.source_id == source_id && s.available);
                (trigger_id, available)
            })
            .collect())
    }
}
