// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::runtime::native_interaction_bridge::CodexApprovalRequest;

enum InteractionSource<'a> {
    Local,
    CodexWorkspaceApproval(&'a CodexApprovalRequest),
    Forwarded(&'a crate::transport::relay_peer::RemoteNativeInteractionContext),
}

impl KernelRuntimeOwnedState {
    pub fn register_runtime_interaction(
        &self,
        request: super::card_registry::InteractionRequest,
        session_id: &str,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        kernel_operation_owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        terminal_credential_owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.register_interaction(
            request,
            session_id,
            responder,
            kernel_operation_owner,
            terminal_credential_owner,
            forwarding.map_or(InteractionSource::Local, InteractionSource::Forwarded),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn register_runtime_interaction_with_handover(
        &self,
        request: super::card_registry::InteractionRequest,
        session_id: &str,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        kernel_operation_owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        terminal_credential_owner: Option<&str>,
        waiting_tool_call: Option<super::super::WaitingToolCallRegistration>,
    ) -> Result<(), DaemonError> {
        self.register_interaction(
            request,
            session_id,
            responder,
            kernel_operation_owner,
            terminal_credential_owner,
            forwarding.map_or(InteractionSource::Local, InteractionSource::Forwarded),
            waiting_tool_call,
        )
    }

    pub fn register_codex_workspace_approval(
        &self,
        request: super::card_registry::InteractionRequest,
        session_id: &str,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        approval: &CodexApprovalRequest,
    ) -> Result<(), DaemonError> {
        self.register_interaction(
            request,
            session_id,
            responder,
            None,
            None,
            InteractionSource::CodexWorkspaceApproval(approval),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn register_interaction(
        &self,
        request: super::card_registry::InteractionRequest,
        session_id: &str,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        kernel_operation_owner: Option<&str>,
        terminal_credential_owner: Option<&str>,
        source: InteractionSource<'_>,
        waiting_tool_call: Option<super::super::WaitingToolCallRegistration>,
    ) -> Result<(), DaemonError> {
        let (forwarding, codex_approval) = match source {
            InteractionSource::Forwarded(context) => (Some(context), None),
            InteractionSource::CodexWorkspaceApproval(request) => (None, Some(request)),
            InteractionSource::Local => (None, None),
        };
        let super::card_registry::InteractionRequest(kind, interaction) = request;
        let interaction = kind.present(interaction);
        if kind.is_card() {
            super::card_registry::require_registered_type(&interaction)?;
        }
        let _admission = self.begin_managed_activity_admission()?;
        self.sweep_stale_task_owner_interactions()?;
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        if interaction.native_origin().is_some() && *self.provider_decisions_closed.borrow() {
            return Err(interaction_error(
                "The kernel is stopping. Retry after it starts again.",
            ));
        }
        self.pending_interactions.prune_abandoned_kernel_owners();
        if kernel_operation_owner.is_some() {
            self.reclaim_kernel_decisions_locked(false);
        }
        if !interaction.valid_subject()
            || interaction.id().trim().is_empty()
            || interaction.id().len() > 128
            || interaction.id().chars().any(char::is_control)
        {
            return Err(interaction_error("Invalid interaction identity"));
        }
        // Only a kernel decision may ask for the passkey; an agent's question
        // must never prompt the human for it. A card payment the kernel raises
        // in the asking agent's Room is the kernel's own decision.
        let payment = super::super::vault_use::is_vault_payment_decision(interaction.id())
            && interaction.payment().is_some();
        if interaction.agent_id().is_some()
            && !payment
            && interaction
                .choices()
                .iter()
                .any(crate::session::RuntimeInteractionChoice::requires_passkey)
        {
            return Err(interaction_error(
                "Only kernel decisions can require the Chariox passkey",
            ));
        }
        if session_id.is_empty() {
            if forwarding.is_some() || terminal_credential_owner.is_some() {
                return Err(interaction_error("Invalid unattached decision authority"));
            }
            return self.register_user_domain_interaction(
                kind,
                interaction,
                responder,
                kernel_operation_owner,
            );
        }
        if session_id == crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE {
            if interaction.kernel_operation_id().is_some_and(|id| {
                id.starts_with(crate::runtime::state::calls_runtime::CALL_OPERATION_PREFIX)
                    || id.starts_with(
                        crate::runtime::state::device_runtime::BLUETOOTH_PAIR_OPERATION,
                    )
            }) {
                return self.register_kernel_wide_call_interaction(
                    kind,
                    interaction,
                    responder,
                    kernel_operation_owner,
                    forwarding,
                    terminal_credential_owner,
                );
            }
            if interaction.kernel_operation_id().is_some_and(|id| {
                id.starts_with(crate::runtime::client_app_view_confirm::REMOTE_ASSISTANT_OPERATION)
            }) {
                return self.register_kernel_wide_app_interaction(
                    kind,
                    interaction,
                    responder,
                    kernel_operation_owner,
                    forwarding,
                    terminal_credential_owner,
                );
            }
            if interaction.kernel_operation_id().is_some_and(|id| {
                id.starts_with(crate::device::connectivity_guard::DEVICE_GUARD_OPERATION_PREFIX)
            }) {
                return self.register_kernel_wide_device_interaction(
                    kind,
                    interaction,
                    responder,
                    kernel_operation_owner,
                    forwarding,
                    terminal_credential_owner,
                );
            }
            if interaction
                .kernel_operation_id()
                .is_some_and(|id| id.starts_with(crate::runtime::state::VAULT_SECRET_OPERATION))
            {
                return self.register_kernel_wide_secret_interaction(
                    kind,
                    interaction,
                    responder,
                    kernel_operation_owner,
                    forwarding,
                    terminal_credential_owner,
                );
            }
            return self.register_kernel_wide_access_interaction(
                kind,
                interaction,
                responder,
                kernel_operation_owner,
                forwarding,
                terminal_credential_owner,
            );
        }
        if let Some(task_id) = interaction.asking_task_id() {
            let wake = self
                .durable_state_store
                .agent_wake(interaction.id())?
                .ok_or_else(|| interaction_error("Async question has no admitted wake"))?;
            if wake.kind != super::super::interaction_wake::KIND
                || wake.task_id != task_id
                || wake.room_id != session_id
                || interaction.agent_id() != Some(wake.agent_id.as_str())
                || !matches!(wake.state.as_str(), "starting" | "running")
                || serde_json::to_value(&interaction).ok().as_ref() != Some(&wake.detail)
            {
                return Err(interaction_error(
                    "Async question does not match its admitted wake",
                ));
            }
        }
        // Kernel action cards keep their human authority and also belong to
        // the requesting agent's exact prompt/run.
        let lifetime_agent = interaction.agent_id().or_else(|| {
            interaction
                .native_origin()
                .and(interaction.related_agent_id())
        });
        // The agent a card brings back is whichever one it concerns, with or without prompt-lifetime authority.
        let concerned_agent = interaction
            .agent_id()
            .or(interaction.related_agent_id())
            .map(str::to_owned);
        // Resolve agent identity before taking the session write guard; session
        // updates must not acquire the agent store in the opposite lock order.
        let mut remote_binding = None;
        if let Some(agent_id) = lifetime_agent {
            let agent = self.agent_store.get_agent(agent_id)?;
            remote_binding = agent.remote_execution().cloned();
            if agent.session_id() != session_id {
                return Err(DaemonError::AgentNotInSession {
                    session_id: session_id.into(),
                    agent_id: agent_id.into(),
                });
            }
        }
        // The Vault unlock card belongs to the Room, not to the turn that first needed the
        // Vault: it keeps waiting for the person after that turn ends.
        let vault_unlock_card = interaction
            .choices()
            .iter()
            .any(|choice| choice.vault_unlock().is_some());
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(session_id)?.clone();
        if terminal_credential_owner.is_some_and(|owner| {
            owner != session.owner_user_id()
                || kernel_operation_owner.is_some()
                || interaction.agent_id().is_none()
                || !match interaction.timeout_sec() {
                    Some(seconds) => (1..=3600).contains(&seconds),
                    // The Vault unlock card waits for as long as the person needs.
                    None => vault_unlock_card,
                }
        }) {
            return Err(interaction_error("Invalid terminal credential prompt"));
        }
        // An agent's question to the owner is a blocked task's decision with a reply box;
        // an App folder request is a kernel choice card with a folder-path reply box;
        // every other kernel decision is a permission.
        let is_folder_request = interaction.folder_request().is_some()
            && interaction.id().starts_with("app_folder_request_")
            && interaction.card_type() == "card_action";
        let is_question = (super::super::agent_task_owner_interactions::is_blocked_task_decision(
            interaction.id(),
        ) || is_folder_request)
            && interaction.kind() == crate::session::RuntimeInteractionKind::Choice;
        match (interaction.agent_id(), kernel_operation_owner) {
            (Some(_), None) => {}
            (None, Some(owner)) if interaction.kernel_operation_id().is_some() => {
                if !self.is_room_member(&session, owner)
                    || interaction.kind()
                        != if is_question {
                            crate::session::RuntimeInteractionKind::Choice
                        } else {
                            crate::session::RuntimeInteractionKind::Permission
                        }
                    || interaction.default_on_timeout().is_some()
                    || interaction.custom_choice().is_some() != is_question
                    || !match interaction.timeout_sec() {
                        Some(seconds) => {
                            seconds >= 1
                                && (seconds <= 3600
                                    || interaction
                                        .kernel_operation_id()
                                        .is_some_and(|id| id.starts_with("access-")))
                        }
                        // An App install or folder request waits for its owner for as long as it takes;
                        // so does a blocked task's decision and a usage limit's.
                        None => interaction.app_install().is_some()
                            || is_folder_request
                            || (super::super::agent_task_owner_interactions::is_blocked_task_decision(
                                interaction.id(),
                            ) || super::super::usage_limit_interactions::is_usage_limit_decision(
                                interaction.id(),
                            ) || super::super::provider_stall::is_provider_stall_decision(
                                &interaction,
                            ) || super::super::agent_deadline_status::is_deadline_status(
                                interaction.id(),
                            )) && interaction.kernel_operation_id() == Some(interaction.id()),
                    }
                {
                    return Err(interaction_error("Invalid kernel operation decision"));
                }
            }
            _ => {
                return Err(interaction_error(
                    "Interaction subject does not match its registration authority",
                ));
            }
        }
        // MP-11: bind both review forms to the enrolled human, while leaving
        // every other credential/operation owner and session membership intact.
        let review_owner =
            if super::super::owner_context_review::is_owner_context_review(&interaction) {
                if kernel_operation_owner.or(terminal_credential_owner)
                    != Some(session.owner_user_id())
                {
                    return Err(interaction_error("Copy review requires the session owner"));
                }
                Some(self.owner_context_review_owner(session.owner_user_id()))
            } else {
                None
            };
        let kernel_operation_owner =
            kernel_operation_owner.map(|owner| review_owner.as_deref().unwrap_or(owner));
        let terminal_credential_owner =
            terminal_credential_owner.map(|owner| review_owner.as_deref().unwrap_or(owner));
        // MP-08 / MP-10 / MP-11: a restart or cancelled launch can leave a
        // projected Vault card without a responder. Retire only an abandoned
        // Vault card for this subject; never replace a live decision.
        if let Some(owner) =
            terminal_credential_owner.filter(|_| interaction.id().starts_with("vault-unlock-"))
        {
            let mut pending = self.pending_interactions.write();
            let abandoned = session
                .active_interactions()
                .iter()
                .filter(|existing| {
                    existing.subject() == interaction.subject()
                        && existing.id().starts_with("vault-unlock-")
                        && pending.get(existing.id()).is_none_or(|entry| {
                            !entry.belongs_to(&self.session_store)
                                || (entry.terminal_credential_owner.as_deref() == Some(owner)
                                    && entry.nobody_waits())
                        })
                })
                .map(|existing| existing.id().to_owned())
                .collect::<Vec<_>>();
            for id in abandoned {
                if let Some(previous) = session.remove_active_interaction(&id) {
                    self.publish_outside_interaction(
                        session_id,
                        &previous,
                        InteractionPhase::cancelled(),
                    )?;
                }
                if pending
                    .get(&id)
                    .is_some_and(|entry| entry.belongs_to(&self.session_store))
                {
                    pending.remove(&id);
                }
            }
        }
        // A kernel decision nobody waits for any more does not block its
        // subject: the new request supersedes it. The pump's sweep times such
        // decisions out too, but a registration must not depend on it having
        // run first, and a decision restored after a restart has no pending
        // entry, so no sweep ever sees it and no one can ever resolve it.
        if let Some(owner) = kernel_operation_owner {
            let mut pending = self.pending_interactions.write();
            let superseded = session
                .active_interactions()
                .iter()
                .filter(|existing| {
                    existing.kernel_operation_id().is_some()
                        && existing.subject() == interaction.subject()
                        && pending.get(existing.id()).is_none_or(|entry| {
                            entry.kernel_operation_owner.as_deref() == Some(owner)
                                && entry.nobody_waits()
                        })
                })
                .map(|existing| existing.id().to_owned())
                .collect::<Vec<_>>();
            for id in &superseded {
                if let Some(previous) = session.remove_active_interaction(id) {
                    self.publish_outside_interaction(
                        session_id,
                        &previous,
                        InteractionPhase::cancelled(),
                    )?;
                }
                pending.remove(id);
            }
            if !superseded.is_empty() {
                // This cleanup is definitive even when the new admission is refused below.
                sessions.restore_session(session.clone());
            }
            drop(pending);
        }
        // Where the user sees a card is the kernel's: a restored question is the same question
        // whichever panel lists it.
        if session.active_interactions().iter().any(|existing| {
            (existing.id() == interaction.id()
                && existing.clone().shown_in(None) != interaction.clone().shown_in(None))
                || (existing.subject() == interaction.subject()
                    && existing.asking_task_id().is_none()
                    && interaction.asking_task_id().is_none())
        }) || self
            .pending_interactions
            .write()
            .contains_key(interaction.id())
        {
            return Err(interaction_error(super::INTERACTION_ALREADY_PENDING));
        }
        let agent_lifetime = lifetime_agent.map(|agent_id| {
            if interaction.asking_task_id().is_some() || vault_unlock_card {
                return super::super::PendingAgentInteractionLifetime {
                    agent_id: agent_id.into(),
                    prompt_id: None,
                    native_turn_id: None,
                    provider_run_id: None,
                    worker: None,
                };
            }
            if let Some(origin) = interaction.native_origin() {
                use crate::session::NativeInteractionOrigin;
                let (mut prompt_id, native_turn_id) = match origin {
                    NativeInteractionOrigin::Prompt { prompt_id, .. } => {
                        (Some(prompt_id.clone()), None)
                    }
                    NativeInteractionOrigin::NativeTurn { native_turn_id, .. } => {
                        (None, Some(native_turn_id.clone()))
                    }
                    NativeInteractionOrigin::ProviderStartup { .. } => (None, None),
                };
                let worker = forwarding.map(|context| {
                    super::super::pending_runtime_state::PendingWorkerInteractionLifetime {
                        leased_agent_id: context.leased_agent_id.clone(),
                        execution_lease_id: remote_binding
                            .as_ref()
                            .map(|remote| remote.execution_lease_id.clone())
                            .unwrap_or_default(),
                        provider_run_id: context.worker_provider_run_id.clone(),
                        startup_permission: interaction.kind()
                            == crate::session::RuntimeInteractionKind::Permission
                            && matches!(origin, NativeInteractionOrigin::ProviderStartup { .. }),
                        binding_observed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                            // MP-08 / MP-10 / MP-11: Kernel choices raised by
                            // an idle worker need an already live run. Active
                            // dispatches and native startup permissions retain
                            // the pre-ACK allowance.
                            interaction.kind()
                                != crate::session::RuntimeInteractionKind::Permission
                                && matches!(
                                    origin,
                                    NativeInteractionOrigin::ProviderStartup { .. }
                                )
                                && self
                                    .prompt_state_owner
                                    .active_prompt_for_agent(&session, agent_id)
                                    .is_none(),
                        )),
                    }
                });
                // Startup dialogs can precede the dispatch ACK and even the worker
                // prompt registration. Fence that launch to its pending home dispatch.
                if worker.is_some()
                    && matches!(origin, NativeInteractionOrigin::ProviderStartup { .. })
                {
                    prompt_id = forwarding
                        .and_then(|context| context.home_prompt_id.clone())
                        .or_else(|| {
                            self.prompt_state_owner
                                .active_prompt_for_agent(&session, agent_id)
                                .filter(|prompt| prompt.delivery_pending())
                                .map(|prompt| prompt.id().to_owned())
                        });
                }
                return super::super::PendingAgentInteractionLifetime {
                    agent_id: agent_id.into(),
                    prompt_id,
                    native_turn_id,
                    provider_run_id: worker.is_none().then(|| origin.provider_run_id().into()),
                    worker,
                };
            }
            let prompt_id = self
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .map(|prompt| prompt.id().to_owned());
            let provider_run_id = self
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .filter(|run| run.state() == crate::provider::ProviderRunState::Running)
                .map(|run| run.id().to_owned());
            let native_turn_id = if prompt_id.is_none() {
                provider_run_id
                    .as_deref()
                    .and_then(|id| self.active_turns.get(id))
                    .map(|turn| turn.prompt_id)
            } else {
                None
            };
            super::super::PendingAgentInteractionLifetime {
                agent_id: agent_id.into(),
                prompt_id,
                native_turn_id,
                provider_run_id,
                worker: None,
            }
        });
        // Protocol 403: a decision that needs the passkey is also a popup on
        // every terminal of its owner.
        let passkey_prompt = super::super::passkey_prompts::passkey_prompt(
            &session,
            &interaction,
            crate::session::unix_epoch_ms(),
        )?;
        let mut pending = super::super::PendingInteraction {
            checking_answer: Default::default(),
            waiting_tool_call,
            codex_approval_transfer: codex_approval.map(|request| request.transfer.clone()),
            goal_approval: None,
            async_task_id: interaction.asking_task_id().map(str::to_owned),
            answer_wake: interaction
                .asking_task_id()
                .map(|_| interaction.id().to_owned()),
            kernel_wide_interaction: None,
            agent_lifetime,
            session_id: session_id.into(),
            session_store_identity: self.session_store.weak_identity(),
            user_domain_interaction: None,
            kernel_operation_owner: kernel_operation_owner.map(str::to_owned),
            terminal_credential_owner: terminal_credential_owner.map(str::to_owned),
            // A card payment ends at its own deadline like a kernel operation; its popup lives as
            // long as the card.
            kernel_operation_deadline: (kernel_operation_owner.is_some() || payment)
                .then(|| interaction.timeout_sec())
                .flatten()
                .map(|seconds| std::time::Instant::now() + std::time::Duration::from_secs(seconds)),
            passkey_prompt: passkey_prompt.clone(),
            holder: super::super::DecisionHolder::User,
            holder_tenure: 0,
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
        };
        let adopted = codex_approval.and_then(|request| request.adopted.as_ref());
        if let Some(adopted) = adopted {
            pending.holder = adopted
                .holder_agent_id
                .as_deref()
                .filter(|holder| self.holder_may_answer(&sessions, &pending, &interaction, holder))
                .map_or(super::super::DecisionHolder::User, |holder| {
                    super::super::DecisionHolder::Agent(holder.to_string())
                });
            // The previous holder's delivery was closed at shutdown.
            pending.holder_tenure = adopted.holder_tenure.saturating_add(1);
        } else {
            pending.holder = self.decision_holder_at_raise(&sessions, &pending, &interaction);
            // Registered again after a restart, a question keeps the holder it was handed to.
            if let Some((holder, tenure)) =
                self.restored_decision_holder(&sessions, &pending, &interaction)?
            {
                pending.holder = holder;
                pending.holder_tenure = tenure;
            }
        }
        // Card placement follows the decision holder's Room. A status belongs to the
        // affected agent; its presentation does not change the holder or parent delivery.
        let shown_in = if kind.is_card() {
            self.decision_shown_in(session_id, &interaction)
        } else {
            interaction
                .agent_id()
                .or(interaction.related_agent_id())
                .map(str::to_owned)
        };
        let interaction = interaction.shown_in(shown_in);
        let worker_live = pending.agent_lifetime.as_ref().is_none_or(|lifetime| {
            self.worker_interaction_binding_is_live(lifetime, remote_binding.as_ref(), &session)
        });
        let Ok(card) =
            self.admit_room_interaction(kind, interaction, &pending, &session, worker_live)
        else {
            if let Some(sender) = pending
                .responder
                .lock()
                .expect("interaction responder")
                .take()
            {
                let _ = sender.send(super::super::PendingInteractionResolution {
                    status: "timed_out",
                    choice_id: None,
                    reply: None,
                    withdrawn: false,
                    files: Vec::new(),
                    site_login: false,
                });
            }
            return Ok(());
        };
        let interaction = super::card_registry::interaction_presentation(&card);
        if let Some(adopted) = adopted {
            pending.goal_approval = adopted.goal.clone();
        } else if pending.terminal_credential_owner.is_none()
            && pending.kernel_operation_owner.is_none()
        {
            pending.goal_approval = self.begin_goal_native_approval(
                session_id,
                interaction,
                pending.agent_lifetime.as_ref(),
            )?;
        }
        if let Err(error) = self.publish_outside_interaction(
            session_id,
            interaction,
            InteractionPhase::Pending(&pending),
        ) {
            self.answer_goal_native_approval(pending.goal_approval.as_ref())?;
            return Err(error);
        }
        let interaction = interaction.clone();
        session.add_active_interaction(card);
        let identity = pending.responder.clone();
        if passkey_prompt.is_some() {
            self.passkey_prompts
                .forget_answered(session_id, interaction.id());
        }
        self.pending_interactions
            .write()
            .insert(interaction.id().into(), pending);
        if passkey_prompt.is_some() {
            self.passkey_prompts.record_change();
        }
        sessions.restore_session(session);
        drop(sessions);
        activity_mutation.record();
        // A visible card or error brings its agent back. Hidden recovery bookkeeping creates no UI row.
        if let Some(agent_id) = concerned_agent.as_deref().filter(|id| {
            kind.is_visible()
                && self
                    .agent_store
                    .get_agent(id)
                    .is_ok_and(|a| a.session_id() == session_id)
        }) {
            if let Err(error) = self.unhide_agent(agent_id) {
                crate::logging::error_with_fields(
                    "kernel.agents",
                    "a hidden agent's decision could not bring it back",
                    serde_json::json!({ "agent_id": agent_id, "error": error.to_string() }),
                );
            }
        }
        if let Err(error) = self.session_snapshot(session_id) {
            let mut pending = self.pending_interactions.write();
            if pending
                .get(interaction.id())
                .is_some_and(|current| std::sync::Arc::ptr_eq(&current.responder, &identity))
            {
                pending.remove(interaction.id());
            }
            drop(pending);
            // Projection can fail after publication (for example when the
            // durable writer is fenced). Remove only this failed registration,
            // under the same session authority; preserve intervening changes.
            let mut sessions = self.session_store.write();
            if let Ok(mut session) = sessions.get_session(session_id) {
                if session
                    .active_interactions()
                    .iter()
                    .any(|current| current == &interaction)
                {
                    session.remove_active_interaction(interaction.id());
                    if self
                        .publish_outside_interaction(
                            session_id,
                            &interaction,
                            InteractionPhase::cancelled(),
                        )
                        .is_err()
                    {
                        crate::logging::error_with_fields(
                            "kernel.events",
                            "failed interaction registration could not publish its withdrawal",
                            serde_json::json!({}),
                        );
                    }
                    sessions.restore_session(session);
                }
            }
            if passkey_prompt.is_some() {
                self.passkey_prompts.record_change();
            }
            return Err(error);
        }
        self.terminal_stream
            .notify_terminal_projection_change(session_id);
        Ok(())
    }

    /// Re-attaches a waiting blocking card handed over across a planned hot reload (`SIGUSR2`),
    /// restoring the registered card into the session only if the pre-exec snapshot had not
    /// persisted it yet.
    #[cfg(unix)]
    pub fn adopt_waiting_tool_call_interaction(
        &self,
        call: &super::super::WaitingToolCallHandover,
        registration: super::super::WaitingToolCallRegistration,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
    ) -> Option<super::super::PendingInteraction> {
        let Ok(_mutation) = self.pending_interactions.mutation.lock() else {
            return None;
        };
        let mut sessions = self.session_store.write();
        let Ok(mut session) = sessions.get_session(&call.session_id) else {
            return None;
        };
        if session.status() == crate::session::SessionStatus::Ended {
            return None;
        }
        let mut restored_card = false;
        if !session
            .active_interactions()
            .iter()
            .any(|existing| existing.id() == call.interaction_id)
        {
            let Ok(card) = super::card_registry::admit_restored_card(call.interaction.clone())
            else {
                return None;
            };
            session.add_active_interaction(card);
            sessions.restore_session(session.clone());
            restored_card = true;
        }
        let passkey_prompt = super::super::passkey_prompts::passkey_prompt(
            &session,
            &call.interaction,
            crate::session::unix_epoch_ms(),
        )
        .ok()
        .flatten();
        let agent_lifetime =
            call.agent_id
                .clone()
                .map(|agent_id| super::super::PendingAgentInteractionLifetime {
                    agent_id,
                    prompt_id: call.prompt_id.clone(),
                    native_turn_id: call.native_turn_id.clone(),
                    provider_run_id: call.provider_run_id.clone(),
                    worker: None,
                });
        let kernel_operation_deadline = call
            .kernel_operation_owner
            .as_ref()
            .and(call.deadline_unix_ms)
            .map(|deadline_ms| {
                let remaining_ms = deadline_ms.saturating_sub(crate::session::unix_epoch_ms());
                std::time::Instant::now() + std::time::Duration::from_millis(remaining_ms)
            });
        let mut pending = super::super::PendingInteraction {
            goal_approval: call.goal_approval.clone(),
            codex_approval_transfer: None,
            async_task_id: None,
            answer_wake: None,
            kernel_wide_interaction: None,
            session_id: call.session_id.clone(),
            user_domain_interaction: None,
            session_store_identity: self.session_store.weak_identity(),
            agent_lifetime,
            kernel_operation_owner: call.kernel_operation_owner.clone(),
            terminal_credential_owner: None,
            kernel_operation_deadline,
            passkey_prompt: passkey_prompt.clone(),
            holder: super::super::DecisionHolder::User,
            holder_tenure: call.holder_tenure,
            responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
            checking_answer: Default::default(),
            waiting_tool_call: Some(registration),
        };
        if let Some(holder_id) = call.holder_agent_id.as_deref() {
            if self.holder_may_answer(&sessions, &pending, &call.interaction, holder_id) {
                pending.holder = super::super::DecisionHolder::Agent(holder_id.to_owned());
            }
        }
        if passkey_prompt.is_some() {
            self.passkey_prompts
                .forget_answered(&call.session_id, &call.interaction_id);
        }
        self.pending_interactions
            .write()
            .insert(call.interaction_id.clone(), pending.clone());
        if passkey_prompt.is_some() {
            self.passkey_prompts.record_change();
        }
        drop(sessions);
        if restored_card {
            let _ = self.session_snapshot(&call.session_id);
            self.terminal_stream
                .notify_terminal_projection_change(&call.session_id);
        }
        Some(pending)
    }
}
