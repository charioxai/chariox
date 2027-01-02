// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Session, attachment, and agent lifecycle mutations for owned runtime state.
//!
//! This module owns local state transitions that do not need provider I/O: session creation,
//! focus, attachment bookkeeping, cleanup, and projection-facing state changes.

use super::*;

pub enum ProviderTerminalResizeTarget {
    None,
    Local {
        provider_run_id: String,
    },
    Remote {
        remote_execution: crate::agent::RemoteAgentBinding,
        worker_provider_run_id: String,
    },
}

impl KernelRuntimeOwnedState {
    pub fn session_end_snapshot(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let mut session = self.session_snapshot_without_projection_update(session_id)?;
        let from = session.status();
        if !session.transition_to(crate::session::SessionStatus::Ended) {
            return Err(DaemonError::InvalidSessionTransition {
                session_id: session_id.to_string(),
                from,
                to: crate::session::SessionStatus::Ended,
            });
        }
        session.touch();
        Ok(session)
    }

    pub fn project_removed_by_session_delete(
        &self,
        session_id: &str,
    ) -> Result<Option<crate::session::RuntimeProject>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let project_id = session.project_id();
        if session.project().is_hidden_scope()
            || self
                .session_store
                .sessions_in_project(project_id)?
                .into_iter()
                .any(|candidate| candidate.id() != session_id && !candidate.is_hidden())
        {
            return Ok(None);
        }
        Ok(self.session_store.get_project(project_id).ok())
    }

    pub fn session_snapshot(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.durable_state_store.require_writer_healthy()?;
        let projection_sequence = self.session_projection.change_sequence();
        // The snapshot is already projected; publishing it must not project it again.
        let session = self.build_session_snapshot(session_id)?;
        self.publish_projected_session(&session);
        if self.session_projection.change_sequence() != projection_sequence {
            self.runtime_projection_changes.record_change();
        }
        Ok(session)
    }

    pub fn session_snapshot_without_projection_update(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.durable_state_store.require_writer_healthy()?;
        self.build_session_snapshot(session_id)
    }

    pub fn build_session_snapshot(
        &self,
        session_id: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        call_counts::SNAPSHOT_BUILDS.with(|count| count.set(count.get() + 1));
        let mut session = self.session_store.get_session(session_id)?;
        let mut agents = self.agent_store.get_session_agents(session_id);
        self.clear_focus_on_stopped_deadline_agents(session_id, &mut agents);
        session.set_agents(agents);
        let tasks = self.durable_state_store.visible_agent_tasks(
            session_id,
            super::agent_task_projection::VISIBLE_FINISHED_TASKS,
        )?;
        let tasks_read = self.durable_state_store.last_read_order();
        session.set_agent_tasks(
            tasks
                .into_iter()
                .map(|mut task| {
                    if let Some(wait) = self.task_usage_wait(&task) {
                        task.state = crate::durable_state::agent_lifecycle::ExecutionState::Waiting;
                        task.reason = wait;
                        task.owner_action = None;
                        task.unblock = None;
                    }
                    task.reason = crate::terminal::public_task_failure_reason(&task.reason);
                    // A blocked task a command settles says what unblocks it and the command.
                    if task.owner_action.is_none()
                        && self.blocked_task_is_open(&task).unwrap_or(false)
                    {
                        if let Ok(agent) = self.agent_store.get_agent(&task.agent_id) {
                            task.unblock = Some(self.task_unblock(&agent, &task));
                        }
                    }
                    task
                })
                .collect(),
        );
        let sub_agents = self.agent_store.get_session_sub_agents(session_id);
        let waiting_on_children = if sub_agents.is_empty() {
            BTreeSet::new()
        } else {
            let yielded = crate::runtime::projection::YieldedSources::for_running_child_waits(
                session_id,
                session.agent_tasks(),
                super::agent_task_projection::VISIBLE_FINISHED_TASKS,
                &sub_agents,
                |child_room| {
                    self.session_projection
                        .get_shared(child_room)
                        .map(|projected| projected.agent_tasks().to_vec())
                        .unwrap_or_else(|| {
                            self.durable_state_store
                                .agent_unfinished_tasks(child_room, None)
                                .unwrap_or_default()
                        })
                },
                || {
                    self.durable_state_store
                        .agent_tasks_with_cancelled_or_left_delegates(session_id)
                        .unwrap_or_default()
                },
            );
            crate::runtime::projection::parents_with_running_child_waits(&yielded)
        };
        session.set_agents_waiting_on_children(waiting_on_children);
        session.set_queued_agent_messages(self.queued_agent_messages_of(session_id)?);
        let messages_read = self.durable_state_store.last_read_order();
        // Person-card wakes (`owner_wait` / `interaction`) whose card is active in this Room are
        // already rendered by `active_interactions`; omit them from client-facing `agent_wakes` so
        // clients (such as Cloud's `agentBanners`) do not duplicate them as a "Waiting" row below
        // the card while keeping the durable wake row intact for lifecycle/cancellation.
        let wakes = self.durable_state_store.agent_visible_wakes(
            session_id,
            None,
            crate::session::unix_epoch_ms(),
        )?;
        let wakes_read = self.durable_state_store.last_read_order();
        let visible_wakes = wakes
            .into_iter()
            .filter(|wake| !crate::runtime::pane_feed_stripes::wake_has_active_card(&session, wake))
            .collect();
        session.set_agent_wakes(visible_wakes);
        session.set_agent_work_read_orders(tasks_read, messages_read, wakes_read);
        self.project_session_runtime_view(&mut session);
        Ok(session)
    }

    pub fn project_session_runtime_view(&self, session: &mut crate::session::RuntimeSession) {
        #[cfg(any(test, feature = "test-support"))]
        call_counts::RUNTIME_VIEW_PROJECTIONS.with(|count| count.set(count.get() + 1));
        session.project_room_interactions();
        // MP-08/MP-10/MP-11: every ordinary refresh carries current window state.
        session.set_sudo_windows(self.sudo_windows_for_session(session.id()));
        session.set_room_setup(self.room_setup.state(session.id()));
        self.prompt_state_owner.project_into_session(session);
        let prompt_session = session.clone();
        let active_prompt_agent_id = self.prompt_state_owner.active_prompt_agent_id(session);
        let projected_run_id = crate::runtime::projection::projected_active_provider_run_id(
            session,
            |provider_run_id| {
                self.provider_store
                    .try_get_run_for_projection(provider_run_id)
                    .or_else(|| self.provider_run_projection.get(provider_run_id))
            },
            |agent_id| {
                self.provider_store
                    .try_get_agent_run_for_projection(session.id(), agent_id)
                    .or_else(|| {
                        self.provider_run_projection
                            .get_for_agent(session.id(), agent_id)
                    })
            },
            |agent_id| {
                self.prompt_state_owner
                    .active_prompt_for_agent_snapshot(&prompt_session, agent_id)
                    .is_some()
            },
            active_prompt_agent_id,
        );
        session.set_active_provider_run(projected_run_id);
    }

    pub fn update_session_projection(
        &self,
        mut session: crate::session::RuntimeSession,
    ) -> crate::session::RuntimeSession {
        if self.durable_state_store.require_writer_healthy().is_err() {
            return session;
        }
        // The stored Room does not keep its agent list current; readers resolve a prompt's agent
        // from the published Room. An ended Room has already cleared `agent_store`, so keep its
        // final agent list for slice detachment and agent-lane cleanup.
        if session.status() != crate::session::SessionStatus::Ended {
            // A layout re-application or restart replay can restore Focused for an agent whose
            // deadline stopped it; the published Room must show it as stopped, like snapshots do.
            let mut agents = self.agent_store.get_session_agents(session.id());
            self.clear_focus_on_stopped_deadline_agents(session.id(), &mut agents);
            session.set_agents(agents);
        }
        self.project_session_runtime_view(&mut session);
        self.publish_projected_session(&session);
        session
    }

    pub fn publish_projected_session(&self, session: &crate::session::RuntimeSession) {
        let changed = crate::runtime::projection::publish_session_runtime_projection(
            &self.session_projection,
            &self.agent_runtime_projection,
            session,
        );
        if changed {
            self.publish_outside_run_states(Some(session.id()));
        }
    }

    pub fn publish_session_after_durable_mutation(
        &self,
        session: crate::session::RuntimeSession,
    ) -> crate::session::RuntimeSession {
        // Callers must durably append the authoritative session mutation first. Activity is
        // persisted before either projection signal can expose the new in-memory state.
        self.record_managed_activity_transition();
        let projection_sequence = self.session_projection.change_sequence();
        let session = self.update_session_projection(session);
        if self.session_projection.change_sequence() != projection_sequence {
            self.runtime_projection_changes.record_change();
        }
        session
    }

    pub fn remove_session_projection_after_durable_mutation(&self, session_id: &str) {
        // Deletion follows the same durable mutation -> activity -> projection boundary.
        self.record_managed_activity_transition();
        let projection_sequence = self.session_projection.change_sequence();
        self.session_projection.remove(session_id);
        if self.session_projection.change_sequence() != projection_sequence {
            self.runtime_projection_changes.record_change();
        }
    }

    pub fn create_session_response(
        &self,
        request: crate::session::CreateSessionRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create session started",
            serde_json::json!({
                "workspace_id": request.workspace_id,
                "worktree_id": request.worktree_id,
                "has_alias": request.alias.as_ref().is_some_and(|alias| !alias.trim().is_empty()),
                "has_agent_defaults": request.agent_defaults.is_some(),
            }),
        );
        let setup = request.setup.clone();
        let no_default_agent = request.no_default_agent;
        let mut session =
            SessionStateOwner::new(self.session_store.clone()).create_session(request)?;
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create session record stored",
            serde_json::json!({
                "session_id": session.id(),
                "workspace_id": session.workspace_id(),
                "worktree_id": session.worktree_id(),
                "no_default_agent": no_default_agent,
            }),
        );
        let agent = if no_default_agent {
            None
        } else {
            let agent_request =
                agent_request_from_session_defaults(&session, Some(session.owner_user_id()))
                    .with_worktree(session.worktree_id());
            let session_snapshot = self.session_store.get_session(session.id())?;
            let agent = self
                .agent_store
                .create_agent_for_session(agent_request, &session_snapshot)?;
            crate::logging::info_with_fields(
                "daemon.kernel_session",
                "create session default agent stored",
                serde_json::json!({
                    "session_id": session.id(),
                    "agent_id": agent.id(),
                }),
            );
            self.grant_project_registrations(session_snapshot.project_id(), agent.id());
            self.session_store
                .write()
                .set_focused_agent(session.id(), Some(agent.id().to_string()))?;
            Some(agent)
        };
        session = self.session_store.get_session(session.id())?;
        let agents = self.agent_store.get_session_agents(session.id());
        session.set_agents(agents);
        // Registered before the first projection: no client sees the Room, or can prompt it,
        // without its setup.
        if let (Some(setup), Some(agent)) = (&setup, &agent) {
            self.room_setup.begin(session.id(), agent.id(), setup)?;
        }
        self.project_session_runtime_view(&mut session);
        crate::logging::info_with_fields(
            "daemon.kernel_session",
            "create session prepared",
            serde_json::json!({
                "session_id": session.id(),
                "agent_count": session.agents().len(),
            }),
        );
        Ok(LocalDaemonResponse::SessionCreated {
            session,
            agent,
            event_subscription_error: None,
        })
    }

    pub fn update_session_config(
        &self,
        session_id: &str,
        attachment_id: &str,
        values: std::collections::BTreeMap<String, String>,
        requires_idle: bool,
    ) -> Result<crate::session::SessionConfigState, DaemonError> {
        self.ensure_attachment_in_session(session_id, attachment_id)?;
        let session = self.session_store.get_session(session_id)?;
        let mut next_session = session.clone();
        next_session.apply_config_changes(values.clone(), attachment_id);
        // Defaults can revoke rules held by a provider process. Reject the whole
        // change before committing if applying it would interrupt active work.
        let affects_active_agent =
            self.agent_store
                .get_session_agents(session_id)
                .iter()
                .any(|agent| {
                    crate::session::effective_agent_execution_config(&session, Some(agent))
                        != crate::session::effective_agent_execution_config(
                            &next_session,
                            Some(agent),
                        )
                        && self
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, agent.id())
                            .is_some()
                });
        if affects_active_agent
            || (requires_idle && self.prompt_state_owner.has_any_active_prompt(&session))
        {
            return Err(DaemonError::ConfigChangeRejectedWhilePromptRunning {
                session_id: session_id.to_string(),
            });
        }
        let (_session, config) = SessionStateOwner::new(self.session_store.clone()).update_config(
            session_id,
            attachment_id,
            values,
            false,
        )?;
        self.runtime_projection_changes.record_change();
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id)
            .into_iter()
            .filter(|id| id != attachment_id)
            .collect::<Vec<_>>();
        if !recipient_attachment_ids.is_empty() {
            let active_provider_run_id = self
                .session_store
                .get_session(session_id)?
                .active_provider_run_id()
                .map(str::to_string);
            self.record_internal_notice(
                session_id,
                active_provider_run_id.as_deref(),
                recipient_attachment_ids,
                format!(
                    "Attachment `{attachment_id}` updated configuration for session `{session_id}`."
                ),
            );
        }
        Ok(config)
    }

    pub fn alias_session(
        &self,
        session_id: &str,
        alias: String,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.durable_state_store.require_writer_healthy()?;
        self.session_store.change_room(
            &self.durable_state_store,
            session_id,
            "alias_session",
            |sessions| sessions.assign_session_alias(session_id, alias),
        )?;
        self.session_snapshot(session_id)
    }

    pub fn resize_terminal(
        &self,
        session_id: &str,
        requested_provider_run_id: Option<&str>,
    ) -> Result<ProviderTerminalResizeTarget, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let provider_run_id = requested_provider_run_id
            .map(str::to_string)
            .or_else(|| session.active_provider_run_id().map(str::to_string))
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: session_id.to_string(),
            })?;

        let _ = self
            .reconcile_provider_run_liveness_provider_phase(session_id, &provider_run_id, None)
            .or_else(|error| {
                if matches!(error, DaemonError::ProviderRunNotFound { .. })
                    && self
                        .provider_run_projection
                        .get(&provider_run_id)
                        .is_some_and(|run| run.session_id() == session_id)
                {
                    Ok(None)
                } else {
                    Err(error)
                }
            })?;
        let provider_run = match self.ensure_provider_run_in_session(session_id, &provider_run_id) {
            Ok(run) => run,
            Err(DaemonError::ProviderRunNotFound { .. }) => {
                let Some(projected) = self.provider_run_projection.get(&provider_run_id) else {
                    return Err(DaemonError::ProviderRunNotFound { provider_run_id });
                };
                if projected.session_id() != session_id {
                    return Err(DaemonError::ProviderRunNotInSession {
                        session_id: session_id.to_string(),
                        provider_run_id,
                    });
                }
                if projected.state() == crate::provider::ProviderRunState::Ended {
                    return Err(DaemonError::InvalidProviderRunState {
                        provider_run_id,
                        state: projected.state(),
                        operation: "resize terminal",
                    });
                }
                if projected.endpoint_mode() == crate::provider::AgentEndpointMode::External {
                    return Ok(ProviderTerminalResizeTarget::None);
                }
                let agent_id =
                    projected
                        .agent_instance_id()
                        .ok_or_else(|| DaemonError::LocalTransport {
                            operation: "resize terminal",
                            message: format!(
                                "projected provider run `{provider_run_id}` has no agent binding"
                            ),
                        })?;
                let agent = self.agent_store.get_agent(agent_id)?;
                let remote_execution = agent.remote_execution().cloned().ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation: "resize terminal",
                        message: format!(
                            "projected provider run `{provider_run_id}` is not bound to a remote worker"
                        ),
                    }
                })?;
                let worker_provider_run_id = remote_execution
                    .active_worker_provider_run_id
                    .clone()
                    .or_else(|| {
                        crate::provider::worker_provider_run_id_from_projected_leased_id(
                            &remote_execution.leased_agent_id,
                            &provider_run_id,
                        )
                    })
                    .unwrap_or(provider_run_id);
                return Ok(ProviderTerminalResizeTarget::Remote {
                    remote_execution,
                    worker_provider_run_id,
                });
            }
            Err(error) => return Err(error),
        };
        if provider_run.state() == crate::provider::ProviderRunState::Ended {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id,
                state: provider_run.state(),
                operation: "resize terminal",
            });
        }
        if provider_run.endpoint_mode() == crate::provider::AgentEndpointMode::External {
            return Ok(ProviderTerminalResizeTarget::None);
        }
        Ok(ProviderTerminalResizeTarget::Local {
            provider_run_id: provider_run.id().to_string(),
        })
    }

    pub fn end_session(
        &self,
        session_id: &str,
    ) -> Result<(crate::session::RuntimeSession, Vec<String>), DaemonError> {
        let (ended, terminated_run_ids, cleanup_error) =
            self.end_session_completing_cleanup(session_id)?;
        if let Some(error) = cleanup_error {
            return Err(error);
        }
        Ok((ended, terminated_run_ids))
    }

    /// Ends a Room whose durable end/delete has already committed: non-fatal
    /// pre-teardown errors (download cleanup, interaction withdrawal) are noted
    /// and returned after all runs, agents and runtime state are torn down.
    pub fn end_session_completing_cleanup(
        &self,
        session_id: &str,
    ) -> Result<
        (
            crate::session::RuntimeSession,
            Vec<String>,
            Option<DaemonError>,
        ),
        DaemonError,
    > {
        let session = self.session_store.get_session(session_id)?;
        let mut cleanup_error: Option<DaemonError> = None;
        let mut note_error = |step: &'static str, error: DaemonError| {
            if cleanup_error.is_none() {
                cleanup_error = Some(error);
            } else {
                crate::logging::warn_with_fields(
                    "daemon.session",
                    "additional cleanup failure while ending Room",
                    serde_json::json!({
                        "session_id": session_id,
                        "step": step,
                        "error": error.to_string(),
                    }),
                );
            }
        };
        for agent in self.agent_store.get_session_agents(session_id) {
            self.kernel_browser_host.revoke_agent(agent.id());
        }
        if let Err(message) = self
            .kernel_browser_host
            .cleanup_session_downloads(session_id)
        {
            note_error(
                "clean up browser downloads",
                DaemonError::LocalTransport {
                    operation: "clean up browser downloads",
                    message,
                },
            );
        }
        self.cancel_owned_agent_wakes(session_id, None);
        for agent in self.agent_store.get_session_agents(session_id) {
            self.announce_agent_gone(
                session_id,
                agent.id(),
                super::agent_gone_announcement::AgentGone::RoomEnded,
            );
        }
        if let Err(error) = self.withdraw_agent_interactions(session_id, None) {
            note_error("withdraw agent interactions", error);
        }

        if session.status() == crate::session::SessionStatus::Ended {
            let mut terminated_run_ids = Vec::new();
            match self
                .provider_store
                .terminate_session_runs_provider_only(session_id, crate::provider::RunEnding::Ended)
            {
                Ok(terminated_runs) => {
                    terminated_run_ids = terminated_runs
                        .runs()
                        .iter()
                        .map(|outcome| outcome.run().id().to_string())
                        .collect();
                    for outcome in terminated_runs.into_runs() {
                        self.provider_run_projection.update(outcome.into_run());
                    }
                }
                Err(error) => note_error("terminate session runs", error),
            }
            for agent in self.agent_store.remove_session_agents(session_id) {
                self.forget_leased_computer_grant(agent.id());
            }
            self.remove_session_workflow_dispatch_claims(session_id);
            let activity_mutation = self.begin_managed_activity_mutation();
            self.prompt_state_owner.remove_session(session_id);
            self.external_provider_sessions.detach_session(session_id);
            self.attached_provider_transcript_cursors
                .detach_session(session_id);
            let ended = self.session_store.end_session(session_id)?;
            activity_mutation.record();
            crate::provider::shutdown_provider_mcp_proxy_session(session_id);
            return Ok((ended, terminated_run_ids, cleanup_error));
        }

        self.end_turns_of_ending_session(&session);

        let removed_attachments = self.attachment_store.remove_session_attachments(session_id);
        let terminated_run_ids = match self
            .provider_store
            .terminate_session_runs_provider_only(session_id, crate::provider::RunEnding::Ended)
        {
            Ok(terminated_runs) => {
                let ids = terminated_runs
                    .runs()
                    .iter()
                    .map(|outcome| outcome.run().id().to_string())
                    .collect::<Vec<_>>();
                for outcome in terminated_runs.into_runs() {
                    if self
                        .session_store
                        .get_session(session_id)?
                        .active_provider_run_id()
                        == Some(outcome.run().id())
                    {
                        self.session_store
                            .set_active_provider_run(session_id, None)?;
                    }
                    self.provider_run_projection.update(outcome.into_run());
                }
                ids
            }
            Err(error) => {
                note_error("terminate session runs", error);
                Vec::new()
            }
        };

        let removed_agents = self.agent_store.remove_session_agents(session_id);
        for agent in &removed_agents {
            self.forget_leased_computer_grant(agent.id());
        }
        let removed_agent_ids: Vec<_> = removed_agents
            .iter()
            .map(|agent| format!("{} ({})", agent.agent_ref(), agent.id()))
            .collect();

        self.remove_session_workflow_dispatch_claims(session_id);
        let activity_mutation = self.begin_managed_activity_mutation();
        self.prompt_state_owner.remove_session(session_id);
        self.external_provider_sessions.detach_session(session_id);
        self.attached_provider_transcript_cursors
            .detach_session(session_id);
        let mut ended = self.session_store.end_session(session_id)?;
        ended.set_agents(removed_agents);
        activity_mutation.record();
        crate::provider::shutdown_provider_mcp_proxy_session(session_id);
        crate::logging::info_with_fields(
            "daemon.session",
            "session ended",
            serde_json::json!({
                "session_id": session_id,
                "removed_attachment_ids": removed_attachments
                    .iter()
                    .map(|attachment| attachment.id().to_string())
                    .collect::<Vec<_>>(),
                "terminated_provider_run_ids": terminated_run_ids,
                "removed_agents": removed_agent_ids,
            }),
        );
        Ok((ended, terminated_run_ids, cleanup_error))
    }

    /// A Room ends with its agents' turns: each open one ends cancelled in the history, so a
    /// restored Room shows it stopped and its agent idle.
    pub fn end_turns_of_ending_session(&self, session: &crate::session::RuntimeSession) {
        for agent in self.agent_store.get_session_agents(session.id()) {
            // First the queue: the turn's end stores the agent's prompt state, and the Room's
            // end has already let its queued prompts go.
            self.prompt_state_owner
                .remove_queued_prompts_for_agent(session, agent.id());
            let ended = match self
                .prompt_state_owner
                .held_ended_turn(session.id(), agent.id())
            {
                Some(held) => self
                    .publish_ended_turn(session.id(), agent.id(), held.prompt.id())
                    .map(|_| ()),
                None => Ok(()),
            }
            .and_then(|()| {
                match self.end_turn(
                    session.id(),
                    agent.id(),
                    None,
                    crate::runtime::prompt_state::TurnTake::Any,
                    super::prompt_cancellation_owned_state::TurnEnding::default(),
                ) {
                    Ok(_) | Err(DaemonError::NoActivePrompt { .. }) => Ok(()),
                    Err(error) => Err(error),
                }
            });
            if let Err(error) = ended {
                // The Room's end is stored already, so it goes on without this turn's outcome.
                crate::logging::warn_with_fields(
                    "daemon.session",
                    "a turn of an ending session was not settled",
                    serde_json::json!({
                        "session_id": session.id(),
                        "agent_id": agent.id(),
                        "error": error.to_string(),
                    }),
                );
            }
            if agent.state() == crate::agent::AgentState::Working {
                let _ = self
                    .agent_store
                    .set_agent_state(agent.id(), crate::agent::AgentState::Idle);
            }
        }
    }

    pub fn remove_session_workflow_dispatch_claims(&self, session_id: &str) {
        let _ = self.prompt_workspace_claims.remove_matching(|claim| {
            claim.session_id == session_id && claim.operation == "workflow_node_dispatch"
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn delete_session_ref(
        &self,
        session_ref: &str,
        workspace_id: Option<&str>,
    ) -> Result<
        (
            crate::session::RuntimeSession,
            Vec<String>,
            Option<crate::session::RuntimeProject>,
        ),
        DaemonError,
    > {
        let session = self
            .session_store
            .read()
            .resolve_session_ref_for_delete(session_ref, workspace_id)?;
        self.delete_session(session)
    }

    /// Deletes `session`, including a hidden one (a deployment copy's).
    pub fn delete_session(
        &self,
        session: crate::session::RuntimeSession,
    ) -> Result<
        (
            crate::session::RuntimeSession,
            Vec<String>,
            Option<crate::session::RuntimeProject>,
        ),
        DaemonError,
    > {
        let DeletedSessionCleanup {
            session: deleted,
            terminated_run_ids,
            removed_project,
            cleanup_error,
        } = self.delete_session_completing_cleanup(session)?;
        if let Some(error) = cleanup_error {
            return Err(error);
        }
        Ok((deleted, terminated_run_ids, removed_project))
    }

    /// Deletes a Room whose durable `session.deleted` has already committed,
    /// completing run, agent and store teardown before returning any cleanup error.
    pub fn delete_session_completing_cleanup(
        &self,
        session: crate::session::RuntimeSession,
    ) -> Result<DeletedSessionCleanup, DaemonError> {
        let session_id = session.id().to_string();
        let mut cleanup_error: Option<DaemonError> = None;
        let mut note_error = |step: &'static str, error: DaemonError| {
            if cleanup_error.is_none() {
                cleanup_error = Some(error);
            } else {
                crate::logging::warn_with_fields(
                    "daemon.session",
                    "additional cleanup failure while deleting Room",
                    serde_json::json!({
                        "session_id": session_id,
                        "step": step,
                        "error": error.to_string(),
                    }),
                );
            }
        };
        let (ended, terminated_run_ids) =
            if session.status() == crate::session::SessionStatus::Ended {
                if let Err(error) = self.withdraw_agent_interactions(&session_id, None) {
                    note_error("withdraw agent interactions", error);
                }
                let mut terminated_run_ids = Vec::new();
                match self.provider_store.terminate_session_runs_provider_only(
                    &session_id,
                    crate::provider::RunEnding::Ended,
                ) {
                    Ok(terminated_runs) => {
                        terminated_run_ids = terminated_runs
                            .runs()
                            .iter()
                            .map(|outcome| outcome.run().id().to_string())
                            .collect();
                        for outcome in terminated_runs.into_runs() {
                            self.provider_run_projection.update(outcome.into_run());
                        }
                    }
                    Err(error) => note_error("terminate session runs", error),
                }
                for agent in self.agent_store.remove_session_agents(&session_id) {
                    self.forget_leased_computer_grant(agent.id());
                }
                self.external_provider_sessions.detach_session(&session_id);
                self.attached_provider_transcript_cursors
                    .detach_session(&session_id);
                (session, terminated_run_ids)
            } else {
                let (ended, run_ids, end_err) = self.end_session_completing_cleanup(&session_id)?;
                if let Some(error) = end_err {
                    note_error("end session cleanup", error);
                }
                (ended, run_ids)
            };
        if let Err(error) = self.workflow_cleanup_deleted_session_runtime_artifacts(&ended) {
            note_error("workflow cleanup", error);
        }
        if !self.session_store.has_session(ended.id()) {
            self.session_store.restore_session(ended.clone());
        }
        let (mut deleted, removed_project) = self
            .session_store
            .delete_session_with_project_cleanup(ended.id())?;
        deleted.set_agents(ended.agents().to_vec());
        crate::provider::shutdown_provider_mcp_proxy_session(&session_id);
        crate::logging::info_with_fields(
            "daemon.session",
            "session deleted",
            serde_json::json!({
                "session_id": deleted.id(),
                "session_alias": deleted.alias(),
            }),
        );
        Ok(DeletedSessionCleanup {
            session: deleted,
            terminated_run_ids,
            removed_project,
            cleanup_error,
        })
    }
}

pub struct DeletedSessionCleanup {
    pub session: crate::session::RuntimeSession,
    pub terminated_run_ids: Vec<String>,
    pub removed_project: Option<crate::session::RuntimeProject>,
    pub cleanup_error: Option<DaemonError>,
}

pub fn agent_request_from_session_defaults(
    session: &crate::session::RuntimeSession,
    owner_user_id: Option<&str>,
) -> crate::agent::CreateAgentRequest {
    let defaults = session.agent_defaults();
    let mut request = crate::agent::CreateAgentRequest::new(session.id(), &defaults.provider);
    if let Some(owner_user_id) = owner_user_id {
        request = request.with_owner_user_id(owner_user_id.to_string());
    }
    if let Some(model) = defaults.model.as_deref() {
        request = request.with_model(model.to_string());
    }
    if let Some(effort) = defaults.effort.as_deref() {
        request = request.with_effort(effort.to_string());
    }
    if let Some(service_tier) = defaults.service_tier.as_deref() {
        request = request.with_service_tier(service_tier.to_string());
    }
    if let Some(account_profile) = defaults.account_profile.as_deref() {
        request = request.with_account_profile(account_profile.to_string());
    }
    if let Some(execution_mode) = defaults.execution_mode {
        request = request.with_execution_mode_override(execution_mode);
    }
    if let Some(permission_level) = defaults.permission_level {
        request = request.with_permission_level_override(permission_level);
    }
    request
}

/// Per-thread call counts, so tests can assert how much work a command repeats.
#[cfg(any(test, feature = "test-support"))]
pub mod call_counts {
    use std::cell::Cell;

    thread_local! {
        pub static SNAPSHOT_BUILDS: Cell<usize> = const { Cell::new(0) };
        pub static RUNTIME_VIEW_PROJECTIONS: Cell<usize> = const { Cell::new(0) };
    }
}
