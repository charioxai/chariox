use super::*;

impl KernelRuntimeOwnedState {
    pub(crate) fn spawn_agent(
        &self,
        mut request: crate::agent::CreateAgentRequest,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        request.works_for_a_guest |= self.is_started_for_a_guest(&request);
        crate::runtime::agent_account_admission::resolve_spawn_account(
            &self.config_projection.snapshot(),
            &self.provider_account_profiles,
            &mut request,
        )?;
        if let Some(parent_id) = request
            .parent_agent_id
            .as_ref()
            .map(crate::agent::AgentRef::agent_id)
        {
            if self.prompt_state_owner.is_fenced_for_deletion(parent_id) {
                return Err(DaemonError::LocalTransport {
                    operation: "agent.spawn",
                    message: format!("parent agent `{parent_id}` is being deleted"),
                });
            }
        }
        let obligation = request
            .parent_agent_id
            .as_ref()
            .filter(|_| !request.stall_recovery)
            .map(crate::agent::AgentRef::agent_id)
            .map(|id| self.register_room_dispatch_obligation(id, "delegate", None))
            .transpose()?
            .flatten();
        let mut sessions = self.session_store.write();
        if let Some(parent_id) = request
            .parent_agent_id
            .as_ref()
            .map(crate::agent::AgentRef::agent_id)
        {
            if self.prompt_state_owner.is_fenced_for_deletion(parent_id) {
                drop(sessions);
                crate::runtime::room_dispatch_registration::receipt(
                    &self.durable_state_store,
                    obligation.as_deref(),
                    false,
                    None,
                )?;
                return Err(DaemonError::LocalTransport {
                    operation: "agent.spawn",
                    message: format!("parent agent `{parent_id}` is being deleted"),
                });
            }
        }
        let created = self.agent_store.create_agent(request, &mut sessions);
        drop(sessions);
        let agent = match created {
            Ok(agent) => agent,
            Err(error) => {
                crate::runtime::room_dispatch_registration::receipt(
                    &self.durable_state_store,
                    obligation.as_deref(),
                    false,
                    None,
                )?;
                return Err(error);
            }
        };
        self.durable_state_store
            .append_event(
                "agent.created",
                Some(agent.id().to_string()),
                serde_json::json!({
                    "agent": &agent,
                }),
            )
            .map_err(|error| {
                crate::runtime::room_dispatch_registration::dispatch_error(
                    obligation.as_deref(),
                    Some(true),
                    Some(agent.id()),
                    error,
                )
            })?;
        crate::runtime::room_dispatch_registration::spawn_receipt(
            &self.durable_state_store,
            obligation.as_deref(),
            &agent,
        )?;
        if agent.parent_agent_id().is_some() {
            crate::transport::mcp_server::catalog_changed();
        }
        Ok(agent)
    }

