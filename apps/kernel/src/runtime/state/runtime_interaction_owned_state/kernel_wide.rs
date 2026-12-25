//! MP-08 / MP-10 / MP-11: access decisions on the shared kernel interaction
//! board, independent of sessions. Answers, passkey checks, expiry and
//! revocation use the ordinary interaction machinery.
use super::*;

use crate::session::{RuntimeInteraction, RuntimeSession, SessionStatus};

impl KernelRuntimeOwnedState {
    pub(in crate::runtime::state) fn pending_kernel_decisions(
        &self,
    ) -> Vec<(String, PendingInteraction)> {
        self.pending_interactions
            .write()
            .iter()
            .filter(|(_, p)| {
                p.belongs_to(&self.session_store) && p.kernel_operation_owner.is_some()
            })
            .map(|(id, p)| (id.clone(), p.clone()))
            .collect()
    }

    /// The interaction backing a pending kernel operation. An ended or deleted Room
    /// cannot deliver an answer, even when the original caller is still waiting.
    pub(in crate::runtime::state) fn kernel_operation_card(
        &self,
        id: &str,
        pending: &PendingInteraction,
        session_of: &dyn Fn(&str) -> Option<RuntimeSession>,
    ) -> Option<RuntimeInteraction> {
        pending
            .kernel_wide_interaction
            .clone()
            .or_else(|| pending.user_domain_interaction.clone())
            .or_else(|| {
                let session = session_of(&pending.session_id)?;
                if session.status() == SessionStatus::Ended {
                    return None;
                }
                session
                    .active_interactions()
                    .iter()
                    .find(|card| card.id() == id)
                    .cloned()
            })
    }

    /// The live card id currently open for `operation_id` in `room` (or `""` for unattached cards), if any.
    pub(in crate::runtime::state) fn open_kernel_operation_card_id(
        &self,
        room: &str,
        operation_id: &str,
    ) -> Option<String> {
        let now = std::time::Instant::now();
        for (id, entry) in self.pending_kernel_decisions() {
            if entry.session_id != room || !entry.decision_still_waits(now) {
                continue;
            }
            let card = self.kernel_operation_card(&id, &entry, &|session_id| {
                self.session_store.get_session(session_id).ok()
            });
            if card.as_ref().and_then(|card| card.kernel_operation_id()) == Some(operation_id) {
                return Some(id);
            }
        }
        None
    }

    /// The counted subset of the pending store, shared by admission and owner views.
    pub(in crate::runtime::state) fn open_kernel_decision(
        &self,
        id: &str,
        pending: &PendingInteraction,
        now: std::time::Instant,
        session_of: &dyn Fn(&str) -> Option<RuntimeSession>,
    ) -> Option<RuntimeInteraction> {
        if !pending.belongs_to(&self.session_store)
            || pending.kernel_operation_owner.is_none()
            || !pending.decision_still_waits(now)
        {
            return None;
        }
        self.kernel_operation_card(id, pending, session_of)
    }

    pub(in crate::runtime::state) fn kernel_decision_owner_matches(
        &self,
        owner: &str,
        recorded_owner: &str,
    ) -> bool {
        let local = crate::session::DEFAULT_LOCAL_USER_ID;
        self.room_member_user_id_in(local, owner)
            == self.room_member_user_id_in(local, recorded_owner)
    }

