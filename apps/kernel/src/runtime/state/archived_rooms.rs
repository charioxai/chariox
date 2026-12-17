//! Archived Rooms: an ended Room the person or owner agent lists and restores outside its Project.
use super::*;
use crate::local::ArchivedSessionSummary;
use crate::session::{RuntimeProjectStatus, RuntimeSession, SessionStatus};

impl KernelRuntimeState {
    /// The caller's archived Rooms, newest archive first. Rooms of an archived Project are
    /// left out: they come back with their Project.
    pub(crate) fn list_archived_sessions(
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

    pub(crate) async fn restore_session(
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
    pub(super) async fn restore_ended_room(
        &self,
        session_id: &str,
        source: &'static str,
    ) -> Result<RuntimeSession, DaemonError> {
        let ended = self.owned.session_store.restore_ended_session(session_id)?;
        // Archiving drops the live agents; the ended snapshot still holds
        // them, so the restored Room gets its own agents back, not new ones.
        let agents = ended.agents().to_vec();
        for agent in &agents {
            self.owned.agent_store.restore_agent(agent.clone());
        }
        let session = self.owned.session_snapshot(ended.id())?;
        self.append_session_durable_event("session.updated", &session, source)
            .await?;
        for agent in &agents {
            self.owned.durable_state_store.append_event(
                "agent.updated",
                Some(agent.id().to_string()),
                serde_json::json!({"agent": agent, "source": source}),
            )?;
        }
        Ok(session)
    }

    fn project_is_archived(&self, project_id: &str) -> bool {
        self.owned
            .session_store
            .get_project(project_id)
            .is_ok_and(|project| project.status() == RuntimeProjectStatus::Archived)
    }
}
