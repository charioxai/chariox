// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Agent decisions belong to their emitting turn or live provider run.
use super::*;

#[derive(Clone, Copy)]
enum InteractionWithdrawal {
    AgentStopped,
    /// Row 1216: the asker of a card that outlives its turn was removed; its cards say so.
    AgentRemoved,
    KernelShutdown,
}

impl KernelRuntimeOwnedState {
    pub fn capture_native_interaction_origin(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Option<crate::session::NativeInteractionOrigin> {
        use crate::session::NativeInteractionOrigin;
        let session = self.session_store.get_session(session_id).ok()?;
        if let Some(prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        {
            return Some(NativeInteractionOrigin::Prompt {
                provider_run_id: provider_run_id.into(),
                prompt_id: prompt.id().into(),
            });
        }
        self.active_turns
            .get(provider_run_id)
            .map(|turn| NativeInteractionOrigin::NativeTurn {
                provider_run_id: provider_run_id.into(),
                native_turn_id: turn.prompt_id,
            })
    }

    pub fn agent_interaction_is_live(&self, pending: &super::super::PendingInteraction) -> bool {
        let Some(lifetime) = &pending.agent_lifetime else {
            return true;
        };
        let Ok(agent) = self.agent_store.get_agent(&lifetime.agent_id) else {
            return false;
        };
        if agent.session_id() != pending.session_id {
            return false;
        }
        let Ok(session) = self.session_store.get_session(&pending.session_id) else {
            return false;
        };
        if !self.worker_interaction_binding_is_live(lifetime, agent.remote_execution(), &session) {
            return false;
        }
        self.agent_interaction_turn_is_live(pending, &session)
    }

    pub fn worker_interaction_binding_is_live(
        &self,
        lifetime: &super::super::PendingAgentInteractionLifetime,
        remote: Option<&crate::agent::RemoteAgentBinding>,
        session: &crate::session::RuntimeSession,
    ) -> bool {
        let Some(worker) = &lifetime.worker else {
            return true;
        };
        let Some(remote) = remote else {
            return false;
        };
        if remote.leased_agent_id != worker.leased_agent_id
            || remote.execution_lease_id != worker.execution_lease_id
        {
            return false;
        }
        // MP-08 / MP-10 / MP-11: An idle run remains projected after the
        // dispatch binding clears. Its current projection is authoritative;
        // a replacement run must never inherit the old review.
        if remote.active_worker_provider_run_id.is_none() && lifetime.prompt_id.is_none() {
            if let Some(run) = self
                .provider_store
                .get_run_for_agent(session.id(), &lifetime.agent_id)
                .or_else(|| {
                    self.provider_store
                        .get_latest_run_for_agent(session.id(), &lifetime.agent_id)
                })
            {
                let expected = crate::provider::projected_leased_provider_run_id(
                    &worker.leased_agent_id,
                    &worker.provider_run_id,
                );
                // MP-08 / MP-10 / MP-11: An unobserved provider startup
                // approval may arrive before its launch ACK. History from a
                // different run is not evidence that this launch has ended.
                if run.id() == expected || !worker.unobserved_startup_permission() {
                    let live = run.id() == expected
                        && run.state() == crate::provider::ProviderRunState::Running;
                    if live {
                        worker
                            .binding_observed
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    return live;
                }
            }
        }
        match remote.active_worker_provider_run_id.as_deref() {
            Some(id) if id == worker.provider_run_id => {
                worker
                    .binding_observed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                true
            }
            // The pre-ACK allowance ends permanently once this run is observed.
            _ if worker
                .binding_observed
                .load(std::sync::atomic::Ordering::Relaxed) =>
            {
                false
            }
            // The forward arrives independently of the dispatch ACK/projection.
            // A previous run may still be bound while this fixed prompt dispatches.
            _ if lifetime.prompt_id.as_deref().is_some_and(|id| {
                self.prompt_state_owner
                    .active_prompt_for_agent(session, &lifetime.agent_id)
                    .is_some_and(|prompt| prompt.id() == id && prompt.delivery_pending())
            }) =>
            {
                true
            }
            None => lifetime.prompt_id.as_deref().is_none_or(|id| {
                self.prompt_state_owner
                    .active_prompt_for_agent(session, &lifetime.agent_id)
                    .is_some_and(|prompt| {
                        prompt.id() == id
                            && (prompt.delivery_pending()
                                || prompt.durable_delivery_provider_run_id().is_none())
                    })
            }),
            Some(_) => false,
        }
    }

    pub fn agent_interaction_turn_is_live(
        &self,
        pending: &super::super::PendingInteraction,
        session: &crate::session::RuntimeSession,
    ) -> bool {
        let Some(lifetime) = &pending.agent_lifetime else {
            return true;
        };
        if session.status() == crate::session::SessionStatus::Ended {
            return false;
        }
        if self
            .durable_state_store
            .agent_deletion_recorded(&lifetime.agent_id)
            .unwrap_or(false)
            || self
                .agent_store
                .get_agent(&lifetime.agent_id)
                .is_ok_and(|agent| agent.archived())
        {
            return false;
        }
        // Row 1216: a card bound to its answer's wake lives as long as that wake, whatever
        // became of the call, the turn or the work that raised it.
        if let Some(wake) = &pending.answer_wake {
            return self.durable_state_store.agent_wake(wake).is_ok_and(|wake| {
                wake.is_some_and(|wake| {
                    wake.agent_id == lifetime.agent_id
                        && matches!(wake.state.as_str(), "starting" | "running")
                })
            });
        }
        if let Some(prompt_id) = &lifetime.prompt_id {
            if !self
                .prompt_state_owner
                .active_prompt_for_agent(session, &lifetime.agent_id)
                .is_some_and(|prompt| {
                    prompt.id() == prompt_id
                        && matches!(
                            prompt.status(),
                            crate::session::PromptStatus::Running
                                | crate::session::PromptStatus::Dispatching
                        )
                })
            {
                return false;
            }
        }
        if let Some(turn_id) = &lifetime.native_turn_id {
            if !lifetime
                .provider_run_id
                .as_deref()
                .and_then(|id| self.active_turns.get(id))
                .is_some_and(|turn| {
                    let identity_matches = turn.prompt_id == *turn_id
                        || turn
                            .external_observed_id
                            .as_ref()
                            .is_some_and(|id| id.provider_turn_id == *turn_id);
                    identity_matches
                        && self
                            .prompt_state_owner
                            .active_prompt_for_agent(session, &lifetime.agent_id)
                            .is_none_or(|prompt| {
                                prompt.id() == turn.prompt_id
                                    && matches!(
                                        prompt.status(),
                                        crate::session::PromptStatus::Running
                                            | crate::session::PromptStatus::Dispatching
                                    )
                            })
                })
            {
                return false;
            }
        }
        if let Some(worker) = &lifetime.worker {
            let projected_id = crate::provider::projected_leased_provider_run_id(
                &worker.leased_agent_id,
                &worker.provider_run_id,
            );
            // MP-08 / MP-10 / MP-11: An idle review cannot outlive replacement
            // even if the separate active-dispatch binding still names the old run.
            if lifetime.prompt_id.is_none()
                && !worker.unobserved_startup_permission()
                && self
                    .provider_store
                    .get_run_for_agent(session.id(), &lifetime.agent_id)
                    .or_else(|| {
                        self.provider_store
                            .get_latest_run_for_agent(session.id(), &lifetime.agent_id)
                    })
                    .is_some_and(|run| {
                        run.id() != projected_id
                            || run.state() != crate::provider::ProviderRunState::Running
                    })
            {
                return false;
            }
            // No local worker run exists on the home kernel. If a projection is
            // present, it is authoritative for provider exit even before a sweep.
            if self
                .provider_store
                .get_run(&projected_id)
                .is_ok_and(|run| run.state() != crate::provider::ProviderRunState::Running)
            {
                return false;
            }
        }
        if let Some(run_id) = &lifetime.provider_run_id {
            let local_live = self.provider_store.get_run(run_id).is_ok_and(|run| {
                run.state() == crate::provider::ProviderRunState::Running
                    && run.session_id() == pending.session_id
                    && run.agent_instance_id() == Some(lifetime.agent_id.as_str())
            }) || {
                #[cfg(unix)]
                {
                    crate::hot_reload::is_handed_over_run_for_agent(
                        run_id,
                        &pending.session_id,
                        &lifetime.agent_id,
                    )
                }
                #[cfg(not(unix))]
                {
                    false
                }
            };
            if !local_live {
                return false;
            }
        }
        true
    }

    /// Also used by the pump for exits, abandoned callers, and non-prompt decisions.
    pub fn withdraw_stale_agent_interactions(&self) {
        let Ok(_mutation) = self.pending_interactions.mutation.lock() else {
            return;
        };
        let candidates = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| {
                pending.belongs_to(&self.session_store) && pending.agent_lifetime.is_some()
            })
            .map(|(id, pending)| (id.clone(), pending.clone()))
            .collect::<Vec<_>>();
        for (id, pending) in candidates {
            let abandoned = pending.answer_wake.is_none()
                && !pending
                    .checking_answer
                    .load(std::sync::atomic::Ordering::SeqCst)
                && pending.responder.lock().map_or(true, |sender| {
                    sender.as_ref().is_none_or(|sender| sender.is_closed())
                });
            if abandoned || !self.agent_interaction_is_live(&pending) {
                let _ = self.withdraw_agent_interaction_locked(&id, &pending);
            }
        }
    }

    pub fn withdraw_agent_interactions(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.withdraw_agent_interactions_for(
            session_id,
            agent_id,
            InteractionWithdrawal::AgentStopped,
        )
    }

    /// Row 1216: closes the cards an agent being removed still waits on, saying so, before its
    /// wakes are retired.
    pub fn withdraw_removed_agent_cards(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        self.withdraw_agent_interactions_for(
            session_id,
            Some(agent_id),
            InteractionWithdrawal::AgentRemoved,
        )
    }

    /// A kernel exit retires turn-bound responders. Task-owned questions are
    /// reattached by their durable wake driver when the kernel starts again.
    #[cfg(any(test, feature = "test-support"))]
    pub fn withdraw_agent_interactions_for_shutdown(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        self.withdraw_agent_interactions_for(
            session_id,
            None,
            InteractionWithdrawal::KernelShutdown,
        )
    }

    /// A turn keeps a durable mark when its question or startup permission loses its responder.
    /// Record it before withdrawing the card so restart recovery can settle the interrupted turn.
    /// Cards handed over across a planned hot reload (`handed_over_ids`) keep their live wait and
    /// must not mark their turn as stopped.
    fn mark_turns_waiting_on_native_decisions(
        &self,
        session_id: &str,
        handed_over_ids: &std::collections::BTreeSet<String>,
    ) -> Result<(), DaemonError> {
        use crate::session::{NativeInteractionOrigin, RuntimeInteractionKind};

        let session = self.session_store.get_session(session_id)?;
        let waiting = session
            .active_interactions()
            .iter()
            .filter(|interaction| !handed_over_ids.contains(interaction.id()))
            .filter(|interaction| {
                self.pending_interactions
                    .write()
                    .get(interaction.id())
                    .is_some_and(|pending| pending.async_task_id.is_none())
            })
            .filter_map(|interaction| {
                let agent_id = interaction.agent_id()?;
                let prompt_id = match (interaction.kind(), interaction.native_origin()?) {
                    (
                        RuntimeInteractionKind::Choice,
                        NativeInteractionOrigin::Prompt { prompt_id, .. },
                    ) => prompt_id.clone(),
                    (
                        RuntimeInteractionKind::Permission,
                        NativeInteractionOrigin::ProviderStartup { provider_run_id },
                    ) => {
                        // Startup permissions belong to the run. Only a prompt waiting
                        // for delivery on that run was interrupted by this card.
                        self.prompt_state_owner
                            .active_prompt_for_agent(&session, agent_id)
                            .filter(|prompt| {
                                prompt.delivery_pending()
                                    && prompt.durable_delivery_provider_run_id()
                                        == Some(provider_run_id.as_str())
                            })?
                            .id()
                            .to_string()
                    }
                    _ => return None,
                };
                Some((agent_id.to_string(), prompt_id))
            })
            .collect::<Vec<_>>();
        for (agent_id, prompt_id) in waiting {
            if !self
                .prompt_state_owner
                .mark_active_prompt_question_wait_stopped(&session, &agent_id, &prompt_id)
            {
                continue;
            }
            // The shutdown withdrawal holds the interaction mutation guard, which the ordinary
            // mirror's stale-interaction sweep would take again.
            self.mirror_prompt_owner_agent_state_holding_interactions(session_id, &agent_id)?;
        }
        Ok(())
    }

    fn withdraw_agent_interactions_for(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        reason: InteractionWithdrawal,
    ) -> Result<(), DaemonError> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        self.withdraw_agent_interactions_locked(session_id, agent_id, reason)
    }

    fn withdraw_agent_interactions_locked(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        reason: InteractionWithdrawal,
    ) -> Result<(), DaemonError> {
        let candidates = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| {
                pending.belongs_to(&self.session_store) && pending.session_id == session_id
            })
            .filter(|(_, pending)| {
                pending
                    .agent_lifetime
                    .as_ref()
                    .is_some_and(|lifetime| agent_id.is_none_or(|id| id == lifetime.agent_id))
            })
            .filter(|(_, pending)| match reason {
                InteractionWithdrawal::AgentStopped => true,
                InteractionWithdrawal::AgentRemoved => pending.answer_wake.is_some(),
                InteractionWithdrawal::KernelShutdown => pending.async_task_id.is_none(),
            })
            .map(|(id, pending)| (id.clone(), pending.clone()))
            .collect::<Vec<_>>();
        let mut handed_over_ids = std::collections::BTreeSet::new();
        #[cfg(unix)]
        if matches!(reason, InteractionWithdrawal::KernelShutdown)
            && crate::hot_reload::handing_over()
        {
            for (id, pending) in &candidates {
                if let Some(registration) = pending.waiting_tool_call.as_ref() {
                    if self.hand_over_waiting_tool_call_locked(id, pending, registration) {
                        handed_over_ids.insert(id.clone());
                    }
                }
            }
        }
        if matches!(reason, InteractionWithdrawal::KernelShutdown) {
            self.mark_turns_waiting_on_native_decisions(session_id, &handed_over_ids)?;
        }
        let kernel_shutdown = matches!(reason, InteractionWithdrawal::KernelShutdown);
        for (id, pending) in candidates {
            if handed_over_ids.contains(&id) {
                continue;
            }
            let handing_over_codex =
                kernel_shutdown && pending.codex_approval_transfer.is_some() && {
                    #[cfg(unix)]
                    {
                        crate::hot_reload::handing_over()
                    }
                    #[cfg(not(unix))]
                    {
                        false
                    }
                };
            self.withdraw_agent_interaction(
                &id,
                &pending,
                handing_over_codex,
                kernel_shutdown,
                matches!(reason, InteractionWithdrawal::AgentRemoved),
            )?;
        }
        Ok(())
    }

