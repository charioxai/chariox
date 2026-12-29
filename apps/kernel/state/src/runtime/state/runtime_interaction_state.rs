// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use tokio::sync::oneshot;

use super::*;

/// The agent that answered, with the relationship used for the audit record.
pub enum AgentDecisionAnswer<'a> {
    Parent {
        holder: &'a str,
        child: &'a str,
    },
    RoomAgent {
        agent: &'a str,
        room: &'a str,
    },
    /// An external agent answering for the person, by name.
    ForPerson {
        agent: &'a str,
    },
}

impl KernelRuntimeState {
    pub fn update_forwarded_provider_login_interaction(
        &self,
        session_id: &str,
        agent_id: &str,
        interaction_id: &str,
        login: Option<crate::session::RuntimeProviderLogin>,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let interaction = session
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == interaction_id);
        if !interaction_id.starts_with("provider-auth-recovery:")
            || interaction.is_some_and(|interaction| interaction.agent_id() != Some(agent_id))
        {
            return Err(DaemonError::LocalTransport {
                operation: "update provider login interaction",
                message: "login interaction binding mismatch".into(),
            });
        }
        match login {
            Some(login) => {
                self.owned
                    .update_provider_login_interaction(session_id, interaction_id, login)
            }
            None => self
                .owned
                .timeout_runtime_interaction(session_id, interaction_id),
        }
    }

    pub async fn update_provider_login_interaction(
        &self,
        session_id: &str,
        agent_id: &str,
        interaction_id: &str,
        login: Option<crate::session::RuntimeProviderLogin>,
    ) -> Result<(), DaemonError> {
        if let Some((config, home_kernel_id, context, _)) = self
            .leased_interaction_home_target(session_id, agent_id, None)
            .await?
        {
            // Worker to home: the route the interaction itself was created on.
            let response = self
                .send_worker_home_runtime_request(
                    &config,
                    &home_kernel_id,
                    RelayPeerRequest::UpdateNativeInteraction {
                        context,
                        interaction_id: interaction_id.into(),
                        login,
                    },
                    Duration::from_secs(20),
                )
                .await?;
            return match response {
                crate::transport::relay_peer::RelayPeerResponse::NativeInteractionUpdated {} => {
                    Ok(())
                }
                _ => Err(DaemonError::LocalTransport {
                    operation: "update provider login interaction",
                    message: "unexpected interaction update response".into(),
                }),
            };
        }
        self.update_forwarded_provider_login_interaction(
            session_id,
            agent_id,
            interaction_id,
            login,
        )
    }

    /// MP-08 / MP-10 / MP-11: a leased worker agent's kernel interaction
    /// (utility review, Vault input, provider login) is answered in the home
    /// session. Bind to the current turn when present, or to the live provider
    /// run for an idle review. The home withdraws it when that binding ends.
    pub async fn leased_interaction_home_target(
        &self,
        session_id: &str,
        agent_id: &str,
        origin: Option<&crate::session::NativeInteractionOrigin>,
    ) -> Result<
        Option<(
            crate::config::DaemonConfig,
            String,
            crate::transport::relay_peer::RemoteNativeInteractionContext,
            crate::session::NativeInteractionOrigin,
        )>,
        DaemonError,
    > {
        let origin = match origin {
            Some(origin) => origin.clone(),
            None => {
                let Some(origin) = self
                    .owned
                    .provider_store
                    .get_run_for_agent(session_id, agent_id)
                    .and_then(|run| {
                        if run.state() != crate::provider::ProviderRunState::Running {
                            return None;
                        }
                        Some(
                            self.capture_native_interaction_origin(session_id, agent_id, run.id())
                                .unwrap_or_else(|| {
                                    crate::session::NativeInteractionOrigin::ProviderStartup {
                                        provider_run_id: run.id().into(),
                                    }
                                }),
                        )
                    })
                else {
                    return Ok(None);
                };
                origin
            }
        };
        Ok(self
            .remote_native_interaction_context(session_id, agent_id, &origin)
            .await?
            .map(|(config, home_kernel_id, context)| (config, home_kernel_id, context, origin)))
    }

    pub async fn create_runtime_interaction(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        // Carry the factory's exact presentation across a lease; the home still validates admission.
        let interaction = kind.present(interaction);
        // MP-08 / MP-10 / MP-11: Leased utility reviews and Vault input belong
        // to the home session, using the same bridge as provider-native approval.
        let agent_id = interaction.agent_id().map(str::to_owned);
        if let Some(agent_id) = agent_id {
            if let Some((config, home_kernel_id, context, origin)) = self
                .leased_interaction_home_target(session_id, &agent_id, interaction.native_origin())
                .await?
            {
                let interaction = interaction.with_native_origin(Some(origin));
                let (mut tx, rx) = oneshot::channel();
                let timeout = Duration::from_secs(
                    interaction.timeout_sec().unwrap_or(900).saturating_add(15),
                );
                let file_request = interaction.file_request().cloned();
                let worker_session_id = session_id.to_string();
                let worker_agent_id = agent_id.clone();
                let runtime = self.clone();
                tokio::spawn(async move {
                    let response = tokio::select! {
                        biased;
                        _ = tx.closed() => return,
                        response = runtime.send_worker_home_runtime_request(
                            &config, &home_kernel_id,
                            RelayPeerRequest::ForwardNativeTurnInteraction {context, interaction}, timeout,
                        ) => response,
                    };
                    if let Ok(RelayPeerResponse::NativeInteractionResolved { resolution }) =
                        response
                    {
                        let status = match resolution.status.as_str() {
                            "answered" => "answered",
                            "unavailable" => "unavailable",
                            "interrupted_by_restart" => {
                                super::runtime_interaction_owned_state::RESTART_INTERRUPTED_STATUS
                            }
                            _ => "timed_out",
                        };
                        let files = if !resolution.files.is_empty() {
                            match file_request.as_ref().map(|req| {
                                runtime.materialize_validated_interaction_files(
                                    &worker_session_id,
                                    &worker_agent_id,
                                    req,
                                    &resolution.files,
                                )
                            }) {
                                Some(Ok(delivered)) => delivered,
                                Some(Err(error)) => {
                                    crate::logging::error_with_fields(
                                        "runtime.interaction",
                                        "failed to materialize forwarded interaction files on worker",
                                        serde_json::json!({"error": error.to_string()}),
                                    );
                                    Vec::new()
                                }
                                None => Vec::new(),
                            }
                        } else {
                            Vec::new()
                        };
                        let _ = tx.send(PendingInteractionResolution {
                            status,
                            choice_id: resolution.choice_id,
                            reply: resolution.reply,
                            withdrawn: resolution.withdrawn,
                            files,
                        });
                    }
                });
                return Ok(rx);
            }
        }
        self.create_runtime_interaction_with_forwarding(kind, session_id, interaction, None)
            .await
    }

    pub async fn create_runtime_interaction_with_handover(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        waiting_tool_call: super::WaitingToolCallRegistration,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        let interaction = kind.present(interaction);
        self.create_agent_interaction(
            kind,
            session_id,
            interaction,
            None,
            None,
            Some(waiting_tool_call),
        )
        .await
    }

    pub async fn create_runtime_interaction_with_forwarding(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        let watch_browser = forwarding.is_some() && interaction.view().is_some();
        let receiver = self
            .create_agent_interaction(kind, session_id, interaction, forwarding, None, None)
            .await?;
        if watch_browser {
            self.resume_browser_region_cards();
        }
        Ok(receiver)
    }

    pub async fn create_codex_workspace_approval(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        request: &crate::runtime::native_interaction_bridge::CodexApprovalRequest,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        self.create_agent_interaction(kind, session_id, interaction, None, Some(request), None)
            .await
    }

    async fn create_agent_interaction(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        codex_approval: Option<&crate::runtime::native_interaction_bridge::CodexApprovalRequest>,
        waiting_tool_call: Option<super::WaitingToolCallRegistration>,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        let agent_id = interaction
            .agent_id()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "create runtime interaction",
                message: "Agent interaction requires an agent subject".into(),
            })?
            .to_owned();
        if let Some(refused) = self
            .refuse_run_step_interaction(session_id, &agent_id, &interaction)
            .await?
        {
            return Ok(refused);
        }
        let (tx, rx) = oneshot::channel();
        let event_interaction = interaction.clone();
        if let Some(request) = codex_approval {
            self.owned.register_codex_workspace_approval(
                crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                    kind,
                    interaction,
                ),
                session_id,
                tx,
                request,
            )?;
        } else {
            self.owned.register_runtime_interaction_with_handover(
                crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                    kind,
                    interaction,
                ),
                session_id,
                tx,
                None,
                forwarding,
                None,
                waiting_tool_call,
            )?;
        }
        self.announce_child_decision(session_id, event_interaction.id())
            .await?;
        // Login challenges and PTY output are human-only ephemeral state.
        if event_interaction
            .id()
            .starts_with("provider-auth-recovery:")
        {
            return Ok(rx);
        }
        let source_attachment_id =
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(event_interaction.id());
        let dispatches = self.owned.metaagent_owned_agent_event_prompt_dispatches(
            session_id,
            "runtime.interaction",
            &agent_id,
            &source_attachment_id,
            format!(
                "Runtime interaction `{}` is pending",
                event_interaction.id()
            ),
            format!(
                "Agent `{}` needs input for runtime interaction `{}`: {}",
                agent_id,
                event_interaction.id(),
                event_interaction.message()
            ),
            serde_json::json!({
                "interaction": event_interaction,
            }),
        );
        self.spawn_workflow_prompt_dispatches(dispatches);
        Ok(rx)
    }

    pub fn dismiss_choiceless_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        caller: &crate::runtime::command::KernelCaller,
    ) -> Result<(), DaemonError> {
        let user_id = crate::runtime::command::caller_user_id(caller);
        self.owned.resolve_runtime_interaction_routed(
            session_id,
            interaction_id,
            "cancel",
            None,
            Some(&user_id),
            false,
            None,
            false,
            false,
            Some(caller),
            None,
        )?;
        self.schedule_question_answer_delivery(interaction_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn resolve_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
    ) -> Result<(), DaemonError> {
        let outcome = self.owned.resolve_runtime_interaction(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            None,
            false,
        )?;
        if outcome == crate::local::InteractionOutcome::Dismissed {
            return Ok(());
        }
        self.schedule_question_answer_delivery(interaction_id)
    }

    pub fn create_terminal_credential_interaction(
        &self,
        session_id: &str,
        interaction: crate::session::RuntimeInteraction,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let (tx, rx) = oneshot::channel();
        let kind = if interaction.id().starts_with("vault-passphrase-") {
            super::InteractionSurface::named("vault_passphrase_change")
        } else {
            super::InteractionSurface::named("vault_unlock")
        };
        self.owned.register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                kind,
                interaction,
            ),
            session_id,
            tx,
            None,
            None,
            Some(session.owner_user_id()),
        )?;
        // Secret-entry and vault-management prompts go only to terminals.
        Ok(rx)
    }

    pub async fn create_kernel_operation_interaction(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        owner_user_id: &str,
        interaction: crate::session::RuntimeInteraction,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        self.create_kernel_operation_interaction_inner(
            kind,
            session_id,
            owner_user_id,
            interaction,
            None,
        )
        .await
    }

    pub async fn create_kernel_operation_interaction_with_handover(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        owner_user_id: &str,
        interaction: crate::session::RuntimeInteraction,
        waiting_tool_call: super::WaitingToolCallRegistration,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        self.create_kernel_operation_interaction_inner(
            kind,
            session_id,
            owner_user_id,
            interaction,
            Some(waiting_tool_call),
        )
        .await
    }

    async fn create_kernel_operation_interaction_inner(
        &self,
        kind: super::InteractionSurface,
        session_id: &str,
        owner_user_id: &str,
        interaction: crate::session::RuntimeInteraction,
        waiting_tool_call: Option<super::WaitingToolCallRegistration>,
    ) -> Result<oneshot::Receiver<PendingInteractionResolution>, DaemonError> {
        if interaction.kernel_operation_id().is_none() {
            return Err(DaemonError::LocalTransport {
                operation: "create kernel operation interaction",
                message: "Kernel decision requires an operation subject".into(),
            });
        }
        let (tx, rx) = oneshot::channel();
        let id = interaction.id().to_owned();
        self.owned.register_runtime_interaction_with_handover(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                kind,
                interaction,
            ),
            session_id,
            tx,
            Some(owner_user_id),
            None,
            None,
            waiting_tool_call,
        )?;
        // A person-only decision is projected to terminals, never dispatched to an agent's prompt
        // or Meta delegation tools. One an agent may hold, such as a machine acquisition, tells its holder.
        // The card is registered and answers whoever holds it. Telling its holding agent is a notice
        // the holder's next delivery repeats: the child-decision event is already stored. A holder whose
        // turn cannot start yet (publication preparation pending, account not signed in) must not fail
        // the creation of a card that is already on screen (row 717).
        if let Err(error) = self.announce_child_decision(session_id, &id).await {
            tracing::warn!(
                interaction_id = %id,
                %error,
                "the holder of a new decision could not be told yet; its next delivery will"
            );
        }
        Ok(rx)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn resolve_terminal_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.answer_terminal_runtime_interaction(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            caller_user_id,
            None,
            None,
            Some(crate::local::KernelConnectionClass::Terminal),
        )
        .await
        .map(|_| ())
    }

    /// A human terminal's answer; a critical approval also carries the
    /// passkey, or falls within the owner's remember window.
    /// `connection_class` is the answering connection's (protocol 402). An
    /// answer to a passkey prompt a terminal already answered is refused with
    /// `PASSKEY_ALREADY_ANSWERED` (protocol 403).
    #[allow(clippy::too_many_arguments)]
    pub async fn answer_terminal_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
        passkey: Option<&crate::local::ApprovalPasskey>,
        passkey_remember_minutes: Option<u32>,
        connection_class: Option<crate::local::KernelConnectionClass>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.answer_terminal_runtime_interaction_with_files(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            None,
            caller_user_id,
            passkey,
            passkey_remember_minutes,
            connection_class,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn answer_terminal_runtime_interaction_with_files(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        files: Option<&[crate::local::InteractionFileReply]>,
        caller_user_id: Option<&str>,
        passkey: Option<&crate::local::ApprovalPasskey>,
        passkey_remember_minutes: Option<u32>,
        connection_class: Option<crate::local::KernelConnectionClass>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.answer_terminal_runtime_interaction_with_files_and_username(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            None,
            files,
            caller_user_id,
            passkey,
            passkey_remember_minutes,
            connection_class,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn answer_terminal_runtime_interaction_with_files_and_username(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        username: Option<&str>,
        files: Option<&[crate::local::InteractionFileReply]>,
        caller_user_id: Option<&str>,
        passkey: Option<&crate::local::ApprovalPasskey>,
        passkey_remember_minutes: Option<u32>,
        connection_class: Option<crate::local::KernelConnectionClass>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        let agent = self.answering_agent();
        // The session passes only a person's own identity. An owner's agent driving the Room
        // through reach answers as the owner its run acts for, which the kernel set on its caller.
        let caller_user_id = caller_user_id.or_else(|| {
            agent.as_ref()?;
            self.interaction_answerer.as_ref()?.user_id.as_deref()
        });
        let card = agent
            .as_ref()
            .map(|_| self.delegated_card(caller_user_id, interaction_id))
            .transpose()?;
        if agent.is_none()
            && connection_class
                .is_some_and(|class| class != crate::local::KernelConnectionClass::Terminal)
            && (interaction_id.starts_with("capability-request-")
                || super::is_machine_acquisition_decision(interaction_id)
                || super::is_kernel_enrollment_decision(interaction_id))
            && self
                .owned
                .pending_interactions
                .write()
                .get(interaction_id)
                .is_some_and(|pending| pending.kernel_operation_owner.is_some())
        {
            return Err(crate::runtime::room_tool_admission::denied(
                "Only the owner's Chariox terminal can authorize resource acquisition",
            ));
        }
        if connection_class != Some(crate::local::KernelConnectionClass::Terminal)
            && super::messages_runtime::is_sms_send_preview_interaction_id(interaction_id)
        {
            return Err(crate::runtime::room_tool_admission::denied(
                "Only the owner's Chariox terminal can confirm sending a text message",
            ));
        }
        if connection_class
            .is_some_and(|class| class != crate::local::KernelConnectionClass::Terminal)
            && self
                .owned
                .pending_interactions
                .write()
                .get(interaction_id)
                .is_some_and(|pending| pending.terminal_credential_owner.is_some())
        {
            return Err(DaemonError::LocalTransport {
                operation: "credential interaction",
                message: "Only a Chariox terminal can answer a credential prompt".into(),
            });
        }
        if agent.is_none()
            && connection_class
                .is_some_and(|class| class != crate::local::KernelConnectionClass::Terminal)
            && self
                .owned
                .pending_interactions
                .write()
                .get(interaction_id)
                .is_some_and(|pending| pending.user_domain_interaction.is_some())
        {
            return Err(DaemonError::LocalTransport {
                operation: "runtime interaction",
                message: "Only a Chariox terminal can answer a user-domain decision".into(),
            });
        }
        // MP-11 A07: a hand-off is answered only by the owner's terminal, and
        // only with safe choices here; values use protected entry.
        if super::is_handoff_interaction_id(interaction_id) {
            if connection_class != Some(crate::local::KernelConnectionClass::Terminal)
                || custom_reply.is_some()
                || passkey.is_some()
            {
                return Err(DaemonError::LocalTransport {
                    operation: "owner hand-off",
                    message: "Only the owner's Chariox terminal can answer a hand-off".into(),
                });
            }
            return self
                .answer_handoff_choice(session_id, interaction_id, choice_id, caller_user_id)
                .map(|()| crate::local::InteractionOutcome::Answered);
        }
        let authorization = self
            .authorize_critical_approval(
                session_id,
                interaction_id,
                choice_id,
                caller_user_id,
                passkey,
                passkey_remember_minutes,
                connection_class,
            )
            .await?;
        // Row 539: a secret card's answer goes into the Vault entry it names before the card closes;
        // a refused store leaves the card open, and the agent only ever reads that it was stored.
        let (_reservation, _vault_guard, undo) = if choice_id == "secret" {
            match self
                .store_card_secret(
                    session_id,
                    interaction_id,
                    custom_reply,
                    username,
                    agent.is_some(),
                )
                .await?
            {
                Some((reservation, guard, undo)) => (Some(reservation), Some(guard), Some(undo)),
                None => (None, None, None),
            }
        } else if self
            .owned
            .pending_interactions
            .secret_store_in_progress(interaction_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "credential secret card",
                message: "The secret is being stored; answer again in a moment".into(),
            });
        } else {
            (None, None, None)
        };
        let delivered_files = match files {
            Some(files) => {
                self.materialize_interaction_files(session_id, interaction_id, choice_id, files)?
            }
            None => Vec::new(),
        };
        let resolved = self
            .owned
            .resolve_attributed_terminal_runtime_interaction_with_files_and_username(
                session_id,
                interaction_id,
                choice_id,
                custom_reply,
                username,
                delivered_files.clone(),
                caller_user_id,
                authorization.verified,
                connection_class,
                self.interaction_answerer.as_ref(),
            )
            .map_err(|error| {
                self.owned
                    .closed_interaction_error(session_id, interaction_id, error)
            });
        if resolved.is_err() {
            for file in &delivered_files {
                let _ = std::fs::remove_file(&file.path);
                if let Some(dir) = std::path::Path::new(&file.path).parent() {
                    let _ = std::fs::remove_dir(dir);
                }
            }
        }
        // A rejected answer leaves the Vault as it was, whichever path closed the card first.
        if let (Err(_), Some(undo)) = (&resolved, undo) {
            undo.restore();
        }
        let outcome = resolved?;
        self.audit_interaction_answered(
            session_id,
            interaction_id,
            choice_id,
            connection_class,
            agent
                .as_deref()
                .map(|agent| AgentDecisionAnswer::ForPerson { agent }),
        );
        // A card outside any Room has no Room to tell; its record names the agent.
        if let (Some(agent), Some(card), false) = (
            &agent,
            &card,
            session_id.is_empty()
                || session_id == crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
        ) {
            self.record_delegated_answer(session_id, agent, card, choice_id);
        }
        if outcome != crate::local::InteractionOutcome::Dismissed {
            self.schedule_question_answer_delivery(interaction_id)?;
        }
        Ok(outcome)
    }

    /// Who closed a decision and through which connection; never the reply text. An agent
    /// answer names its source room, or the child when it answered as the child's parent.
    /// The answer already took effect, so a failed record is logged, not returned.
    pub fn audit_interaction_answered(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        connection_class: Option<crate::local::KernelConnectionClass>,
        agent_answer: Option<AgentDecisionAnswer<'_>>,
    ) {
        let mut payload = serde_json::json!({
            "session_id": session_id,
            "choice_id": choice_id,
            "connection_class": connection_class,
            "at_ms": crate::session::unix_epoch_ms(),
        });
        match agent_answer {
            Some(AgentDecisionAnswer::Parent { holder, child }) => {
                payload["answered_by_agent"] = holder.into();
                payload["child_agent_id"] = child.into();
            }
            Some(AgentDecisionAnswer::RoomAgent { agent, room }) => {
                payload["answered_by_agent"] = agent.into();
                payload["answering_room_id"] = room.into();
            }
            Some(AgentDecisionAnswer::ForPerson { agent }) => {
                payload["answered_for_owner_by"] = agent.into();
            }
            None => {}
        }
        let recorded = self.owned.durable_state_store.append_event(
            "interaction.answered",
            Some(interaction_id.into()),
            payload,
        );
        if let Err(error) = recorded {
            crate::logging::error_with_fields(
                "runtime.interaction",
                "answered interaction could not be recorded",
                serde_json::json!({"error": error.to_string()}),
            );
        }
    }

    pub async fn timeout_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<(), DaemonError> {
        self.owned
            .timeout_runtime_interaction(session_id, interaction_id)
    }
}