    /// An outside agent's Vault value request: a kernel-wide decision every owner terminal
    /// shows as a popup. It has the secret choice and no passkey; the answer is the value.
    pub(super) fn register_kernel_wide_secret_interaction(
        &self,
        kind: super::InteractionSurface,
        interaction: crate::session::RuntimeInteraction,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        credential_owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        let owner = owner
            .filter(|owner| *owner == self.config_projection.local_owner_user_id())
            .ok_or_else(|| interaction_error("Only the local kernel owner can receive a secret"))?;
        if forwarding.is_some()
            || credential_owner.is_some()
            || interaction.agent_id().is_some()
            || interaction.kind() != crate::session::RuntimeInteractionKind::Choice
            || interaction.default_on_timeout().is_some()
            || !interaction.custom_choice().is_some_and(|choice| {
                choice.input_kind() == crate::session::RuntimeInteractionInputKind::Secret
            })
            || !interaction
                .timeout_sec()
                .is_some_and(|seconds| (1..=3600).contains(&seconds))
        {
            return Err(interaction_error("Invalid kernel-wide secret request"));
        }
        let interaction = interaction.with_card_type(kind.name());
        super::card_registry::admit_scoped_card(kind, &interaction, &responder)?;
        let scope = crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
        let prompt = super::super::passkey_prompts::vault_secret_prompt(
            scope,
            &interaction,
            crate::session::unix_epoch_ms(),
        );
        let mut pending = self.pending_interactions.write();
        if pending.contains_key(interaction.id()) {
            return Err(interaction_error(super::INTERACTION_ALREADY_PENDING));
        }
        self.passkey_prompts
            .forget_answered(scope, interaction.id());
        // The person's cards source hears of it: no Room event carries a kernel-wide card.
        self.queue_person_card_opened(
            crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
            &interaction,
        );
        pending.insert(
            interaction.id().into(),
            super::super::PendingInteraction {
                codex_approval_transfer: None,
                checking_answer: Default::default(),
                waiting_tool_call: None,
                goal_approval: None,
                session_id: scope.into(),
                session_store_identity: self.session_store.weak_identity(),
                agent_lifetime: None,
                kernel_operation_owner: Some(owner.into()),
                terminal_credential_owner: None,
                kernel_operation_deadline: Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(
                            interaction.timeout_sec().expect("validated timeout"),
                        ),
                ),
                passkey_prompt: Some(prompt),
                holder: super::super::DecisionHolder::User,
                holder_tenure: 0,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
                kernel_wide_interaction: Some(interaction),
                user_domain_interaction: None,
                async_task_id: None,
                answer_wake: None,
            },
        );
        drop(pending);
        self.passkey_prompts.record_change();
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// Row 1029: a ringing phone call. Every owner client and the Inbox show it; any of them answers, without
    /// a passkey (a call is answered like on any phone). It closes when the call stops ringing.
    /// Row 1079: a Bluetooth pairing's question takes the same path; it closes when the pairing ends.
    pub(super) fn register_kernel_wide_call_interaction(
        &self,
        kind: super::InteractionSurface,
        interaction: crate::session::RuntimeInteraction,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        credential_owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        let owner = owner
            .filter(|owner| *owner == self.config_projection.local_owner_user_id())
            .ok_or_else(|| interaction_error("Only the local kernel owner receives calls"))?;
        // A pairing code typed into the card makes it a choice card: clients take a typed
        // reply only there.
        let shaped = match interaction.kind() {
            crate::session::RuntimeInteractionKind::Permission => true,
            crate::session::RuntimeInteractionKind::Choice => {
                interaction.custom_choice().is_some()
                    && interaction.kernel_operation_id().is_some_and(|id| {
                        id.starts_with(
                            crate::runtime::state::device_runtime::BLUETOOTH_PAIR_OPERATION,
                        )
                    })
            }
        };
        if forwarding.is_some()
            || credential_owner.is_some()
            || interaction.agent_id().is_some()
            || !shaped
            || interaction.custom_choice().is_some_and(|reply| {
                reply.input_kind() != crate::session::RuntimeInteractionInputKind::Text
            })
            || interaction.default_on_timeout().is_some()
            || interaction
                .choices()
                .iter()
                .any(crate::session::RuntimeInteractionChoice::requires_passkey)
            || !interaction
                .timeout_sec()
                .is_some_and(|seconds| (1..=3600).contains(&seconds))
        {
            return Err(interaction_error("Invalid ringing call card"));
        }
        let interaction = interaction.with_card_type(kind.name());
        super::card_registry::admit_scoped_card(kind, &interaction, &responder)?;
        let mut pending = self.pending_interactions.write();
        if pending.contains_key(interaction.id()) {
            return Err(interaction_error(super::INTERACTION_ALREADY_PENDING));
        }
        // Admission and answers hold the same mutation lock. Record the raise before a client can win.
        super::super::calls_runtime::log_card_raised(&interaction);
        // The person's cards source hears of it: no Room event carries a kernel-wide card.
        self.queue_person_card_opened(
            crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
            &interaction,
        );
        pending.insert(
            interaction.id().into(),
            super::super::PendingInteraction {
                codex_approval_transfer: None,
                checking_answer: Default::default(),
                waiting_tool_call: None,
                goal_approval: None,
                async_task_id: None,
                answer_wake: None,
                session_id: crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE.into(),
                session_store_identity: self.session_store.weak_identity(),
                agent_lifetime: None,
                kernel_operation_owner: Some(owner.into()),
                terminal_credential_owner: None,
                kernel_operation_deadline: Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(
                            interaction.timeout_sec().expect("validated timeout"),
                        ),
                ),
                passkey_prompt: None,
                holder: super::super::DecisionHolder::User,
                holder_tenure: 0,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
                kernel_wide_interaction: Some(interaction),
                user_domain_interaction: None,
            },
        );
        drop(pending);
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// Names the caller on a call card that still waits for the person. Answers and closures take the card out under
    /// the same lock, so a card that is gone does not come back; its identity, choices, message and deadline stay.
    pub(in crate::runtime::state) fn rename_call_card(
        &self,
        id: &str,
        title: String,
        call: crate::local::CallCard,
    ) {
        self.update_call_card(id, |card| {
            // Whether the agent is offered is kept up to date on its own.
            let agent_unavailable = card
                .call()
                .and_then(|shown| shown.agent_unavailable.clone());
            card.with_title(title).with_call(crate::local::CallCard {
                agent_unavailable,
                ..call
            })
        });
    }