    pub(super) fn spawn_agents(
        &self,
        mut requests: Vec<crate::agent::CreateAgentRequest>,
    ) -> Result<Vec<crate::agent::AgentInstance>, DaemonError> {
        for request in &mut requests {
            request.works_for_a_guest |= self.is_started_for_a_guest(request);
            crate::runtime::agent_account_admission::resolve_spawn_account(
                &self.config_projection.snapshot(),
                &self.provider_account_profiles,
                request,
            )?;
        }
        if let Some(parent_id) = requests.iter().find_map(|request| {
            request
                .parent_agent_id
                .as_ref()
                .map(crate::agent::AgentRef::agent_id)
                .filter(|parent_id| self.prompt_state_owner.is_fenced_for_deletion(parent_id))
        }) {
            return Err(DaemonError::LocalTransport {
                operation: "agent.spawn",
                message: format!("parent agent `{parent_id}` is being deleted"),
            });
        }
        let mut obligations = Vec::with_capacity(requests.len());
        for request in &requests {
            let registered = request
                .parent_agent_id
                .as_ref()
                .map(crate::agent::AgentRef::agent_id)
                .map(|id| self.register_room_dispatch_obligation(id, "delegate", None))
                .transpose()
                .map(Option::flatten);
            match registered {
                Ok(id) => obligations.push(id),
                Err(error) => {
                    self.reject_agent_creation_obligations(&obligations)?;
                    return Err(error);
                }
            }
        }
        let mut sessions = self.session_store.write();
        if let Some(parent_id) = requests.iter().find_map(|request| {
            request
                .parent_agent_id
                .as_ref()
                .map(crate::agent::AgentRef::agent_id)
                .filter(|parent_id| self.prompt_state_owner.is_fenced_for_deletion(parent_id))
        }) {
            let parent_id = parent_id.to_string();
            drop(sessions);
            self.reject_agent_creation_obligations(&obligations)?;
            return Err(DaemonError::LocalTransport {
                operation: "agent.spawn",
                message: format!("parent agent `{parent_id}` is being deleted"),
            });
        }
        let created = self.agent_store.create_agents(requests, &mut sessions);
        drop(sessions);
        let agents = match created {
            Ok(agents) => agents,
            Err(error) => {
                self.reject_agent_creation_obligations(&obligations)?;
                return Err(error);
            }
        };
        if let Some(first_agent) = agents.first() {
            self.durable_state_store
                .append_event(
                    "agents.created",
                    Some(first_agent.session_id().to_string()),
                    serde_json::json!({
                        "session_id": first_agent.session_id(),
                        "agents": &agents,
                    }),
                )
                .map_err(|error| {
                    crate::runtime::room_dispatch_registration::dispatch_error(
                        obligations.iter().flatten().next().map(String::as_str),
                        Some(true),
                        Some(&agents.iter().map(|a| a.id()).collect::<Vec<_>>().join(",")),
                        error,
                    )
                })?;
        }
        let mut first_error = None;
        for (agent, obligation) in agents.iter().zip(obligations.iter()) {
            if let Err(error) = crate::runtime::room_dispatch_registration::spawn_receipt(
                &self.durable_state_store,
                obligation.as_deref(),
                agent,
            ) {
                first_error.get_or_insert(error);
            }
        }
        if let Some(error) = first_error {
            return Err(DaemonError::LocalTransport {
                operation: "room_dispatch_receipt",
                message: format!(
                    "accepted agent batch {:?}; {error}",
                    agents.iter().map(|a| a.id()).collect::<Vec<_>>()
                ),
            });
        }
        if agents.iter().any(|agent| agent.parent_agent_id().is_some()) {
            crate::transport::mcp_server::catalog_changed();
        }
        Ok(agents)
    }

    fn reject_agent_creation_obligations(
        &self,
        obligations: &[Option<String>],
    ) -> Result<(), DaemonError> {
        let mut first_error = None;
        for id in obligations {
            if let Err(error) = crate::runtime::room_dispatch_registration::receipt(
                &self.durable_state_store,
                id.as_deref(),
                false,
                None,
            ) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(super) fn ensure_agent_owner(
        &self,
        agent_id: &str,
        user_id: &str,
        operation: &'static str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if self.acts_for_owner(agent.session_id(), user_id, agent.owner_user_id()) {
            Ok(agent)
        } else {
            Err(agent_owner_denied(&agent, user_id, operation))
        }
    }

    /// The room's trace rule for the agent: who may view its trace may read what it does.
    pub(super) fn ensure_agent_trace_access(
        &self,
        agent_id: &str,
        user_id: &str,
        operation: &'static str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        let session = self.session_store.get_session(agent.session_id())?;
        if self.can_view_agent_trace_owned_by(&session, user_id, agent.owner_user_id()) {
            Ok(agent)
        } else {
            Err(agent_owner_denied(&agent, user_id, operation))
        }
    }

    pub(super) fn ensure_agent_prompt_access(
        &self,
        agent_id: &str,
        user_id: &str,
        operation: &'static str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        let session = self.session_store.get_session(agent.session_id())?;
        if agent.archived() {
            return Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "Unarchive this agent before sending it work.".into(),
            });
        }

