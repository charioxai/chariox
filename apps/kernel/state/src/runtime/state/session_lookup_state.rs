// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

impl KernelRuntimeState {
    pub async fn active_prompt_agent_id(
        &self,
        session_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(self
            .owned
            .prompt_state_owner
            .active_prompt_agent_id(&session))
    }

    pub async fn focused_agent_id(&self, session_id: &str) -> Result<Option<String>, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(session.focused_agent_id().map(str::to_string))
    }

    pub async fn resolve_session_ref_id(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Result<String, DaemonError> {
        Ok(self
            .owned
            .session_store
            .read()
            .resolve_session_ref(session_ref, workspace_id)?
            .id()
            .to_string())
    }

    pub async fn resolve_session_ref_id_for_delete(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Result<String, DaemonError> {
        match self
            .owned
            .session_store
            .read()
            .resolve_session_ref_for_delete(session_ref, workspace_id)
        {
            Ok(session) => Ok(session.id().to_string()),
            Err(error @ DaemonError::SessionNotFound { .. }) if workspace_id.is_none() => {
                // Row 2594: allow deleting an already-deleted conversation AGAIN by ID only when
                // positive proof (a durable `session.deleted` mark) exists. Unknown IDs or Rooms
                // that failed to load without a `session.deleted` mark stay refused.
                if let Some((tombstone, _)) = self
                    .owned
                    .durable_state_store
                    .deleted_session_tombstone(session_ref)?
                {
                    Ok(tombstone.id().to_string())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }

    pub async fn attachment_session_id(&self, attachment_id: &str) -> Result<String, DaemonError> {
        Ok(self
            .owned
            .attachment_store
            .get_attachment(attachment_id)?
            .session_id()
            .to_string())
    }

    pub async fn attachment_owner_user_id(
        &self,
        attachment_id: &str,
    ) -> Result<String, DaemonError> {
        Ok(self
            .owned
            .attachment_store
            .get_attachment(attachment_id)?
            .owner_user_id()
            .to_string())
    }

    pub async fn session_snapshot(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.owned.session_snapshot(session_id)
    }

    /// The room and its agents as stored: enough for reads that only ask which agents a
    /// room has and who may see them. A full snapshot also reads the room's tasks, wakes and
    /// queued messages from the durable store and republishes it (b3, 2026-11-18: ~800 ms
    /// each under load, twice per history outline, on the kernel's async workers).
    pub fn session_with_agents(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let mut session = self.owned.session_store.get_session(session_id)?;
        session.set_agents(self.owned.agent_store.get_session_agents(session_id));
        Ok(session)
    }

    /// Identical reads in flight share one read (`in_flight_reads`).
    pub async fn read_once<F, Fut>(
        &self,
        key: String,
        read: F,
    ) -> Result<LocalDaemonResponse, DaemonError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>>,
    {
        self.in_flight_reads.read(key, read).await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_in_flight_read_followers(&self, expected: usize) {
        self.in_flight_reads.wait_for_followers(expected).await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_session_snapshot_builds() -> usize {
        super::session::call_counts::SNAPSHOT_BUILDS.with(|count| count.replace(0))
    }

    pub fn list_session_snapshots(&self) -> Vec<crate::session::RuntimeSession> {
        self.owned
            .session_store
            .list_sessions()
            .into_iter()
            .filter_map(|session| {
                self.owned
                    .session_snapshot_without_projection_update(session.id())
                    .ok()
            })
            .collect()
    }

    pub fn fallback_broken_provider_account_agents(
        &self,
        bindings: &[(String, String, String)],
        provider: &str,
        profile_label: &str,
        matches_profile: impl Fn(&str) -> bool,
    ) -> Result<(), DaemonError> {
        self.owned.fallback_broken_provider_account_agents(
            bindings,
            provider,
            profile_label,
            matches_profile,
        )
    }

    pub fn list_session_health_snapshots(&self) -> Vec<crate::session::RuntimeSession> {
        self.attach_session_agents(self.owned.session_store.list_sessions())
    }

    /// Active visible Rooms plus hidden Assistant threads for `PersonInbox`; internal hidden Rooms
    /// (Apps, provider launches, workflow publications, leases) stay excluded.
    pub fn list_inbox_session_snapshots(&self) -> Vec<crate::session::RuntimeSession> {
        let sessions = self
            .owned
            .session_store
            .list_non_ended_sessions_including_hidden()
            .into_iter()
            .filter(|session| !session.is_hidden() || session.assistant().is_some())
            .collect();
        self.attach_session_agents(sessions)
    }

    fn attach_session_agents(
        &self,
        sessions: Vec<crate::session::RuntimeSession>,
    ) -> Vec<crate::session::RuntimeSession> {
        sessions
            .into_iter()
            .map(|mut session| {
                let mut agents = self.owned.agent_store.get_session_agents(session.id());
                self.owned
                    .clear_focus_on_stopped_deadline_agents(session.id(), &mut agents);
                session.set_agents(agents);
                session
            })
            .collect()
    }

    /// Apply the same status as ListAgents to a read copy. The shared projection can
    /// outlive a turn and must stay independent of the caller's visibility.
    pub(crate) fn with_live_agent_activity(
        &self,
        mut session: crate::session::RuntimeSession,
    ) -> crate::session::RuntimeSession {
        session.apply_projected_agent_activity(&self.agent_activity_status_for_session(&session));
        session
    }

    pub(super) fn stored_session_for_read(
        &self,
        mut session: crate::session::RuntimeSession,
    ) -> crate::session::RuntimeSession {
        let mut agents = self.owned.agent_store.get_session_agents(session.id());
        self.owned
            .clear_focus_on_stopped_deadline_agents(session.id(), &mut agents);
        session.set_agents(agents);
        self.owned.project_session_runtime_view(&mut session);
        session
    }

    /// Stored visible Rooms with their agents and in-memory runtime view: enough for
    /// `ListSessions` without building a full snapshot (tasks, wakes, queued messages) of
    /// every Room on the read path.
    pub fn list_sessions_for_read(&self) -> Vec<crate::session::RuntimeSession> {
        self.owned
            .session_store
            .list_sessions()
            .into_iter()
            .map(|session| self.stored_session_for_read(session))
            .collect()
    }

    /// Pure in-memory session list (no SQLite reads), used as a fallback when storage is
    /// stalled or fenced so read-only queries stay responsive.
    pub fn list_sessions_in_memory(&self) -> Vec<crate::session::RuntimeSession> {
        self.owned
            .session_store
            .list_sessions()
            .into_iter()
            .map(|mut session| {
                let agents = self.owned.agent_store.get_session_agents(session.id());
                session.set_agents(agents);
                self.owned.project_session_runtime_view(&mut session);
                session
            })
            .collect()
    }

    /// Pure in-memory session lookup (no SQLite reads), used as a fallback when storage is
    /// stalled or fenced so read-only state queries stay responsive.
    pub fn session_in_memory_for_read(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let mut session = self.owned.session_store.get_session(session_id)?;
        let agents = self.owned.agent_store.get_session_agents(session.id());
        session.set_agents(agents);
        self.owned.project_session_runtime_view(&mut session);
        Ok(session)
    }

    /// Resolves one stored Room with its agents and in-memory runtime view for
    /// `ResolveSession` without building a full snapshot or republishing projections.
    pub fn resolve_session_for_read(
        &self,
        request: crate::local::ResolveSessionRequest,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let session = self
            .owned
            .session_store
            .read()
            .resolve_session_ref(&request.session_ref, request.workspace_id.as_deref())?;
        Ok(self.stored_session_for_read(session))
    }

    pub fn session_state_response(
        &self,
        request: crate::local::GetSessionStateRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // The label is read before the session, so a state is never older than its revision.
        let agent_activity_revision = self.owned.session_projection.change_sequence();
        let mut session = self.session_for_state_read(&request.session_id)?;
        let agent_activity = self.agent_activity_for_session(&session);
        session.apply_projected_agent_activity(&agent_activity);
        Ok(LocalDaemonResponse::SessionState {
            viewer_owns_room: false,
            room_workflows: crate::runtime::projection::RoomWorkflowInventory::project(
                &session,
                crate::session::DEFAULT_LOCAL_USER_ID,
            ),
            agent_activity,
            agent_activity_revision,
            jobs: self.session_jobs(session.id()),
            processes: self.session_agent_processes(&session),
            session,
        })
    }

    pub fn session_for_state_read(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.owned.session_snapshot(session_id)
    }

    pub fn session_agent_processes(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> Vec<crate::runtime::process_resources::SessionProcess> {
        self.session_processes(session.id())
            .into_iter()
            .filter(|process| process.belongs_to_session_agent(session))
            .collect()
    }

    pub fn list_agents_response(
        &self,
        request: crate::local::ListAgentsRequest,
    ) -> LocalDaemonResponse {
        let mut agents: Vec<_> = self
            .owned
            .agent_store
            .get_session_agents(&request.session_id)
            .into_iter()
            .filter(|agent| !agent.archived())
            .collect();
        if let Ok(session) = self
            .owned
            .session_snapshot_without_projection_update(&request.session_id)
        {
            let activity = self.agent_activity_status_for_session(&session);
            crate::runtime::projection::apply_runtime_activity_to_agents(&mut agents, &activity);
        }
        self.owned
            .clear_focus_on_stopped_deadline_agents(&request.session_id, &mut agents);
        LocalDaemonResponse::AgentsListed { agents }
    }
}

impl KernelRuntimeOwnedState {
    /// Agents stopped by a kernel deadline never project as `Focused` in Room or agent listings.
    pub fn clear_focus_on_stopped_deadline_agents(
        &self,
        session_id: &str,
        agents: &mut [crate::agent::AgentInstance],
    ) {
        crate::runtime::projection::clear_focus_on_stopped_deadline_agents(
            &self.durable_state_store,
            session_id,
            agents,
        );
    }
}