    /// What a call card says that still waits for the person.
    #[cfg(unix)]
    pub(in crate::runtime::state) fn open_call_card_message(&self, id: &str) -> Option<String> {
        self.pending_interactions
            .write()
            .get(id)
            .filter(|pending| pending.belongs_to(&self.session_store))
            .and_then(|pending| pending.kernel_wide_interaction.as_ref())
            .filter(|card| card.call().is_some())
            .map(|card| card.message().to_owned())
    }

    /// Changes a call card that still waits for the person; an unchanged card is not shown again.
    pub(in crate::runtime::state) fn update_call_card(
        &self,
        id: &str,
        change: impl FnOnce(crate::session::RuntimeInteraction) -> crate::session::RuntimeInteraction,
    ) {
        let Ok(_mutation) = self.pending_interactions.mutation.lock() else {
            return;
        };
        let mut pending = self.pending_interactions.write();
        let Some(card) = pending
            .get_mut(id)
            .filter(|pending| pending.belongs_to(&self.session_store))
            .and_then(|pending| pending.kernel_wide_interaction.as_mut())
            .filter(|card| card.call().is_some())
        else {
            return;
        };
        let changed = change(card.clone());
        if *card == changed {
            return;
        }
        *card = changed;
        drop(pending);
        self.person_inbox_changes.record_change();
    }