        if self.can_prompt_agent_owned_by(&session, user_id, agent.owner_user_id()) {
            Ok(agent)
        } else {
            Err(DaemonError::OwnershipAccessDenied {
                user_id: user_id.to_string(),
                owner_user_id: agent.owner_user_id().to_string(),
                resource: format!("agent `{agent_id}`"),
                operation,
            })
        }
    }

    pub(super) fn ensure_agent_ref_owner(
        &self,
        agent_ref: &str,
        user_id: &str,
        operation: &'static str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self
            .agent_store
            .get_agent(agent_ref)
            .or_else(|_| self.agent_store.get_agent_by_ref(agent_ref))?;
        if self.acts_for_owner(agent.session_id(), user_id, agent.owner_user_id()) {
            Ok(agent)
        } else {
            Err(DaemonError::OwnershipAccessDenied {
                user_id: user_id.to_string(),
                owner_user_id: agent.owner_user_id().to_string(),
                resource: format!("agent `{agent_ref}`"),
                operation,
            })
        }
    }

    pub(super) fn terminate_idle_provider_runs_for_agent_before_remote_move(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Vec<String>, DaemonError> {
        if agent.session_id() != session_id {
            return Err(DaemonError::LocalTransport {
                operation: "move agent to remote",
                message: format!(
                    "agent `{}` does not belong to session `{session_id}`",
                    agent.id()
                ),
            });
        }

        let provider_runs = self
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == session_id
                    && run.agent_instance_id() == Some(agent.id())
                    && run.state() != crate::provider::ProviderRunState::Ended
            })
            .collect::<Vec<_>>();

        let mut terminated_run_ids = Vec::with_capacity(provider_runs.len());
        for provider_run in provider_runs {
            if self.provider_run_has_active_prompt(session_id, &provider_run)? {
                return Err(DaemonError::LocalTransport {
                    operation: "move agent to remote",
                    message: format!(
                        "agent `{}` has an active provider prompt; wait for the turn to finish before moving it",
                        agent.id()
                    ),
                });
            }

            let outcome = self
                .provider_store
                .terminate_run_provider_only(session_id, provider_run.id())?;
            self.clear_active_provider_run_session_pointer(session_id, outcome.run().id())?;
            let ended_run = outcome.into_run();
            self.end_background_provider_tools_of_ended_run(&ended_run);
            terminated_run_ids.push(ended_run.id().to_string());
            self.provider_run_projection.update(ended_run.clone());
            self.clear_prompt_activity(ended_run.id());
        }

        Ok(terminated_run_ids)
    }

    pub(super) fn retire_agent_move_provider_projection(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
    ) -> Result<Option<String>, DaemonError> {
        if agent.session_id() != session_id {
            return Err(DaemonError::LocalTransport {
                operation: "move agent to local",
                message: format!(
                    "agent `{}` does not belong to session `{session_id}`",
                    agent.id()
                ),
            });
        }
        let Some(remote_execution) = agent.remote_execution() else {
            return Err(DaemonError::LocalTransport {
                operation: "move agent to local",
                message: format!("agent `{}` is already local", agent.id()),
            });
        };

        let projected_run_id = remote_execution
            .active_worker_provider_run_id
            .as_deref()
            .map(|worker_run_id| {
                crate::provider::projected_leased_provider_run_id(
                    &remote_execution.leased_agent_id,
                    worker_run_id,
                )
            });
        let projected_run = projected_run_id
            .as_deref()
            .and_then(|run_id| self.provider_run_projection.get(run_id))
            .or_else(|| {
                self.provider_run_projection
                    .get_for_agent(session_id, agent.id())
            });

        if let Some(projected_run) = projected_run {
            if self.provider_run_has_active_prompt(session_id, &projected_run)? {
                return Err(DaemonError::LocalTransport {
                    operation: "move agent to local",
                    message: format!(
                        "agent `{}` has an active provider prompt; wait for the turn to finish before moving it",
                        agent.id()
                    ),
                });
            }
            let run_id = projected_run.id().to_string();
            if projected_run.state() != crate::provider::ProviderRunState::Ended {
                self.end_projected_provider_run(session_id, projected_run)?;
            }
            Ok(Some(run_id))
        } else {
            Ok(None)
        }
    }

    pub(super) fn ensure_agent_extension_authority(
        &self,
        agent_ref: &str,
        user_id: &str,
        operation: &'static str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self
            .agent_store
            .get_agent(agent_ref)
            .or_else(|_| self.agent_store.get_agent_by_ref(agent_ref))?;
        if agent.remote_execution().is_some() {
            let session = self.session_store.get_session(agent.session_id())?;
            if self.acts_for_owner(session.id(), user_id, session.owner_user_id()) {
                return Ok(agent);
            }
            return Err(DaemonError::OwnershipAccessDenied {
                user_id: user_id.to_string(),
                owner_user_id: session.owner_user_id().to_string(),
                resource: format!("home extensions for remote-backed agent `{agent_ref}`"),
                operation,
            });
        }
        if self.acts_for_owner(agent.session_id(), user_id, agent.owner_user_id()) {
            Ok(agent)
        } else {
            Err(DaemonError::OwnershipAccessDenied {
                user_id: user_id.to_string(),
                owner_user_id: agent.owner_user_id().to_string(),
                resource: format!("agent `{agent_ref}`"),
                operation,
            })
        }
    }

    pub(super) fn destroy_agent(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.ensure_agent_owner(agent_id, caller_user_id, "destroy agent")?;
        self.kernel_browser_host.revoke_agent(agent.id());
        let session_id = agent.session_id().to_string();
        self.withdraw_removed_agent_cards(&session_id, agent_id)?;
        self.cancel_owned_agent_wakes(&session_id, Some(agent_id));
        self.announce_agent_gone(
            &session_id,
            agent_id,
            super::agent_gone_announcement::AgentGone::Removed,
        );
        let provider_run_ids = self
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == session_id && run.agent_instance_id() == Some(agent_id)
            })
            .map(|run| run.id().to_string())
            .collect::<Vec<_>>();
        for provider_run_id in provider_run_ids {
            let ended = self
                .provider_store
                .terminate_run_provider_only(&session_id, &provider_run_id)?
                .into_run();
            self.end_background_provider_tools_of_ended_run(&ended);
            if self
                .session_store
                .get_session(&session_id)?
                .active_provider_run_id()
                == Some(ended.id())
            {
                self.session_store
                    .set_active_provider_run(&session_id, None)?;
            }
            self.provider_run_projection.update(ended);
        }
        // Worker cleanup has already acknowledged destruction. Leased runs are
        // home projections, absent from provider_store: retain their ended state
        // for readers and clear routing before another agent's cleanup uses it.
        if agent.remote_execution().is_some() {
            for run in self.provider_run_projection.list_for_session(&session_id) {
                if run.agent_instance_id() == Some(agent_id) {
                    self.end_projected_provider_run(&session_id, run)?;
                }
            }
        }
        self.withdraw_agent_interactions(&session_id, Some(agent_id))?;
        self.clear_agent_prompt_runtime_state(&session_id, agent_id);
        self.prompt_state_owner.remove_agent(&session_id, agent_id);
        // The owner holds nothing for the agent any more: its Room and stored state are emptied.
        let activity_mutation = self.begin_managed_activity_mutation();
        let writes = self.prompt_state_owner.lock_prompt_state_writes();
        let (session, finished) = self.commit_prompt_state_copy(
            &writes,
            &session_id,
            agent_id,
            None,
            std::collections::VecDeque::new(),
        )?;
        drop(writes);
        self.finish_prompt_owner_agent_state_commit(
            &session,
            agent_id,
            finished,
            activity_mutation,
            true,
        )?;
        let mut sessions = self.session_store.write();
        let destroyed = self.agent_store.destroy_agent(agent_id, &mut sessions)?;
        drop(sessions);
        // Keep the deletion fence active until the agent is permanently removed
        // from agent_store so no prompt, message, move, or child spawn can sneak
        // in between prompt-state teardown and store removal.
        self.prompt_state_owner.unfence_for_deletion([agent_id]);
        let _ = self.retract_stale_task_owner_interactions(&session_id);
        self.forget_leased_computer_grant(agent_id);
        self.external_provider_sessions
            .detach_agent(&session_id, agent_id);
        self.attached_provider_transcript_cursors
            .detach_agent(&session_id, agent_id);
        Ok(destroyed)
    }

    pub(super) fn focus_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let mut sessions = self.session_store.write();
        // The session store is write-locked here: the owner rule is applied with the room owner
        // already read, never through the lookup that takes the store's read lock.
        let session = sessions.get_session(session_id)?;
        if !self.is_room_member(&session, caller_user_id) {
            return Err(DaemonError::SessionAccessDenied {
                session_id: session_id.to_string(),
                user_id: caller_user_id.to_string(),
            });
        }
        let Some(agent) = self
            .agent_store
            .get_agent(agent_id)
            .ok()
            .filter(|agent| agent.session_id() == session_id && !agent.archived())
        else {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        };
        if !self.acts_for_owner_in(
            session.owner_user_id(),
            caller_user_id,
            agent.owner_user_id(),
        ) {
            return Err(agent_owner_denied(&agent, caller_user_id, "focus agent"));
        }
        let mut agent = self
            .agent_store
            .focus_agent(session_id, agent_id, &mut sessions)?;
        let mut session = sessions.get_session(session_id)?;
        if session.acknowledge_agent_output_seen(caller_user_id, agent_id) {
            sessions.restore_session(session);
        }
        drop(sessions);
        self.clear_focus_if_stopped_deadline(session_id, &mut agent);
        if !self.should_defer_provider_run_sync_for_focus_change(session_id, agent_id)? {
            self.sync_active_provider_run_for_agent(session_id, agent_id)?;
        }
        Ok(agent)
    }

    pub(super) fn cycle_agent_focus(
        &self,
        session_id: &str,
        caller_user_id: &str,
    ) -> Result<Option<crate::agent::AgentInstance>, DaemonError> {
        let own_agents = self
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .filter(|agent| {
                !agent.archived()
                    && self.acts_for_owner(session_id, caller_user_id, agent.owner_user_id())
            })
            .collect::<Vec<_>>();
        if own_agents.is_empty() {
            return Ok(None);
        }
        // Canonical focus belongs to the session, so an ended-deadline agent whose state was
        // cleared from Focused still advances to the next agent rather than sticking on index 0.
        let current_focused = self
            .session_store
            .get_session(session_id)?
            .focused_agent_id()
            .map(str::to_string);
        let next_agent_id = current_focused
            .as_deref()
            .and_then(|current_id| own_agents.iter().position(|agent| agent.id() == current_id))
            .map(|current_index| {
                own_agents[(current_index + 1) % own_agents.len()]
                    .id()
                    .to_string()
            })
            .unwrap_or_else(|| own_agents[0].id().to_string());
        let mut sessions = self.session_store.write();
        let mut agent = self
            .agent_store
            .focus_agent(session_id, &next_agent_id, &mut sessions)
            .map(Some)?;
        drop(sessions);
        if let Some(focused) = agent.as_mut() {
            self.clear_focus_if_stopped_deadline(session_id, focused);
            if !self.should_defer_provider_run_sync_for_focus_change(session_id, focused.id())? {
                self.sync_active_provider_run_for_agent(session_id, focused.id())?;
            }
        }
        Ok(agent)
    }

    fn clear_focus_if_stopped_deadline(
        &self,
        session_id: &str,
        agent: &mut crate::agent::AgentInstance,
    ) {
        if agent.state() != crate::agent::AgentState::Focused {
            return;
        }
        let is_stopped = self
            .durable_state_store
            .stopped_deadline_agents(session_id)
            .is_ok_and(|stopped| stopped.iter().any(|id| id == agent.id()));
        if is_stopped {
            let _ = self
                .agent_store
                .set_agent_state(agent.id(), crate::agent::AgentState::Idle);
            agent.set_state(crate::agent::AgentState::Idle);
        }
    }
}