    // Caller holds the shared interaction mutation guard. Never apply timeout defaults.
    pub fn withdraw_agent_interaction_locked(
        &self,
        id: &str,
        pending: &super::super::PendingInteraction,
    ) -> Result<(), DaemonError> {
        self.withdraw_agent_interaction(id, pending, false, false, false)
    }

    /// Withdraws open interactions for one agent in a session whose IDs start with `id_prefix`
    /// (for example, an OpenCode form answered directly in OpenCode's own window).
    pub fn withdraw_agent_interactions_with_prefix(
        &self,
        session_id: &str,
        agent_id: &str,
        id_prefix: &str,
    ) -> Result<usize, DaemonError> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        let matching_ids: std::collections::HashSet<String> = self
            .session_store
            .get_session(session_id)
            .ok()
            .map(|session| {
                session
                    .active_interactions()
                    .iter()
                    .filter(|interaction| {
                        interaction.id().starts_with(id_prefix)
                            && interaction.agent_id() == Some(agent_id)
                    })
                    .map(|interaction| interaction.id().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let candidates = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(id, pending)| {
                id.starts_with(id_prefix)
                    && pending.belongs_to(&self.session_store)
                    && pending.session_id == session_id
                    && (matching_ids.contains(id.as_str())
                        || pending
                            .agent_lifetime
                            .as_ref()
                            .is_some_and(|lifetime| lifetime.agent_id == agent_id))
            })
            .map(|(id, pending)| (id.clone(), pending.clone()))
            .collect::<Vec<_>>();
        let count = candidates.len();
        for (id, pending) in candidates {
            self.withdraw_agent_interaction_locked(&id, &pending)?;
        }
        Ok(count)
    }

    fn withdraw_agent_interaction(
        &self,
        id: &str,
        pending: &super::super::PendingInteraction,
        handing_over: bool,
        kernel_shutdown: bool,
        asker_removed: bool,
    ) -> Result<(), DaemonError> {
        if pending.async_task_id.is_some() {
            self.durable_state_store.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::WakeOccurred {
                    id: id.into(),
                    occurrence: format!("{id}-withdrawn"),
                    kind: "interaction_withdrawn".into(),
                    payload: serde_json::json!({"interaction_id":id,"status":"withdrawn",
                    "reason":"The asking agent stopped or the question was cancelled"}),
                    summary: Some("Question withdrawn because the asking agent stopped".into()),
                    end: Some(crate::durable_state::agent_lifecycle::WakeEnd::Lost),
                    now: crate::session::unix_epoch_ms(),
                },
            )?;
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut removed_is_choice = false;
        if let Ok(mut session) = sessions.get_session(&pending.session_id) {
            if let Some(interaction) = session.remove_active_interaction(id) {
                removed_is_choice =
                    interaction.kind() == crate::session::RuntimeInteractionKind::Choice;
                if handing_over {
                    self.publish_outside_interaction_until_restored(
                        &pending.session_id,
                        &interaction,
                        InteractionPhase::cancelled(),
                    )?;
                } else {
                    self.publish_outside_interaction(
                        &pending.session_id,
                        &interaction,
                        InteractionPhase::cancelled(),
                    )?;
                }
            }
            sessions.restore_session(session);
        }
        self.pending_interactions.write().remove(id);
        self.withdraw_settled_child_decision(id, pending);
        drop(sessions);
        if pending.passkey_prompt.is_some() {
            self.close_withdrawn_passkey_prompt(&pending.session_id, id);
        }
        activity_mutation.record();
        if let Some(sender) = pending
            .responder
            .lock()
            .expect("pending interaction responder mutex poisoned")
            .take()
        {
            if let Some(transfer) = pending
                .codex_approval_transfer
                .as_ref()
                .filter(|_| handing_over)
            {
                let holder_agent_id = match &pending.holder {
                    super::super::DecisionHolder::User => None,
                    super::super::DecisionHolder::Agent(holder) => Some(holder.clone()),
                };
                *transfer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(crate::provider::CodexApprovalHandover {
                        holder_agent_id,
                        holder_tenure: pending.holder_tenure,
                        goal: pending.goal_approval.clone(),
                    });
            }
            // Row 692: a card interrupted by a kernel restart must never report `timed_out`
            // (which falsely implies the person did nothing before the deadline).
            let report_restart_interrupted = kernel_shutdown
                && !handing_over
                && (pending.waiting_tool_call.is_some()
                    || removed_is_choice
                    || id.starts_with("card-action-"));
            let resolution = if report_restart_interrupted {
                super::super::PendingInteractionResolution {
                    status: super::RESTART_INTERRUPTED_STATUS,
                    choice_id: None,
                    reply: Some(super::RESTART_INTERRUPTED_MESSAGE.into()),
                    withdrawn: false,
                    files: Vec::new(),
                    site_login: false,
                }
            } else {
                super::super::PendingInteractionResolution {
                    status: "timed_out",
                    choice_id: None,
                    reply: None,
                    withdrawn: true,
                    files: Vec::new(),
                    site_login: false,
                }
            };
            let _ = sender.send(resolution);
        }
        self.terminal_stream
            .notify_terminal_projection_change(&pending.session_id);
        self.person_inbox_changes.record_change();
        if self.session_store.get_session(&pending.session_id).is_ok() {
            if !handing_over {
                self.record_internal_notice_for_agent(
                    &pending.session_id,
                    None,
                    pending.agent_lifetime.as_ref().map(|l| l.agent_id.as_str()),
                    self.attachment_store
                        .list_session_attachment_ids(&pending.session_id),
                    self.withdrawn_card_notice(id, pending, asker_removed),
                );
            }
            self.session_snapshot(&pending.session_id)?;
        }
        self.person_inbox_changes.record_change();
        Ok(())
    }
}

impl KernelRuntimeOwnedState {
    /// What the Room reads when a card leaves without an answer.
    fn withdrawn_card_notice(
        &self,
        id: &str,
        pending: &super::super::PendingInteraction,
        asker_removed: bool,
    ) -> String {
        let agent = pending.agent_lifetime.as_ref().map(|l| l.agent_id.as_str());
        let asker_gone = asker_removed
            || agent.is_some_and(|agent| {
                self.durable_state_store
                    .agent_deletion_recorded(agent)
                    .unwrap_or(false)
                    || self
                        .agent_store
                        .get_agent(agent)
                        .map_or(true, |agent| agent.archived())
            });
        if asker_gone {
            format!("Card `{id}` closed unanswered: the agent that asked it was removed. Late answers are refused.")
        } else if pending.answer_wake.is_some() {
            format!("Card `{id}` closed unanswered: its asker withdrew it or its Room ended. Late answers are refused.")
        } else {
            format!("Approval `{id}` withdrawn because its turn or agent ended, or its caller closed. Late answers are refused.")
        }
    }
}

impl KernelRuntimeState {
    pub fn close_provider_decisions_for_shutdown(&self) -> Result<(), DaemonError> {
        // Mark shutdown before withdrawing decisions so unwinding waiters/dispatches do not
        // misclassify shutdown teardown as a normal refusal or write stale receipts.
        self.mark_shutting_down();
        let _mutation = self
            .owned
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        let closed = &self.owned.provider_decisions_closed;
        if *closed.borrow() {
            return Ok(());
        }
        // Keep admission locked until turn interruption is recorded and the old
        // responders are withdrawn. Then release workers still delivering a card.
        let sessions = self.owned.session_store.read().list_sessions();
        let result = sessions.iter().try_for_each(|session| {
            self.owned.withdraw_agent_interactions_locked(
                session.id(),
                None,
                InteractionWithdrawal::KernelShutdown,
            )
        });
        closed.send_replace(true);
        result
    }

    pub async fn wait_for_provider_decisions_closed(&self) {
        let mut closed = self.owned.provider_decisions_closed.subscribe();
        let _ = closed.wait_for(|closed| *closed).await;
    }

    pub fn capture_native_interaction_origin(
        &self,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
    ) -> Option<crate::session::NativeInteractionOrigin> {
        self.owned
            .capture_native_interaction_origin(session_id, agent_id, run_id)
    }
}

impl super::super::pending_runtime_state::PendingWorkerInteractionLifetime {
    fn unobserved_startup_permission(&self) -> bool {
        self.startup_permission
            && !self
                .binding_observed
                .load(std::sync::atomic::Ordering::Relaxed)
    }
}