    pub(super) fn register_kernel_wide_access_interaction(
        &self,
        kind: super::InteractionSurface,
        interaction: crate::session::RuntimeInteraction,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        credential_owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        let owner = owner
            .filter(|owner| *owner == self.config_projection.local_owner_user_id())
            .ok_or_else(|| interaction_error("Only the local kernel owner can grant access"))?;
        if forwarding.is_some()
            || credential_owner.is_some()
            || interaction.agent_id().is_some()
            || interaction.kind() != crate::session::RuntimeInteractionKind::Permission
            || interaction.custom_choice().is_some()
            || interaction.default_on_timeout().is_some()
            || !interaction
                .timeout_sec()
                .is_some_and(|seconds| (1..=86_400).contains(&seconds))
            || !interaction.kernel_operation_id().is_some_and(|id| {
                id.starts_with("access-grant:") || id.starts_with("access-extension:")
            })
        {
            return Err(interaction_error("Invalid kernel-wide access decision"));
        }
        let interaction = interaction.with_card_type(kind.name());
        super::card_registry::admit_scoped_card(kind, &interaction, &responder)?;
        let scope = crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
        let prompt = super::super::passkey_prompts::passkey_prompt_for_scope(
            scope,
            None,
            &interaction,
            crate::session::unix_epoch_ms(),
        )?
        .ok_or_else(|| interaction_error("Access requires a passkey popup"))?;
        let mut pending = self.pending_interactions.write();
        if pending.contains_key(interaction.id())
            || pending.values().any(|p| {
                p.belongs_to(&self.session_store)
                    && p.kernel_wide_interaction
                        .as_ref()
                        .is_some_and(|existing| existing.subject() == interaction.subject())
            })
        {
            return Err(interaction_error(super::INTERACTION_ALREADY_PENDING));
        }
        self.passkey_prompts
            .forget_answered(scope, interaction.id());
        // The person's cards source hears of it: no Room event carries a kernel-wide card.
        self.queue_person_card_opened(
            crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
            &interaction,
        );
        pending.insert(
            interaction.id().into(),
            super::super::PendingInteraction {
                codex_approval_transfer: None,
                checking_answer: Default::default(),
                waiting_tool_call: None,
                goal_approval: None,
                async_task_id: None,
                answer_wake: None,
                session_id: scope.into(),
                session_store_identity: self.session_store.weak_identity(),
                agent_lifetime: None,
                kernel_operation_owner: Some(owner.into()),
                terminal_credential_owner: None,
                kernel_operation_deadline: Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(
                            interaction.timeout_sec().expect("validated timeout"),
                        ),
                ),
                passkey_prompt: Some(prompt),
                holder: super::super::DecisionHolder::User,
                holder_tenure: 0,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
                kernel_wide_interaction: Some(interaction),
                user_domain_interaction: None,
            },
        );
        drop(pending);
        self.passkey_prompts.record_change();
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// A remote assistant's App action the person decides on this machine (row 1182): the
    /// Room's App approval or confirmation card on the person's kernel-wide board. Like the
    /// Room's App cards it asks no passkey, and like every kernel-wide card it has no default:
    /// it ends answered or expired. No agent answers it (`person_only`).
    pub(super) fn register_kernel_wide_app_interaction(
        &self,
        kind: super::InteractionSurface,
        interaction: crate::session::RuntimeInteraction,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        credential_owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        use crate::session::RuntimeInteractionKind;
        let owner = owner
            .filter(|owner| *owner == self.config_projection.local_owner_user_id())
            .ok_or_else(|| interaction_error("Only the local kernel owner decides App actions"))?;
        let shaped = interaction.kind() == RuntimeInteractionKind::Choice
            && interaction.app_confirmation().is_some();
        if forwarding.is_some()
            || credential_owner.is_some()
            || interaction.agent_id().is_some()
            || !shaped
            || interaction.custom_choice().is_some()
            || interaction.default_on_timeout().is_some()
            || interaction
                .choices()
                .iter()
                .any(crate::session::RuntimeInteractionChoice::requires_passkey)
            || !interaction
                .timeout_sec()
                .is_some_and(|seconds| (1..=3600).contains(&seconds))
        {
            return Err(interaction_error("Invalid kernel-wide App decision"));
        }
        let interaction = interaction.with_card_type(kind.name());
        super::card_registry::admit_scoped_card(kind, &interaction, &responder)?;
        let mut pending = self.pending_interactions.write();
        if pending.contains_key(interaction.id()) {
            return Err(interaction_error(super::INTERACTION_ALREADY_PENDING));
        }
        pending.insert(
            interaction.id().into(),
            super::super::PendingInteraction {
                codex_approval_transfer: None,
                checking_answer: Default::default(),
                waiting_tool_call: None,
                goal_approval: None,
                async_task_id: None,
                answer_wake: None,
                session_id: crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE.into(),
                session_store_identity: self.session_store.weak_identity(),
                agent_lifetime: None,
                kernel_operation_owner: Some(owner.into()),
                terminal_credential_owner: None,
                kernel_operation_deadline: Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(
                            interaction.timeout_sec().expect("validated timeout"),
                        ),
                ),
                passkey_prompt: None,
                holder: super::super::DecisionHolder::User,
                holder_tenure: 0,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
                kernel_wide_interaction: Some(interaction),
                user_domain_interaction: None,
            },
        );
        drop(pending);
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// A kernel-wide device safeguard card (such as remote/agent connectivity approval or timed
    /// auto-revert confirmation) decided by the local owner without a passkey popup.
    pub(super) fn register_kernel_wide_device_interaction(
        &self,
        kind: super::InteractionSurface,
        interaction: crate::session::RuntimeInteraction,
        responder: tokio::sync::oneshot::Sender<super::super::PendingInteractionResolution>,
        owner: Option<&str>,
        forwarding: Option<&crate::transport::relay_peer::RemoteNativeInteractionContext>,
        credential_owner: Option<&str>,
    ) -> Result<(), DaemonError> {
        let owner = owner
            .filter(|owner| *owner == self.config_projection.local_owner_user_id())
            .ok_or_else(|| {
                interaction_error("Only the local kernel owner decides device safeguards")
            })?;
        if forwarding.is_some()
            || credential_owner.is_some()
            || interaction.agent_id().is_some()
            || kind.name() != "card_action"
            || interaction.kind() != crate::session::RuntimeInteractionKind::Permission
            || interaction.custom_choice().is_some()
            || interaction.default_on_timeout().is_some()
            || interaction
                .choices()
                .iter()
                .any(crate::session::RuntimeInteractionChoice::requires_passkey)
            || !interaction
                .timeout_sec()
                .is_some_and(|seconds| (1..=3600).contains(&seconds))
        {
            return Err(interaction_error("Invalid kernel-wide device decision"));
        }
        let interaction = interaction.with_card_type(kind.name());
        super::card_registry::admit_scoped_card(kind, &interaction, &responder)?;
        let mut pending = self.pending_interactions.write();
        if pending.contains_key(interaction.id()) {
            return Err(interaction_error(super::INTERACTION_ALREADY_PENDING));
        }
        self.queue_person_card_opened(
            crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE,
            &interaction,
        );
        pending.insert(
            interaction.id().into(),
            super::super::PendingInteraction {
                codex_approval_transfer: None,
                checking_answer: Default::default(),
                waiting_tool_call: None,
                goal_approval: None,
                async_task_id: None,
                answer_wake: None,
                session_id: crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE.into(),
                session_store_identity: self.session_store.weak_identity(),
                agent_lifetime: None,
                kernel_operation_owner: Some(owner.into()),
                terminal_credential_owner: None,
                kernel_operation_deadline: Some(
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(
                            interaction.timeout_sec().expect("validated timeout"),
                        ),
                ),
                passkey_prompt: None,
                holder: super::super::DecisionHolder::User,
                holder_tenure: 0,
                responder: std::sync::Arc::new(std::sync::Mutex::new(Some(responder))),
                kernel_wide_interaction: Some(interaction),
                user_domain_interaction: None,
            },
        );
        drop(pending);
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// The open cards outside any Room: this machine's own, and the App requests raised while the person has
    /// an App open. No Room pane shows either, so the Inbox is where every screen finds them.
    pub(in crate::runtime::state) fn open_kernel_wide_inbox_interactions(
        &self,
        caller_user: &str,
    ) -> Vec<(String, String, crate::session::RuntimeInteraction)> {
        let now = std::time::Instant::now();
        let pending = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| {
                (pending.kernel_wide_interaction.is_some()
                    || pending.user_domain_interaction.is_some())
                    && pending.belongs_to(&self.session_store)
            })
            .map(|(id, pending)| (id.clone(), pending.clone()))
            .collect::<Vec<_>>();
        pending
            .into_iter()
            .filter_map(|(id, pending)| {
                let recorded = pending.kernel_operation_owner.as_deref()?;
                if !self.kernel_decision_owner_matches(caller_user, recorded) {
                    return None;
                }
                let interaction = self.open_kernel_decision(&id, &pending, now, &|_| None)?;
                if interaction.is_pane_status()
                    || crate::session::runtime_card_class(interaction.card_type()).is_none()
                {
                    return None;
                }
                Some((pending.session_id, recorded.to_owned(), interaction))
            })
            .collect()
    }
}

impl super::super::KernelRuntimeState {
    pub(crate) fn open_kernel_wide_inbox_interactions(
        &self,
        caller_user: &str,
    ) -> Vec<(String, String, crate::session::RuntimeInteraction)> {
        self.owned.open_kernel_wide_inbox_interactions(caller_user)
    }
}