impl KernelRuntimeState {
    async fn store_card_secret(
        &self,
        session_id: &str,
        interaction_id: &str,
        custom_reply: Option<&str>,
        username: Option<&str>,
        answered_by_agent: bool,
    ) -> Result<
        Option<(
            super::runtime_interaction_owned_state::SecretStoreReservation,
            tokio::sync::OwnedRwLockWriteGuard<()>,
            SecretUndo,
        )>,
        DaemonError,
    > {
        if session_id.is_empty() {
            return Ok(None);
        }
        // Only a card of a Room carries a secret request. A kernel-wide card (the owner's Vault request
        // for an outside agent, a Vault capture) names a scope that is no Room: its own store takes the answer.
        let Some(card) = self
            .owned
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                session
                    .active_interactions()
                    .iter()
                    .find(|card| card.id() == interaction_id)
                    .cloned()
            })
        else {
            return Ok(None);
        };
        let (Some(request), Some(custom_choice)) = (card.secret_request(), card.custom_choice())
        else {
            return Ok(None);
        };
        if answered_by_agent {
            return Err(DaemonError::LocalTransport {
                operation: "credential secret card",
                message: "Only the person can enter this secret".into(),
            });
        }
        let secret = custom_reply.ok_or_else(|| DaemonError::LocalTransport {
            operation: "credential secret card",
            message: if custom_choice.username().is_some() {
                "Enter your password."
            } else {
                "the secret is required"
            }
            .into(),
        })?;
        let stored_value = if custom_choice.username().is_some() {
            let typed_username = username.ok_or_else(|| DaemonError::LocalTransport {
                operation: "credential secret card",
                message: "Enter your username.".into(),
            })?;
            let login = crate::config::SiteLogin::new(typed_username, secret)?;
            login.canonical()
        } else {
            if username.is_some() {
                return Err(DaemonError::LocalTransport {
                    operation: "credential secret card",
                    message: "This card does not ask for a username.".into(),
                });
            }
            super::runtime_interaction_owned_state::validate_runtime_interaction_custom_reply(
                custom_choice,
                secret,
            )?;
            zeroize::Zeroizing::new(secret.to_owned())
        };
        let reservation = self
            .owned
            .reserve_secret_store(session_id, interaction_id)?;
        let user_config = self.owned.config_projection.snapshot().user_config;
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            crate::credential::load_user_credentials()?,
            &user_config.credential_vault,
        )?;
        let registry = crate::credential::CharioxCredentialRegistry::user()?;
        // The Vault lifecycle lock is held from the capture of what the entry holds, through the save, the
        // resolution and any rollback: nothing else can change the entry in between, so taking a refused
        // answer back never undoes another operation's update.
        let vault_guard = self.vault_observation_mutation_guard().await;
        let undo = SecretUndo::capture(&service, &registry, &request.credential)?;
        self.upsert_vault_credential_locked(
            &service,
            &registry,
            request.credential.clone(),
            stored_value.as_str(),
            request.overwrite,
        )
        .await?;
        Ok(Some((reservation, vault_guard, undo)))
    }

    /// Protocol 1101 (row 2409): validate, sanitize, and write private copies of files chosen by
    /// the person to answer an agent file-request card. Never accepts host paths or control chars.
    fn materialize_interaction_files(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        files: &[crate::local::InteractionFileReply],
    ) -> Result<Vec<crate::local::InteractionDeliveredFile>, DaemonError> {
        let err = |message: String| DaemonError::LocalTransport {
            operation: "respond_to_interaction_files",
            message,
        };
        if choice_id != "files" {
            return Err(err("Use choice_id `files` when supplying files.".into()));
        }
        let session = self.owned.session_store.get_session(session_id)?;
        let interaction = session
            .active_interactions()
            .iter()
            .find(|item| item.id() == interaction_id)
            .ok_or_else(|| err("interaction is not active".into()))?;
        let file_request = interaction
            .file_request()
            .ok_or_else(|| err("This card did not ask for files.".into()))?
            .clone();
        let agent_id = interaction
            .agent_id()
            .ok_or_else(|| err("File requests belong to an agent card.".into()))?
            .to_string();
        self.materialize_validated_interaction_files(session_id, &agent_id, &file_request, files)
    }

    pub fn materialize_validated_interaction_files(
        &self,
        session_id: &str,
        agent_id: &str,
        file_request: &crate::session::RuntimeInteractionFileRequest,
        files: &[crate::local::InteractionFileReply],
    ) -> Result<Vec<crate::local::InteractionDeliveredFile>, DaemonError> {
        use crate::durable_state::app_file_grants::{MAX_FILES, MAX_FILE_BYTES, MAX_TOTAL_BYTES};
        use base64::Engine as _;

        let err = |message: String| DaemonError::LocalTransport {
            operation: "respond_to_interaction_files",
            message,
        };
        if files.is_empty() {
            return Err(err(
                "Choose at least one file to answer this request.".into()
            ));
        }
        if !file_request.multiple && files.len() > 1 {
            return Err(err("This request accepts only one file.".into()));
        }
        if files.len() > MAX_FILES {
            return Err(err(format!("Choose at most {MAX_FILES} files.")));
        }

        let accept_entries: Vec<String> = file_request
            .accept
            .iter()
            .map(|entry| entry.trim().to_ascii_lowercase())
            .filter(|entry| !entry.is_empty())
            .collect();
        let mut decoded = Vec::with_capacity(files.len());
        let mut total_bytes: usize = 0;
        for file in files {
            let name = file.name.trim();
            if name.is_empty()
                || name.len() > 255
                || name == "."
                || name == ".."
                || name.contains(['/', '\\'])
                || name.chars().any(char::is_control)
            {
                return Err(err("One of the selected files has an invalid name.".into()));
            }
            let mime_type = file
                .mime_type
                .as_deref()
                .map(str::trim)
                .filter(|value| {
                    !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
                })
                .map(str::to_string);
            if !accept_entries.is_empty() {
                let lower_name = name.to_ascii_lowercase();
                let lower_mime = mime_type.as_deref().map(str::to_ascii_lowercase);
                let matched = accept_entries.iter().any(|entry| {
                    if entry == "*/*" {
                        true
                    } else if entry.starts_with('.') {
                        lower_name.ends_with(entry)
                    } else if let Some(prefix) = entry.strip_suffix("/*") {
                        lower_mime
                            .as_deref()
                            .is_some_and(|mime| mime.starts_with(&format!("{prefix}/")))
                    } else if entry.contains('/') {
                        lower_mime.as_deref() == Some(entry.as_str())
                    } else {
                        false
                    }
                });
                if !matched {
                    return Err(err(format!(
                        "{name} does not match the requested file types ({}).",
                        accept_entries.join(", ")
                    )));
                }
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&file.contents_base64)
                .map_err(|_| err(format!("Could not decode file contents for {name}.")))?;
            if bytes.len() > MAX_FILE_BYTES {
                return Err(err(format!(
                    "{name} is larger than {} KB. Choose a smaller file.",
                    MAX_FILE_BYTES / 1024
                )));
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > MAX_TOTAL_BYTES {
                return Err(err(format!(
                    "The selected files exceed {} KB total.",
                    MAX_TOTAL_BYTES / 1024
                )));
            }
            decoded.push((name.to_string(), bytes, mime_type));
        }

        let root =
            crate::boundary_helpers::prompt_attachment_materialization::ensure_inline_prompt_attachment_root(
                session_id, agent_id,
            )
            .map_err(|error| err(format!("Could not prepare file directory: {error}")))?;
        let now_ms = crate::session::unix_epoch_ms();
        let mut delivered: Vec<crate::local::InteractionDeliveredFile> =
            Vec::with_capacity(decoded.len());
        let mut created_dirs: Vec<std::path::PathBuf> = Vec::with_capacity(decoded.len());
        for (index, (name, bytes, mime_type)) in decoded.into_iter().enumerate() {
            let slot_dir = root.join(format!("card-file-{now_ms}-{index}"));
            let path = slot_dir.join(&name);
            let write_result = (|| -> std::io::Result<()> {
                #[cfg(unix)]
                {
                    use std::io::Write as _;
                    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
                    std::fs::DirBuilder::new().mode(0o700).create(&slot_dir)?;
                    let mut handle = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)?;
                    handle.write_all(&bytes)?;
                }
                #[cfg(not(unix))]
                {
                    std::fs::create_dir(&slot_dir)?;
                    std::fs::write(&path, &bytes)?;
                }
                Ok(())
            })();
            if let Err(error) = write_result {
                for existing in &delivered {
                    let _ = std::fs::remove_file(&existing.path);
                }
                for dir in &created_dirs {
                    let _ = std::fs::remove_dir(dir);
                }
                let _ = std::fs::remove_dir(&slot_dir);
                return Err(err(format!("Could not save file copy for {name}: {error}")));
            }
            created_dirs.push(slot_dir);
            delivered.push(crate::local::InteractionDeliveredFile {
                name,
                path: path.display().to_string(),
                bytes: bytes.len(),
                mime_type,
            });
        }
        Ok(delivered)
    }
}

