// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Persist the next provider profile while leaving the active turn's profile alone.

use super::agent_profile_owned_state::{AgentProfileSelections, ValidatedAgentProfile};
use super::*;
use crate::agent::{AgentInstance, PendingAgentProfile};
use crate::local::SettingsApplies;

impl KernelRuntimeState {
    pub fn read_agent_settings(
        &self,
        caller_user_id: &str,
        caller_agent_id: Option<&str>,
        request: crate::local::GetAgentSettingsRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let reference = request.agent.strip_prefix('@').unwrap_or(&request.agent);
        if reference == "self" {
            let Some(self_agent_id) = caller_agent_id else {
                return Err(DaemonError::LocalTransport {
                    operation: "read agent settings",
                    message: "No calling agent for `self`. Specify an agent ID or alias, or run from an agent's shell."
                        .to_string(),
                });
            };
            let agent = self
                .owned
                .agent_store
                .get_agent(self_agent_id)
                .ok()
                .filter(|agent| {
                    request
                        .session_id
                        .as_deref()
                        .is_none_or(|room| room == agent.session_id())
                        && !agent.archived()
                        && !self
                            .owned
                            .session_store
                            .is_ephemeral_session(agent.session_id())
                        && self.owned.acts_for_owner(
                            agent.session_id(),
                            caller_user_id,
                            agent.owner_user_id(),
                        )
                })
                .ok_or_else(|| DaemonError::AgentNotFound {
                    agent_id: request.agent.clone(),
                })?;
            return Ok(crate::local::LocalDaemonResponse::AgentSettings {
                agent: self.owned.agent_settings(&agent)?,
            });
        }
        let mut matches = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| {
                request
                    .session_id
                    .as_deref()
                    .is_none_or(|room| room == agent.session_id())
                    && !agent.archived()
                    && !self
                        .owned
                        .session_store
                        .is_ephemeral_session(agent.session_id())
                    && (agent.id() == reference
                        || agent.agent_ref() == reference
                        || agent.alias() == Some(reference))
                    && self.owned.acts_for_owner(
                        agent.session_id(),
                        caller_user_id,
                        agent.owner_user_id(),
                    )
            });
        let agent = matches.next().ok_or_else(|| DaemonError::AgentNotFound {
            agent_id: request.agent.clone(),
        })?;
        if matches.next().is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "read agent settings",
                message: "More than one agent matches. Specify the Room or use the agent ID."
                    .to_string(),
            });
        }
        Ok(crate::local::LocalDaemonResponse::AgentSettings {
            agent: self.owned.agent_settings(&agent)?,
        })
    }

    pub async fn defer_active_agent_profile_update(
        &self,
        session: &crate::session::RuntimeSession,
        original: &AgentInstance,
        caller_user_id: &str,
        selections: AgentProfileSelections,
        context: &SettingsContext,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        let owned = &self.owned;
        let agent_id = original.id();
        if original.remote_execution().is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "defer agent profile update",
                // The worker owns a leased agent's turn: the home cannot hold a change for its end.
                message: "An agent running on a leased kernel cannot keep a change for its turn end. Run the command again without --at-turn-end to change it now, or once its turn has ended."
                    .to_string(),
            });
        }
        let validate = |selections| {
            owned.validate_agent_profile_update(session.id(), agent_id, caller_user_id, selections)
        };
        let target = validate(selections.clone())?;
        let selections = self
            .resolve_updated_agent_selection(
                caller_user_id,
                original,
                &target,
                selections,
                context.at_turn_end,
            )
            .await?;
        let ValidatedAgentProfile {
            provider,
            account_profile,
            model,
            effort,
            service_tier,
            ..
        } = validate(selections)?;
        let pending = PendingAgentProfile {
            provider,
            account_profile,
            model,
            effort,
            service_tier,
        };
        enum StagedOutcome {
            Active(AgentInstance, AgentInstance),
            TurnEndedWithPending(AgentInstance),
            TurnEndedNoPending(AgentInstance),
        }
        let staged = {
            let _durable_guard = owned.agent_store.lock_durable_profile_write();
            let candidate =
                owned
                    .prompt_state_owner
                    .with_active_prompt(session, agent_id, |active| {
                        if active.is_none() {
                            return Ok(None);
                        }
                        let current = owned.agent_store.get_agent(agent_id)?;
                        let requested_matches = pending.provider == current.provider()
                            && pending.model.as_deref() == current.model()
                            && pending.effort.as_deref() == current.effort()
                            && pending.service_tier.as_deref() == current.service_tier()
                            && pending.account_profile == current.provider_account_profile();
                        let next_pending = (!requested_matches).then_some(pending);
                        let mut updated = current.clone();
                        updated.set_pending_profile(next_pending.clone());
                        Ok(Some((current, updated, next_pending)))
                    })?;
            match candidate {
                None => None,
                Some((current, updated, next_pending)) if updated != current => {
                    // Persist outside both `prompt_state_owner` and `agent_store` locks.
                    owned.persist_agent_profile_record(&updated)?;
                    // Disk already has `updated`, so memory must always follow the committed
                    // `next_pending` even if the turn ended during the disk write.
                    let committed =
                        owned
                            .agent_store
                            .patch_committed_agent(agent_id, updated, |live| {
                                live.set_pending_profile(next_pending)
                            });
                    let still_active = owned.prompt_state_owner.with_active_prompt(
                        session,
                        agent_id,
                        |active| Ok(active.is_some()),
                    )?;
                    if still_active {
                        Some(StagedOutcome::Active(current, committed))
                    } else if committed.pending_profile().is_some() {
                        Some(StagedOutcome::TurnEndedWithPending(current))
                    } else {
                        Some(StagedOutcome::TurnEndedNoPending(committed))
                    }
                }
                Some((current, updated, _)) => Some(StagedOutcome::Active(current, updated)),
            }
        };
        let Some(staged) = staged else {
            return Ok(None);
        };

        let (current, updated) = match staged {
            StagedOutcome::Active(current, updated) => (current, updated),
            StagedOutcome::TurnEndedNoPending(committed) => return Ok(Some(committed)),
            StagedOutcome::TurnEndedWithPending(current) => {
                // The turn finished while `pending_profile` was being written to disk.
                // Settle it directly against a fresh session snapshot so `pending_profile`
                // is never left stranded on an idle agent blocking prompt admission if an
                // immediate fallthrough would fail.
                let owned_settle = owned.clone();
                let settle_session_id = session.id().to_string();
                let settle_agent_id = agent_id.to_string();
                let applied = tokio::task::spawn_blocking(move || {
                    let fresh_session =
                        owned_settle.session_store.get_session(&settle_session_id)?;
                    owned_settle.apply_agent_profile_after_turn(&fresh_session, &settle_agent_id)
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "apply pending agent profile after turn",
                    message: format!("pending profile settlement task failed: {error}"),
                })??;
                let settled = owned.agent_store.get_agent(agent_id)?;
                if applied || settled.pending_profile().is_none() {
                    self.resume_idle_agent_trigger_queues(std::collections::BTreeSet::from([(
                        session.id().to_string(),
                        agent_id.to_string(),
                    )]));
                    let changes = owned
                        .agent_settings_view(&current)?
                        .changes_to(&owned.agent_settings_view(&settled)?);
                    owned.record_settings_change(
                        agent_id,
                        &changes,
                        &context.origin,
                        context.reason.as_deref(),
                        SettingsApplies::Now,
                    );
                    owned.announce_settings_change(
                        session.id(),
                        agent_id,
                        &changes,
                        &context.origin,
                        false,
                        false,
                    );
                    return Ok(Some(settled));
                }
                // A new turn started before settlement ran; keep the staged pending profile
                // and record/announce it as `AtTurnEnd`.
                (current, settled)
            }
        };

        let Some(pending) = updated.pending_profile() else {
            return Ok(Some(updated));
        };
        let mut next = current.clone();
        next.set_provider(pending.provider.clone());
        next.set_account_profile(Some(pending.account_profile.clone()));
        next.set_model(pending.model.clone());
        next.set_effort(pending.effort.clone());
        next.set_service_tier(pending.service_tier.clone());
        let changes = owned
            .agent_settings_view(&current)?
            .changes_to(&owned.agent_settings_view(&next)?);
        owned.record_settings_change(
            agent_id,
            &changes,
            &context.origin,
            context.reason.as_deref(),
            SettingsApplies::AtTurnEnd,
        );
        owned.announce_settings_change(
            session.id(),
            agent_id,
            &changes,
            &context.origin,
            true,
            false,
        );
        Ok(Some(updated))
    }

    /// Retires an idle local provider run whose settings went stale so the next turn launches a
    /// fresh process on the updated profile. A run with an active turn or a running background
    /// command is left alone.
    pub async fn retire_stale_local_run_for_next_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        skip_if_queued: bool,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let backlog_parked = session
            .metaagent_task(agent_id)
            .is_some_and(|task| task.status() == crate::session::MetaagentTaskStatus::Paused);
        if agent.remote_execution().is_some()
            || self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_some()
            || (skip_if_queued
                && !backlog_parked
                && self
                    .owned
                    .prompt_state_owner
                    .peek_next_queued_prompt(&session, agent_id)
                    .is_some())
        {
            return Ok(());
        }
        let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| {
                super::agent_settings_change::run_profile_is_stale_for_agent(run, &agent)
            })
        else {
            return Ok(());
        };
        // Flush pending history rows before inspecting background tool calls. A non-storage-full
        // failure on the old run must not refuse the next turn with a raw database error.
        if let Err(error) = self.flush_provider_history(run.id()).await {
            if matches!(error, DaemonError::StorageFull { .. }) {
                return Err(error);
            }
            crate::logging::warn_with_fields(
                "daemon.provider",
                "old run history flush failed before retiring stale run; continuing",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "provider_run_id": run.id(),
                    "error": error.to_string(),
                }),
            );
        }
        if self
            .owned
            .run_has_running_background_calls(session_id, run.id())?
        {
            return Ok(());
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(ended_run_id) =
            self.owned
                .terminate_stale_idle_local_run(&session, agent_id, run.id())?
        else {
            return Ok(());
        };
        if let Err(error) = self.retire_provider_run_process(&ended_run_id).await {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "stale provider process retirement remains pending",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "provider_run_id": ended_run_id,
                    "error": error.to_string(),
                }),
            );
        }
        Ok(())
    }

    /// Best-effort turn-end retirement of a stale local provider run so warm persistent
    /// processes do not linger after `UpdateAgentProfile` / `UpdateAgentProfileAtTurnEnd` when no
    /// follow-up prompt is queued.
    pub async fn retire_stale_local_run_after_turn_end(&self, session_id: &str, agent_id: &str) {
        if let Err(error) = self
            .retire_stale_local_run_for_next_turn(session_id, agent_id, false)
            .await
        {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "failed to retire stale provider run at turn end",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

impl KernelRuntimeOwnedState {
    pub fn local_run_settings_stale_for_next_turn(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let Ok(agent) = self.agent_store.get_agent(agent_id) else {
            return Ok(false);
        };
        if agent.remote_execution().is_some() {
            return Ok(false);
        }
        let Some(run) = self
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .filter(|run| {
                super::agent_settings_change::run_profile_is_stale_for_agent(run, &agent)
            })
        else {
            return Ok(false);
        };
        Ok(!self.run_has_running_background_calls(session_id, run.id())?)
    }

    pub fn terminate_stale_idle_local_run(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        stale_run_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let ended_run_id =
            self.prompt_state_owner
                .with_active_prompt(session, agent_id, |active| {
                    if active.is_some() {
                        return Ok(None);
                    }
                    let agent = self.agent_store.get_agent(agent_id)?;
                    let Some(run) = self
                        .provider_store
                        .get_run_for_agent(session.id(), agent_id)
                        .filter(|run| {
                            run.id() == stale_run_id
                                && super::agent_settings_change::run_profile_is_stale_for_agent(
                                    run, &agent,
                                )
                        })
                    else {
                        return Ok(None);
                    };
                    let ended = self.terminate_run_for_profile_change(session.id(), run.id())?;
                    let ended_id = ended.id().to_string();
                    self.provider_run_projection.update(ended);
                    Ok(Some(ended_id))
                })?;
        if let Some(ended_run_id) = &ended_run_id {
            self.clear_active_provider_run_session_pointer(session.id(), ended_run_id)?;
        }
        Ok(ended_run_id)
    }

    pub fn persist_agent_profile_record(&self, agent: &AgentInstance) -> Result<(), DaemonError> {
        self.durable_state_store.append_event(
            "agent.updated",
            Some(agent.id().to_string()),
            serde_json::json!({ "agent": agent, "capability_name": null }),
        )?;
        Ok(())
    }

    /// Prompt admission stays fenced until the updated profile is durable and the
    /// process for the old profile has been marked for replacement on its next use.
    pub fn apply_agent_profile_after_turn(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        if self
            .prompt_state_owner
            .active_prompt_for_agent(session, agent_id)
            .is_some()
            || !self.agent_store.has_pending_profile(agent_id)
        {
            return Ok(false);
        }
        // The protected history reads the prompt state, so it is prepared before the prompt-state
        // fence below is taken. Prompt admission is already held by the pending profile.
        let before = self.agent_store.get_agent(agent_id)?;
        if let Some(pending) = before.pending_profile() {
            self.protect_deferred_window_downshift(session.id(), &before, pending)?;
        }
        let applied = {
            let _durable_guard = self.agent_store.lock_durable_profile_write();
            let candidate =
                self.prompt_state_owner
                    .with_active_prompt(session, agent_id, |active| {
                        if active.is_some() {
                            return Ok(None);
                        }
                        let agent = self.agent_store.get_agent(agent_id)?;
                        let Some(pending) = agent.pending_profile().cloned() else {
                            return Ok(None);
                        };
                        let source_account = self.agent_profile_source_account(&agent);
                        self.provider_store
                            .mark_agent_runs_settings_stale(session.id(), agent_id);
                        let mut current = agent.clone();
                        let resume = current.provider_resume_state().after_profile_change(
                            current.provider(),
                            &source_account,
                            current.model(),
                            &pending.provider,
                            &pending.account_profile,
                            pending.model.as_deref(),
                        );
                        current.set_provider(pending.provider.clone());
                        current.set_account_profile(Some(pending.account_profile.clone()));
                        current.set_model(pending.model.clone());
                        current.set_effort(pending.effort.clone());
                        current.set_service_tier(pending.service_tier.clone());
                        current.set_provider_resume_state(resume.clone());
                        current.set_pending_profile(None);
                        Ok(Some((pending, resume, current)))
                    })?;
            let Some((pending, resume, current)) = candidate else {
                return Ok(false);
            };
            // Persist outside `prompt_state_owner`, `provider_store`, and `agent_store`.
            self.persist_agent_profile_record(&current)?;
            // Disk already has the applied profile, so memory must always follow disk
            // under `_durable_guard`.
            let _ = self
                .agent_store
                .patch_committed_agent(agent_id, current, |live| {
                    live.set_provider(pending.provider.clone());
                    live.set_account_profile(Some(pending.account_profile.clone()));
                    live.set_model(pending.model.clone());
                    live.set_effort(pending.effort.clone());
                    live.set_service_tier(pending.service_tier.clone());
                    live.set_provider_resume_state(resume);
                    live.set_pending_profile(None);
                });
            true
        };
        if applied {
            self.invalidate_workflow_copies_after_source_agent_change(session.id(), agent_id)?;
        }
        Ok(applied)
    }

    /// A deferred model change moves a settled session onto the new profile. When that is a
    /// Claude session moving to a smaller context window than its transcript fits, the next turn
    /// must not resume the oversized transcript. The turn has ended, so the source model cannot
    /// compact it here; take the protected fallback of a failed source compaction instead: keep
    /// the kernel's own history for the next turn and clear only this native session.
    fn protect_deferred_window_downshift(
        &self,
        session_id: &str,
        agent: &AgentInstance,
        pending: &crate::agent::PendingAgentProfile,
    ) -> Result<(), DaemonError> {
        let run = self
            .provider_store
            .get_run_for_agent(session_id, agent.id());
        let Some(target_model) = pending.model.as_deref().or(agent.model()) else {
            return Ok(());
        };
        // No run, an ended run, or a run whose context size is unknown (a restart between the
        // turn settling and this commit, a provider that exited first): the ordinary update's own
        // recovery clears the retained native session and keeps the protected history.
        if self.recover_unknown_context_downshift(
            session_id,
            agent,
            run.as_ref(),
            &pending.provider,
            &pending.account_profile,
            target_model,
        )? {
            return Ok(());
        }
        let Some(run) = run else {
            return Ok(());
        };
        if !super::agent_profile_compaction::needs_compaction(
            &run,
            &pending.provider,
            &pending.account_profile,
            target_model,
        ) {
            return Ok(());
        }
        self.prepare_compacted_session_context_handoff(&run)?;
        if let Some(native_session) = run.provider_session_id().or_else(|| {
            agent
                .provider_resume_state()
                .provider_session_id(run.adapter_key())
        }) {
            match self
                .agent_store
                .clear_provider_resume_state_durably_if_matches(
                    &self.durable_state_store,
                    agent.id(),
                    run.adapter_key(),
                    native_session,
                    run.id(),
                    "deferred_window_downshift",
                )? {
                crate::agent::ProviderResumeClearOutcome::Required => {
                    return Err(
                        crate::provider::NativeCheckpointFailure::ResumeFailed.into_daemon_error()
                    );
                }
                crate::agent::ProviderResumeClearOutcome::Superseded { .. } => {
                    return Err(DaemonError::LocalTransport {
                        operation: "apply deferred agent profile",
                        message: "the native session changed while the deferred model was applied; select the model again".into(),
                    });
                }
                _ => {}
            }
        }
        self.record_internal_notice(
            session_id,
            Some(run.id()),
            self.attachment_store.list_session_attachment_ids(session_id),
            "The next turn starts the smaller context window from the kernel's saved history instead of resuming the larger Claude session.",
        );
        Ok(())
    }

    pub fn invalidate_workflow_copies_after_source_agent_change(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let affected_workflows = self
            .session_store
            .write()
            .invalidate_workflow_runtime_instances_for_agent_change(session_id, agent_id)?;
        if affected_workflows.is_empty() {
            return Ok(());
        }
        self.persist_workflow_runtime_session(session_id, "workflow_source_agent_changed")?;
        self.workflow_cleanup_runtime_instances_exclusive(session_id)
    }
}
