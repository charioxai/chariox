//! Archived Rooms: an ended Room the person or owner agent lists and restores outside its Project.
use super::*;
use crate::local::ArchivedSessionSummary;
use crate::session::{RuntimeProjectStatus, RuntimeSession, SessionStatus};

impl KernelRuntimeState {
    /// The caller's archived Rooms, newest archive first. Rooms of an archived Project are
    /// left out: they come back with their Project.
    pub fn list_archived_sessions(
        &self,
        caller_user_id: &str,
    ) -> Result<Vec<ArchivedSessionSummary>, DaemonError> {
        let mut sessions = self
            .owned
            .session_store
            .ended_sessions()?
            .into_iter()
            .filter(|session| !session.is_hidden())
            .filter(|session| self.acts_for_room_owner(session, caller_user_id))
            .filter(|session| !self.project_is_archived(session.project_id()))
            .map(|session| ArchivedSessionSummary {
                id: session.id().to_string(),
                alias: session.alias().map(str::to_string),
                project_id: session.project_id().to_string(),
                archived_at_ms: session.last_used_at_ms(),
            })
            .collect::<Vec<_>>();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.archived_at_ms));
        Ok(sessions)
    }

    pub async fn restore_session(
        &self,
        session_id: &str,
        caller_user_id: &str,
    ) -> Result<RuntimeSession, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        if !self.acts_for_room_owner(&session, caller_user_id) {
            return Err(DaemonError::OwnershipAccessDenied {
                user_id: caller_user_id.to_string(),
                owner_user_id: session.owner_user_id().to_string(),
                resource: session_id.to_string(),
                operation: "session.restore",
            });
        }
        if session.status() != SessionStatus::Ended {
            return Err(DaemonError::SessionOperationNotAllowed {
                session_id: session_id.to_string(),
                status: session.status(),
                operation: "session.restore",
            });
        }
        if self.project_is_archived(session.project_id()) {
            return Err(DaemonError::LocalTransport {
                operation: "session.restore",
                message: format!(
                    "Room `{session_id}` belongs to archived Project `{}`; restore the Project to bring its Rooms back",
                    session.project_id()
                ),
            });
        }
        let session = self
            .restore_ended_room(session_id, "runtime_restore_session")
            .await?;
        self.owned.runtime_projection_changes.record_change();
        Ok(session)
    }

    /// Parks an ended Room and gives it back the agents its ended snapshot holds.
    pub async fn restore_ended_room(
        &self,
        session_id: &str,
        source: &'static str,
    ) -> Result<RuntimeSession, DaemonError> {
        self.owned.session_store.write_room(
            &self.owned.durable_state_store,
            session_id,
            crate::session::RoomUpdate::Restore(source, &self.owned.agent_store),
            |sessions| {
                let room = sessions.get_session(session_id)?;
                if room.status() != SessionStatus::Ended {
                    return Err(DaemonError::SessionOperationNotAllowed {
                        session_id: session_id.to_owned(),
                        status: room.status(),
                        operation: "session.restore",
                    });
                }
                sessions.transition_session(session_id, SessionStatus::Parked)?;
                Ok(Some(()))
            },
            |_| Ok(()),
        )?;
        self.owned.session_snapshot(session_id)
    }

    fn project_is_archived(&self, project_id: &str) -> bool {
        self.owned
            .session_store
            .get_project(project_id)
            .is_ok_and(|project| project.status() == RuntimeProjectStatus::Archived)
    }
}