/// What the Vault held for a secret card's entry before its answer was stored, so an answer the card
/// then refuses (its asking agent was destroyed, its Room ended) leaves the Vault as it was.
struct SecretUndo {
    service: crate::secret::RuntimeSecretService,
    registry: crate::credential::CharioxCredentialRegistry,
    credential_id: String,
    vault_key: Option<String>,
    previous_entry: Option<crate::config::UserCredentialConfig>,
    previous_value: Option<zeroize::Zeroizing<String>>,
}

impl SecretUndo {
    fn capture(
        service: &crate::secret::RuntimeSecretService,
        registry: &crate::credential::CharioxCredentialRegistry,
        credential: &crate::config::UserCredentialConfig,
    ) -> Result<Self, DaemonError> {
        let vault_key = match &credential.source {
            crate::config::UserCredentialSourceConfig::Vault { key } => Some(key.clone()),
            _ => None,
        };
        let previous_value = match &vault_key {
            Some(key) => service.vault_secret_for_dictation(key)?,
            None => None,
        };
        Ok(Self {
            service: service.clone(),
            registry: registry.clone(),
            credential_id: credential.id.clone(),
            vault_key,
            previous_entry: registry.get(&credential.id)?,
            previous_value,
        })
    }

    fn restore(self) {
        let outcome = (|| -> Result<(), DaemonError> {
            match (&self.vault_key, &self.previous_value) {
                (Some(key), Some(value)) => self.service.set_vault_secret(key, value.as_str())?,
                (Some(key), None) => self.service.delete_vault_secret(key)?,
                (None, _) => {}
            }
            match self.previous_entry {
                Some(entry) => {
                    // Use `rebind` so rolling back a same-site `Secret -> SiteLogin` upgrade
                    // restores the exact previous `value_kind`, metadata, and description.
                    self.registry.rebind(entry)?;
                }
                None => {
                    self.registry.remove(&self.credential_id)?;
                }
            }
            Ok(())
        })();
        if let Err(error) = outcome {
            tracing::error!(%error, "a refused secret answer could not be taken back from the Vault");
        }
    }
}