#[cfg(test)]
impl KernelRuntimeState {
    pub(crate) fn archive_agent_for_test(&self, agent_id: &str) -> Result<(), DaemonError> {
        let mut sessions = self.owned.session_store.write();
        self.owned
            .agent_store
            .archive_agent(agent_id, true, &mut sessions)?;
        Ok(())
    }
}

fn agent_owner_denied(
    agent: &crate::agent::AgentInstance,
    user_id: &str,
    operation: &'static str,
) -> DaemonError {
    DaemonError::OwnershipAccessDenied {
        user_id: user_id.to_string(),
        owner_user_id: agent.owner_user_id().to_string(),
        resource: format!("agent `{}`", agent.id()),
        operation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // MP-08 / MP-09 / MP-10 / MP-11: membership must hide agent ownership/existence.
    #[tokio::test]
    async fn focus_agent_rejects_non_member_before_resolving_agent() {
        let worktree = crate::test_support::TestWorktree::new("focus-membership");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let target = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(
                session.id(),
                "dev-stub",
            ))
            .unwrap();
        let focused_agent_id = app
            .sessions()
            .get_session(session.id())
            .unwrap()
            .focused_agent_id()
            .map(str::to_owned);
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            1,
        )
        .runtime_state();

        for agent_id in [target.id(), "nonexistent-agent"] {
            let error = runtime
                .focus_agent(session.id(), agent_id, "non-member")
                .await
                .expect_err("Room membership must be checked before the agent");
            assert!(
                matches!(
                    error,
                    DaemonError::SessionAccessDenied { session_id, user_id }
                        if session_id == session.id() && user_id == "non-member"
                ),
                "non-members must receive only the Room membership refusal"
            );
            assert_eq!(
                runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .unwrap()
                    .focused_agent_id(),
                focused_agent_id.as_deref(),
                "rejected focus must leave Room focus unchanged"
            );
            assert_eq!(
                runtime.owned.agent_store.get_agent(target.id()).unwrap(),
                target
            );
        }
    }

    #[tokio::test]
    async fn focus_agent_rejects_agent_outside_room_before_resolving_owner() {
        let worktree = crate::test_support::TestWorktree::new("focus-room-member");
        let other_worktree = crate::test_support::TestWorktree::new("focus-foreign-room");
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request().with_owner_user_id("room-member"))
            .unwrap();
        let (other_session, target) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                other_worktree
                    .session_request()
                    .with_owner_user_id("other-owner"),
            )
            .unwrap();
        assert_eq!(target.owner_user_id(), "other-owner");
        assert_ne!(target.session_id(), session.id());
        let archived = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_owner_user_id("other-owner"),
            )
            .unwrap();
        let archived = app
            .agents()
            .archive_agent(archived.id(), true, &mut app.sessions_mut())
            .unwrap();
        let initial_session = app.sessions().get_session(session.id()).unwrap();
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            1,
        )
        .runtime_state();

        for agent_id in [target.id(), "nonexistent-agent", archived.id()] {
            let error = runtime
                .focus_agent(session.id(), agent_id, "room-member")
                .await
                .expect_err("active agent Room membership must be checked before ownership");
            assert!(
                matches!(
                    error,
                    DaemonError::AgentNotInSession { session_id, agent_id: rejected_id }
                        if session_id == session.id() && rejected_id == agent_id
                ),
                "foreign, missing and archived agents must receive only AgentNotInSession"
            );
            assert_eq!(
                runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .unwrap(),
                initial_session,
                "rejected focus must leave the requested Room unchanged"
            );
            assert_eq!(
                runtime
                    .owned
                    .session_store
                    .get_session(other_session.id())
                    .unwrap(),
                other_session,
                "rejected focus must leave the foreign Room unchanged"
            );
            assert_eq!(
                runtime.owned.agent_store.get_agent(target.id()).unwrap(),
                target
            );
            assert_eq!(
                runtime.owned.agent_store.get_agent(archived.id()).unwrap(),
                archived
            );
        }
    }
}
