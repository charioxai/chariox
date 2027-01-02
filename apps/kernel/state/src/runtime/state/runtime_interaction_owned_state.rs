// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

pub mod agent_lifetime;
pub mod card_registry;
#[cfg(any(test, feature = "test-support"))]
pub use card_registry::kernel_access::access_popup_copy as access_popup_copy_for_tests;
pub use card_registry::{
    antigravity_native_permission_card, antigravity_native_question_card, app_folder_request_card,
    InteractionSurface, LiveRoomInteraction,
};
pub use card_registry::{InteractionRequest, KernelAccessAgentOrigin};
pub mod kernel_wide;
pub mod maintenance;
pub mod registration;
#[cfg(test)]
pub mod regression_tests;
pub mod user_domain;

/// Refusals that clear once the pending decision is answered.
pub const INTERACTION_ALREADY_PENDING: &str = "Interaction subject or identity is already pending";

/// Row 692: outcome when a waiting card is interrupted by a kernel restart (never `timed_out`,
/// which is reserved for the person not answering before the card's deadline).
pub const RESTART_INTERRUPTED_STATUS: &str = "interrupted_by_restart";
pub const RESTART_INTERRUPTED_MESSAGE: &str =
    "The card was interrupted by a restart: raise it again.";

/// Whether registering an interaction was refused only until a pending one is
/// answered.
pub fn interaction_waits(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport { operation: "runtime interaction", message }
            if message == INTERACTION_ALREADY_PENDING
    )
}

pub fn interaction_error(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "runtime interaction",
        message: message.into(),
    }
}

// Empty scope is the detached user domain. Attribute reference failures at
// their authoritative origin, including races after public owner admission;
// leave Room diagnostics and unrelated passkey/storage failures unchanged.
pub fn interaction_reference_error(
    session_id: &str,
    operation: &'static str,
    message: String,
) -> DaemonError {
    if session_id.is_empty() {
        DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        }
    } else {
        DaemonError::LocalTransport { operation, message }
    }
}

impl KernelRuntimeOwnedState {
    /// Whether the caller is the owner a decision is bound to, in the room it was raised in.
    /// Takes the session store's read lock: under that lock use `is_decision_owner_in`.
    pub fn is_decision_owner(
        &self,
        session_id: &str,
        caller_user_id: Option<&str>,
        owner: &str,
    ) -> bool {
        let room_owner = self.session_store.session_owner_user_id(session_id);
        self.is_decision_owner_in(room_owner.as_deref(), caller_user_id, owner)
    }

    /// `is_decision_owner` for a room owner already read; a kernel-wide decision has no room.
    pub fn is_decision_owner_in(
        &self,
        room_owner: Option<&str>,
        caller_user_id: Option<&str>,
        owner: &str,
    ) -> bool {
        caller_user_id.is_some_and(|caller| {
            caller == owner
                || (owner == crate::session::DEFAULT_LOCAL_USER_ID
                    && room_owner == Some(caller)
                    && self.config_projection.is_the_kernel_owners_login(caller))
                || room_owner
                    .is_some_and(|room_owner| self.acts_for_owner_in(room_owner, caller, owner))
        })
    }

    /// A blocked task's decision is bound to whoever owned the room when it was raised, who
    /// may be gone by the time anyone answers (a restart left it open). The room's current owner and
    /// the blocked agent's owner can always answer it, so the card never stays open with nobody
    /// allowed to close it.
    pub fn may_answer_blocked_task_decision(
        &self,
        session_id: &str,
        interaction_id: &str,
        caller_user_id: Option<&str>,
    ) -> bool {
        let Some(caller) = caller_user_id else {
            return false;
        };
        if !super::agent_task_owner_interactions::is_blocked_task_decision(interaction_id) {
            return false;
        }
        let Ok(session) = self.session_store.get_session(session_id) else {
            return false;
        };
        if self.is_decision_owner_in(
            Some(session.owner_user_id()),
            Some(caller),
            session.owner_user_id(),
        ) {
            return true;
        }
        session
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == interaction_id)
            .and_then(|interaction| interaction.related_agent_id())
            .and_then(|agent| self.agent_store.get_agent(agent).ok())
            .is_some_and(|agent| {
                self.is_decision_owner_in(
                    Some(session.owner_user_id()),
                    Some(caller),
                    agent.owner_user_id(),
                )
            })
    }

    /// Who owns a kernel decision: its operation owner, or for a card payment an agent asked in
    /// its Room, that Room's owner. The passkey popup and the answer read this one rule.
    pub fn kernel_decision_owner(
        &self,
        session_id: &str,
        interaction_id: &str,
        kernel_operation_owner: Option<&str>,
    ) -> Option<String> {
        kernel_operation_owner.map(str::to_owned).or_else(|| {
            super::vault_use::is_vault_payment_decision(interaction_id)
                .then(|| self.session_store.get_session(session_id).ok())
                .flatten()
                .map(|session| session.owner_user_id().to_owned())
        })
    }

    /// The owner and operation of a pending decision whose chosen choice needs
    /// the passkey, when the caller owns that decision and it has not expired
    /// (its popup is closed then, so no passkey is checked for it).
    pub fn passkey_gate(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        caller_user_id: Option<&str>,
    ) -> Option<(String, String)> {
        let pending = self
            .pending_interactions
            .write()
            .get(interaction_id)
            .cloned()
            .filter(|p| p.session_id == session_id && p.belongs_to(&self.session_store))
            .filter(|p| {
                p.kernel_operation_deadline
                    .is_none_or(|d| std::time::Instant::now() < d)
            })?;
        let payment = super::vault_use::is_vault_payment_decision(interaction_id);
        let owner = self
            .kernel_decision_owner(
                session_id,
                interaction_id,
                pending.kernel_operation_owner.as_deref(),
            )
            .filter(|owner| self.is_decision_owner(session_id, caller_user_id, owner))?;
        let interaction = if let Some(interaction) = pending
            .kernel_wide_interaction
            .or(pending.user_domain_interaction)
        {
            interaction
        } else {
            self.session_store
                .get_session(session_id)
                .ok()?
                .active_interactions()
                .iter()
                .find(|interaction| interaction.id() == interaction_id)?
                .clone()
        };
        interaction
            .choice(choice_id)
            .filter(|choice| choice.requires_passkey())?;
        let operation = match interaction.kernel_operation_id() {
            Some(operation) => operation,
            None if payment => interaction.id(),
            None => return None,
        };
        Some((owner, operation.to_owned()))
    }

    pub fn update_provider_login_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        login: crate::session::RuntimeProviderLogin,
    ) -> Result<(), DaemonError> {
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(session_id)?;
        if !session.update_active_interaction(interaction_id, |interaction| {
            interaction.with_provider_login(login)
        }) {
            return Ok(());
        }
        sessions.restore_session(session);
        drop(sessions);
        activity_mutation.record();
        self.session_snapshot(session_id)?;
        self.person_inbox_changes.record_change();
        self.terminal_stream
            .notify_terminal_projection_change(session_id);
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// `passkey_verified`: the answer proved the owner's presence (see
    /// `critical_approval_passkey`); a choice that requires the passkey is
    /// refused without it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn resolve_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_runtime_interaction_inner(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            caller_user_id,
            passkey_verified,
            false,
            false,
        )
    }

    /// Carries the authenticated answering connection into the locked resolver.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_attributed_terminal_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        connection_class: Option<crate::local::KernelConnectionClass>,
        answerer: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_attributed_terminal_runtime_interaction_with_files(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            Vec::new(),
            caller_user_id,
            passkey_verified,
            connection_class,
            answerer,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_attributed_terminal_runtime_interaction_with_files(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        delivered_files: Vec<crate::local::InteractionDeliveredFile>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        connection_class: Option<crate::local::KernelConnectionClass>,
        answerer: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_attributed_terminal_runtime_interaction_with_files_and_username(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            None,
            None,
            delivered_files,
            caller_user_id,
            passkey_verified,
            connection_class,
            answerer,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_attributed_terminal_runtime_interaction_with_files_and_username(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        username: Option<&str>,
        stored_has_username: Option<bool>,
        delivered_files: Vec<crate::local::InteractionDeliveredFile>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        connection_class: Option<crate::local::KernelConnectionClass>,
        answerer: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_runtime_interaction_routed_with_files(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            username,
            stored_has_username,
            delivered_files,
            caller_user_id,
            passkey_verified,
            None,
            false,
            connection_class == Some(crate::local::KernelConnectionClass::Terminal),
            answerer,
            None,
        )
    }

    /// The dedicated terminal take path competes with decline/expiry under
    /// the same interaction mutation lock. No generic reply can take an offer.
    pub fn take_app_host_interaction(
        &self,
        session_id: &str,
        operation_id: &str,
        owner: &str,
    ) -> Result<(), DaemonError> {
        self.resolve_runtime_interaction_inner(
            session_id,
            &format!("app_host_{operation_id}"),
            "accept_host_action",
            None,
            Some(owner),
            false,
            true,
            false,
        )
        .map(|_| ())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing resolve_runtime_interaction_inner operation signature and explicit context arguments"
    )]
    pub fn resolve_runtime_interaction_inner(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        take_host: bool,
        terminal_answer: bool,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_runtime_interaction_authorized(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            caller_user_id,
            passkey_verified,
            None,
            take_host,
            terminal_answer,
            None,
        )
    }

    // Keep the existing answer and authorization fields at the locked resolution boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_runtime_interaction_authorized(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        authorizing_terminal: Option<&str>,
        take_host: bool,
        terminal_answer: bool,
        answerer: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_runtime_interaction_routed(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            caller_user_id,
            passkey_verified,
            authorizing_terminal,
            take_host,
            terminal_answer,
            answerer,
            None,
        )
    }

    /// An agent answers as the decision's holder or through owner room reach. Its current
    /// authority is rechecked under the interaction lock before settling the card.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_runtime_interaction_routed(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        authorizing_terminal: Option<&str>,
        take_host: bool,
        terminal_answer: bool,
        answerer: Option<&crate::runtime::command::KernelCaller>,
        agent_answer: Option<AgentInteractionAnswer<'_>>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        self.resolve_runtime_interaction_routed_with_files(
            session_id,
            interaction_id,
            choice_id,
            custom_reply,
            None,
            None,
            Vec::new(),
            caller_user_id,
            passkey_verified,
            authorizing_terminal,
            take_host,
            terminal_answer,
            answerer,
            agent_answer,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_runtime_interaction_routed_with_files(
        &self,
        session_id: &str,
        interaction_id: &str,
        choice_id: &str,
        custom_reply: Option<&str>,
        username: Option<&str>,
        stored_has_username: Option<bool>,
        delivered_files: Vec<crate::local::InteractionDeliveredFile>,
        caller_user_id: Option<&str>,
        passkey_verified: bool,
        authorizing_terminal: Option<&str>,
        take_host: bool,
        terminal_answer: bool,
        answerer: Option<&crate::runtime::command::KernelCaller>,
        agent_answer: Option<AgentInteractionAnswer<'_>>,
    ) -> Result<crate::local::InteractionOutcome, DaemonError> {
        let as_holder = match agent_answer {
            Some(AgentInteractionAnswer::Holder(id)) => Some(id),
            _ => None,
        };
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        crate::logging::debug_with_fields(
            "runtime.interaction",
            "resolve runtime interaction requested",
            serde_json::json!({
                "session_id": session_id,
                "interaction_id": interaction_id,
                "choice_id": choice_id,
                "pending_store_ptr": format!("{:p}", std::sync::Arc::as_ptr(&self.pending_interactions.inner)),
                "pending_interaction_count_before": self.pending_interactions.write().len(),
            }),
        );
        let pending = {
            let pending = self.pending_interactions.write();
            pending.get(interaction_id).cloned().ok_or_else(|| {
                interaction_reference_error(
                    session_id,
                    "resolve runtime interaction",
                    format!("interaction {interaction_id} was not pending"),
                )
            })?
        };
        if pending.session_id != session_id || !pending.belongs_to(&self.session_store) {
            return Err(interaction_reference_error(
                session_id,
                "resolve runtime interaction",
                "interaction does not belong to the requested session".into(),
            ));
        }
        if !self.agent_interaction_is_live(&pending) {
            self.withdraw_agent_interaction_locked(interaction_id, &pending)?;
            return Err(interaction_error(
                "Agent interaction was withdrawn because its turn or agent ended",
            ));
        }
        if as_holder
            .is_some_and(|agent| pending.holder != super::DecisionHolder::Agent(agent.into()))
        {
            return Err(interaction_error(super::decision_holder::HOLDER_CHANGED));
        }
        // The parent that holds a blocked task's card or a stalled turn's card answers it for the
        // owner; the holder was checked above and its authority is checked again below.
        let task_owner_answer = (as_holder.is_some()
            && (super::agent_task_owner_interactions::is_blocked_task_decision(interaction_id)
                || super::provider_stall::is_provider_stall_decision_id(interaction_id)))
            || self.may_answer_blocked_task_decision(session_id, interaction_id, caller_user_id);
        if pending
            .kernel_operation_owner
            .as_deref()
            .or(pending.terminal_credential_owner.as_deref())
            .is_some_and(|owner| {
                !task_owner_answer && !self.is_decision_owner(session_id, caller_user_id, owner)
            })
        {
            return Err(interaction_reference_error(
                session_id,
                "runtime interaction",
                "Only the operation owner can answer this decision".into(),
            ));
        }
        if pending
            .kernel_operation_deadline
            .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            return Err(interaction_error("Kernel operation decision expired"));
        }
        if let Some(interaction) = &pending.user_domain_interaction {
            if custom_reply.is_some() || authorizing_terminal.is_some() {
                return Err(interaction_error(
                    "Invalid unattached decision reply authority",
                ));
            }
            return self
                .resolve_user_domain_interaction_locked(
                    interaction_id,
                    interaction,
                    choice_id,
                    passkey_verified,
                    take_host,
                )
                .map(|()| crate::local::InteractionOutcome::Answered);
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut session = if pending.kernel_wide_interaction.is_some() {
            None
        } else {
            Some(sessions.get_session(session_id)?.clone())
        };
        if session
            .as_ref()
            .is_some_and(|session| !self.agent_interaction_turn_is_live(&pending, session))
        {
            drop(sessions);
            drop(activity_mutation);
            self.withdraw_agent_interaction_locked(interaction_id, &pending)?;
            return Err(interaction_error(
                "Agent interaction was withdrawn because its turn ended",
            ));
        }
        let interaction = pending
            .kernel_wide_interaction
            .clone()
            .or_else(|| {
                session
                    .as_ref()?
                    .active_interactions()
                    .iter()
                    .find(|interaction| interaction.id() == interaction_id)
                    .cloned()
            })
            .ok_or_else(|| interaction_error("interaction is not active"))?;
        if let Some(AgentInteractionAnswer::Owner(id)) = agent_answer {
            let caller = self.agent_store.get_agent(id)?;
            let source = sessions.get_session(caller.session_id())?;
            let target = session
                .as_ref()
                .ok_or_else(|| interaction_error("owner-only kernel decision"))?;
            self.authorize_owner_card(&sessions, &source, &caller, target, &pending, &interaction)?;
        }
        // The authority limit is rechecked here, under the interaction lock: an answer from an
        // agent that no longer holds the decision by its current authority is refused.
        if let Some(agent) = as_holder.filter(|_| session.is_some()) {
            if !self.holder_may_answer(&sessions, &pending, &interaction, agent) {
                return Err(interaction_error(super::decision_holder::HOLDER_CHANGED));
            }
        }
        // Row 539: an answer being stored in the Vault is the only one that may settle its card, and its
        // reservation (made inside its deadline, under this mutation) carries it past the deadline; any
        // other answer, such as a cancel, waits for the store and is checked here under the same lock.
        let reserved_secret = self
            .pending_interactions
            .secret_store_in_progress(interaction_id);
        if reserved_secret && choice_id != "secret" {
            return Err(interaction_error(
                "The secret is being stored; answer again in a moment",
            ));
        }
        if !reserved_secret
            && interaction.asking_task_id().is_some()
            && interaction.timeout_sec().is_some_and(|seconds| {
                interaction
                    .requested_at_ms()
                    .saturating_add(seconds.saturating_mul(1000))
                    <= crate::session::unix_epoch_ms()
            })
        {
            drop(sessions);
            drop(activity_mutation);
            drop(_mutation);
            self.timeout_runtime_interaction(session_id, interaction_id)?;
            return Err(interaction_error("Question deadline elapsed"));
        }
        let review = super::owner_context_review::is_owner_context_review(&interaction);
        if let Some(owner) = pending
            .kernel_operation_owner
            .as_deref()
            .or(pending.terminal_credential_owner.as_deref())
        {
            let owner = if review {
                self.owner_context_review_owner(owner)
            } else {
                owner.to_owned()
            };
            if !(task_owner_answer
                || self.is_decision_owner_in(
                    session
                        .as_ref()
                        .map(crate::session::RuntimeSession::owner_user_id),
                    caller_user_id,
                    &owner,
                ))
                || (review
                    && session.as_ref().is_none_or(|session| {
                        self.owner_context_review_owner(session.owner_user_id()) != owner
                    }))
            {
                return Err(interaction_error(
                    "Only the operation owner can answer this decision",
                ));
            }
        }
        if !passkey_verified
            && interaction
                .choice(choice_id)
                .is_some_and(crate::session::RuntimeInteractionChoice::requires_passkey)
        {
            return Err(super::critical_approval_passkey::passkey_error(
                super::critical_approval_passkey::PASSKEY_REQUIRED,
                "approving this critical action needs your Chariox passkey",
            ));
        }
        if super::owner_context_review::is_owner_context_review(&interaction)
            && !terminal_answer
            && !self.answers_for_person(answerer)
        {
            return Err(interaction_error(
                "Only the owner's Chariox terminal can answer this review",
            ));
        }
        // Accepting an App's offer, choosing its files and saving its file each hand the payload to
        // one client by their own request; a reply never does it. An agent's own question may use
        // any choice id it likes: only the App offers reserve these.
        if !take_host
            && matches!(
                choice_id,
                "accept_host_action" | "choose_files" | "save_file"
            )
            && interaction.kernel_operation_id().is_some_and(|operation| {
                ["host_action:", "file_pick:", "file_export:"]
                    .iter()
                    .any(|prefix| operation.starts_with(prefix))
            })
        {
            return Err(interaction_error(
                "App host actions use the dedicated terminal acceptance path",
            ));
        }
        if take_host
            && (!pending
                .kernel_operation_owner
                .as_deref()
                .is_some_and(|owner| {
                    self.is_decision_owner_in(
                        session
                            .as_ref()
                            .map(crate::session::RuntimeSession::owner_user_id),
                        caller_user_id,
                        owner,
                    )
                })
                || !interaction.kernel_operation_id().is_some_and(|subject| {
                    subject
                        .strip_prefix("host_action:")
                        .is_some_and(|operation| interaction_id == format!("app_host_{operation}"))
                }))
        {
            return Err(interaction_error("Not an owner-bound App host offer"));
        }
        if interaction
            .choice(choice_id)
            .is_some_and(|choice| choice.vault_unlock().is_some())
            && custom_reply.is_none()
        {
            return Err(interaction_error("Enter the Vault passphrase to unlock."));
        }
        if !delivered_files.is_empty() && interaction.file_request().is_none() {
            return Err(interaction_error("This card did not ask for files."));
        }
        if choice_id == "files"
            && interaction.file_request().is_some()
            && delivered_files.is_empty()
        {
            return Err(interaction_error(
                "Choose at least one file to answer this request.",
            ));
        }
        if username.is_some()
            && interaction
                .custom_choice()
                .and_then(crate::session::RuntimeInteractionCustomChoice::username)
                .is_none()
        {
            return Err(interaction_error("This card does not ask for a username."));
        }
        let mut site_login_submitted = false;
        let (choice_id, resolved_reply) = if take_host {
            (choice_id, "accept_host_action".to_owned())
        } else if choice_id == "files" && !delivered_files.is_empty() {
            let names = delivered_files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let noun = if delivered_files.len() == 1 {
                "file"
            } else {
                "files"
            };
            (
                choice_id,
                format!("Provided {} {noun}: {names}", delivered_files.len()),
            )
        } else if let Some(choice) = interaction.choice(choice_id) {
            let reply = if let Some(reply) = custom_reply {
                if interaction
                    .kernel_operation_id()
                    .is_some_and(|id| id.starts_with("sudo:"))
                    && choice.requires_passkey()
                {
                    super::sudo_window_minutes(Some(reply))
                        .map_err(|error| interaction_error(&error.to_string()))?
                        .to_string()
                } else if interaction
                    .kernel_operation_id()
                    .is_some_and(|id| id.starts_with("access-"))
                    && choice.requires_passkey()
                {
                    let term =
                        crate::local::KernelAccessTerm::from_reply(reply).ok_or_else(|| {
                            interaction_error("Access term must be whole minutes or until_exit")
                        })?;
                    match term {
                        crate::local::KernelAccessTerm::Minutes(minutes)
                            if minutes == 0
                                || minutes
                                    > self
                                        .config_projection
                                        .snapshot()
                                        .user_config
                                        .kernel_access
                                        .grant_max_minutes =>
                        {
                            return Err(interaction_error("Access lifetime exceeds kernel policy"));
                        }
                        crate::local::KernelAccessTerm::UntilHolderExits
                            if interaction
                                .kernel_operation_id()
                                .is_some_and(|id| id.starts_with("access-extension:")) =>
                        {
                            return Err(interaction_error(
                                "An extension adds time; it cannot last until the agent exits",
                            ));
                        }
                        _ => {}
                    }
                    reply.to_owned()
                } else {
                    let custom_choice =
                        interaction
                            .custom_choice()
                            .ok_or_else(|| {
                                DaemonError::LocalTransport {
                            operation: "resolve runtime interaction",
                            message:
                                "custom_reply is only valid for interactions with a custom choice"
                                    .to_string(),
                        }
                            })?;
                    validate_runtime_interaction_custom_reply(custom_choice, reply)?;
                    reply.to_string()
                }
            } else {
                choice.reply().to_string()
            };
            (choice_id, reply)
        } else if interaction.choices().is_empty()
            && matches!(choice_id, "cancel" | "dismiss")
            && custom_reply.is_none_or(|reply| reply.trim().is_empty())
        {
            ("cancel", "cancel".to_owned())
        } else if let Some(custom_choice) = interaction.custom_choice() {
            if custom_choice.id() != choice_id {
                return Err(DaemonError::LocalTransport {
                    operation: "resolve runtime interaction",
                    message: format!(
                        "interaction {interaction_id} does not define choice {choice_id}"
                    ),
                });
            }
            if interaction.kind() != crate::session::RuntimeInteractionKind::Choice {
                return Err(DaemonError::LocalTransport {
                    operation: "resolve runtime interaction",
                    message: "custom choices are only valid for choice interactions".to_string(),
                });
            }
            let reply = custom_reply.ok_or_else(|| DaemonError::LocalTransport {
                operation: "resolve runtime interaction",
                message: if custom_choice.username().is_some() {
                    crate::session::runtime_card_copy("credential_secret", "missing_password_error")
                        .unwrap_or("Enter your password.")
                } else {
                    "custom_reply is required for the custom choice"
                }
                .to_string(),
            })?;
            if custom_choice.username().is_some() {
                match username {
                    Some(typed_username) => {
                        let login = crate::config::SiteLogin::new(typed_username, reply)?;
                        site_login_submitted = true;
                        // Blocking and forwarded sign-in cards carry the canonical SiteLogin pair to
                        // their Vault store; async secret cards already stored it via `store_card_secret`
                        // and never deliver `reply` to the agent.
                        let encoded = if interaction.secret_request().is_some() {
                            String::new()
                        } else {
                            login.canonical().to_string()
                        };
                        (choice_id, encoded)
                    }
                    None => {
                        // Older client omitted `username`: accept password-only without storing any
                        // unsubmitted prefill (`site_login_submitted` remains false).
                        validate_runtime_interaction_custom_reply(custom_choice, reply)?;
                        let encoded = if interaction.secret_request().is_some() {
                            String::new()
                        } else {
                            reply.to_string()
                        };
                        (choice_id, encoded)
                    }
                }
            } else {
                validate_runtime_interaction_custom_reply(custom_choice, reply)?;
                (choice_id, reply.to_string())
            }
        } else {
            return Err(DaemonError::LocalTransport {
                operation: "resolve runtime interaction",
                message: format!("interaction {interaction_id} does not define choice {choice_id}"),
            });
        };
        if super::agent_task_owner_interactions::is_blocked_task_decision(interaction_id)
            && choice_id == super::agent_task_owner_interactions::DISMISS_BLOCKED_TASK_CARD
        {
            self.dismiss_blocked_task_card(session_id, interaction_id)?;
            let decision_at_ms = crate::session::unix_epoch_ms();
            if session.is_some() {
                self.publish_outside_interaction(
                    session_id,
                    &interaction,
                    InteractionPhase::Resolved(crate::local::EventResolution {
                        via: if as_holder.is_some() {
                            crate::local::EventResolutionVia::ParentAgent
                        } else if terminal_answer || take_host {
                            crate::local::EventResolutionVia::Terminal
                        } else {
                            crate::local::EventResolutionVia::ExternalAgent
                        },
                        choice_id: Some(choice_id.into()),
                    }),
                )?;
            }
            let pending = self
                .pending_interactions
                .write()
                .remove(interaction_id)
                .ok_or_else(|| interaction_error("interaction is no longer pending"))?;
            self.withdraw_settled_child_decision(interaction_id, &pending);
            if let Some(mut room) = session.take() {
                room.remove_active_interaction(interaction_id);
                self.persist_session_activity(&mut room, decision_at_ms)?;
                sessions.restore_session(room);
            }
            drop(sessions);
            activity_mutation.record();
            if let Some(sender) = pending
                .responder
                .lock()
                .expect("pending interaction responder mutex poisoned")
                .take()
            {
                let _ = sender.send(super::PendingInteractionResolution {
                    status: "timed_out",
                    choice_id: None,
                    reply: None,
                    withdrawn: true,
                    files: Vec::new(),
                    site_login: false,
                });
            }
            drop(_mutation);
            self.session_snapshot(session_id)?;
            self.terminal_stream
                .notify_terminal_projection_change(session_id);
            self.person_inbox_changes.record_change();
            return Ok(crate::local::InteractionOutcome::Dismissed);
        }
        // A Vault passphrase is checked while its card stays on screen: the waiter
        // closes the card when the Vault is open, or shows the refusal in it.
        let holds_card = pending.terminal_credential_owner.is_some()
            && interaction.id().starts_with("vault-unlock-")
            && custom_reply.is_some()
            && interaction
                .choice(choice_id)
                .is_none_or(|choice| choice.vault_unlock().is_some());
        if holds_card
            && pending
                .checking_answer
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(interaction_error("The Vault is checking a passphrase"));
        }
        // Validate the decision after waiting for the session writer. Its time
        // is pinned before publication so a slow commit cannot bank elevation.
        if pending
            .kernel_operation_deadline
            .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            return Err(interaction_error("Kernel operation decision expired"));
        }
        self.record_task_question_answer(session_id, &interaction, choice_id, &resolved_reply)?;
        if let (Some(session_ref), Some(agent_id)) = (session.as_ref(), interaction.agent_id()) {
            if caller_user_id
                .is_some_and(|uid| !self.config_projection.is_the_kernel_owners_login(uid))
            {
                let now = crate::session::unix_epoch_ms();
                let _ = self.prompt_state_owner.mark_turn_written_by(
                    session_ref,
                    agent_id,
                    Ok((crate::session::PromptWriter::Guest, None)),
                    now,
                );
                self.provider_store
                    .write()
                    .set_agent_took_guest_words_since_owner_turn(session_id, agent_id, true);
                if let Some(active) = self
                    .prompt_state_owner
                    .active_prompt_for_agent(session_ref, agent_id)
                {
                    if let Ok(Some(task)) =
                        self.durable_state_store
                            .agent_turn_task(session_id, agent_id, active.id())
                    {
                        let _ = self.keep_guest_mark(&task, &active);
                    }
                }
            }
        }
        let final_site_login = stored_has_username.unwrap_or(site_login_submitted);
        self.record_async_question_resolution(
            &interaction,
            &super::PendingInteractionResolution {
                status: "answered",
                choice_id: Some(choice_id.into()),
                reply: Some(resolved_reply.clone()),
                files: delivered_files.clone(),
                withdrawn: false,
                site_login: final_site_login,
            },
            caller_user_id,
            answerer,
        )?;
        if let Some(terminal) = authorizing_terminal {
            self.sudo_turns
                .lock()
                .expect("access state poisoned")
                .get_mut(interaction_id)
                .ok_or_else(|| interaction_error("sudo request revoked before the decision"))?
                .terminal_id = terminal.into();
        }
        let decision_at = (std::time::Instant::now(), crate::session::unix_epoch_ms());
        // Keep the decision and its responder available if the event commit fails.
        let answered = crate::local::EventResolution {
            via: if as_holder.is_some() {
                crate::local::EventResolutionVia::ParentAgent
            } else if terminal_answer || take_host {
                crate::local::EventResolutionVia::Terminal
            } else {
                crate::local::EventResolutionVia::ExternalAgent
            },
            choice_id: Some(choice_id.into()),
        };
        if session.is_some() && !holds_card {
            self.publish_outside_interaction(
                session_id,
                &interaction,
                InteractionPhase::Resolved(answered),
            )?;
        } else if pending.kernel_wide_interaction.is_some() && !holds_card {
            // A kernel-wide card has no Room event; the person's cards source still hears its end.
            self.queue_person_card(
                session_id,
                &interaction,
                &InteractionPhase::Resolved(answered),
            );
        }
        if let Some(session) = session.as_mut() {
            self.persist_session_activity(session, decision_at.1)?;
        }
        self.answer_goal_native_approval(pending.goal_approval.as_ref())?;
        let pending = {
            let mut store = self.pending_interactions.write();
            if holds_card {
                store.get(interaction_id).cloned()
            } else {
                store.remove(interaction_id)
            }
            .ok_or_else(|| interaction_error("interaction is no longer pending"))?
        };
        if !holds_card {
            self.withdraw_settled_child_decision(interaction_id, &pending);
        }
        // MP-08/MP-10/MP-11: pin time at the winning fresh decision, before
        // waking its consumer. Scheduler delays cannot bank elevation time.
        if passkey_verified
            && interaction
                .kernel_operation_id()
                .is_some_and(|id| id.starts_with("sudo:"))
            && interaction
                .choice(choice_id)
                .is_some_and(crate::session::RuntimeInteractionChoice::requires_passkey)
        {
            self.sudo_verified_at
                .lock()
                .expect("sudo verification clocks poisoned")
                .insert(interaction_id.to_owned(), decision_at);
        }
        if pending.passkey_prompt.is_some() {
            // Every terminal closes the popup; a later answer is told why.
            self.passkey_prompts
                .record_answered(session_id, interaction_id);
        }
        if let Some(mut session) = session.take() {
            if !holds_card {
                session.remove_active_interaction(interaction_id);
            }
            sessions.restore_session(session);
        }
        // The count reads the Room store: record it only after this write lock is released.
        drop(sessions);
        activity_mutation.record();
        if let Some(card) = pending.kernel_wide_interaction.as_ref() {
            super::calls_runtime::log_card_choice(card, choice_id, answerer);
        }
        if let Some(sender) = pending
            .responder
            .lock()
            .expect("pending interaction responder mutex poisoned")
            .take()
        {
            let _ = sender.send(super::PendingInteractionResolution {
                status: "answered",
                choice_id: Some(choice_id.to_string()),
                reply: Some(resolved_reply),
                files: delivered_files,
                withdrawn: false,
                site_login: final_site_login,
            });
        }
        // Release the interaction mutation lock before the durable snapshot read so
        // concurrent card answers never wait behind SQLite snapshot I/O.
        drop(_mutation);
        if pending.kernel_wide_interaction.is_none() {
            self.session_snapshot(session_id)?;
            self.terminal_stream
                .notify_terminal_projection_change(session_id);
        }
        self.person_inbox_changes.record_change();
        crate::logging::debug_with_fields(
            "runtime.interaction",
            "resolved runtime interaction",
            serde_json::json!({
                "session_id": session_id,
                "interaction_id": interaction_id,
                "choice_id": choice_id,
                "pending_interaction_count_after": self.pending_interactions.write().len(),
            }),
        );
        Ok(crate::local::InteractionOutcome::Answered)
    }

    pub fn timeout_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<(), DaemonError> {
        self.timeout_runtime_interaction_if_current(session_id, interaction_id, None)
    }

    /// A refused passphrase keeps its card: the same interaction takes the refusal
    /// and a fresh responder, so no client ever sees it leave.
    pub fn rearm_vault_card(
        &self,
        session_id: &str,
        refreshed: crate::session::RuntimeInteraction,
    ) -> Result<tokio::sync::oneshot::Receiver<super::PendingInteractionResolution>, DaemonError>
    {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        let pending = self
            .pending_interactions
            .write()
            .get(refreshed.id())
            .filter(|pending| {
                pending.session_id == session_id && pending.belongs_to(&self.session_store)
            })
            .cloned()
            .ok_or_else(|| interaction_error("interaction is no longer pending"))?;
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(session_id)?.clone();
        let id = refreshed.id().to_owned();
        if !session.update_active_interaction(&id, |_| refreshed) {
            return Err(interaction_error("interaction is not active"));
        }
        self.persist_session_activity(&mut session, crate::session::unix_epoch_ms())?;
        let (sender, receiver) = tokio::sync::oneshot::channel();
        *pending
            .responder
            .lock()
            .expect("pending interaction responder mutex poisoned") = Some(sender);
        pending
            .checking_answer
            .store(false, std::sync::atomic::Ordering::SeqCst);
        sessions.restore_session(session);
        drop(sessions);
        activity_mutation.record();
        self.session_snapshot(session_id)?;
        self.person_inbox_changes.record_change();
        self.terminal_stream
            .notify_terminal_projection_change(session_id);
        Ok(receiver)
    }

    /// The Vault was unlocked somewhere else: this unlock card is answered "unlocked"
    /// (naming where), which closes it for every client and lets the operation go on.
    pub fn settle_vault_unlocked(
        &self,
        session_id: &str,
        interaction_id: &str,
        surface: crate::local::VaultUnlockSurface,
    ) -> Result<(), DaemonError> {
        self.settle_runtime_interaction_if_current(
            session_id,
            interaction_id,
            None,
            Settlement::VaultUnlocked(surface),
        )
    }

    /// A wake source a card follows occurred: the card closes for every client and the
    /// asking agent is told what happened, in the kernel's words.
    pub fn settle_card_condition_met(
        &self,
        session_id: &str,
        interaction_id: &str,
        how: String,
    ) -> Result<(), DaemonError> {
        self.settle_runtime_interaction_if_current(
            session_id,
            interaction_id,
            None,
            Settlement::ConditionMet(how),
        )
    }

    pub fn settle_card_unavailable(
        &self,
        session_id: &str,
        interaction_id: &str,
        reason: String,
    ) -> Result<(), DaemonError> {
        self.settle_runtime_interaction_if_current(
            session_id,
            interaction_id,
            None,
            Settlement::Unavailable(reason),
        )
    }

    pub fn withdraw_runtime_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<(), DaemonError> {
        self.settle_runtime_interaction_if_current(
            session_id,
            interaction_id,
            None,
            Settlement::Withdrawn,
        )
    }

    pub fn timeout_runtime_interaction_if_current(
        &self,
        session_id: &str,
        interaction_id: &str,
        expected: Option<&super::PendingInteraction>,
    ) -> Result<(), DaemonError> {
        self.settle_runtime_interaction_if_current(
            session_id,
            interaction_id,
            expected,
            Settlement::TimedOut,
        )
    }

    pub fn settle_runtime_interaction_if_current(
        &self,
        session_id: &str,
        interaction_id: &str,
        expected: Option<&super::PendingInteraction>,
        settlement: Settlement,
    ) -> Result<(), DaemonError> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        self.settle_runtime_interaction_locked(session_id, interaction_id, expected, settlement)
    }

    pub fn settle_runtime_interaction_locked(
        &self,
        session_id: &str,
        interaction_id: &str,
        expected: Option<&super::PendingInteraction>,
        settlement: Settlement,
    ) -> Result<(), DaemonError> {
        // An answer that is being stored in the Vault settles the card itself; a timeout waits for it.
        if self
            .pending_interactions
            .secret_store_in_progress(interaction_id)
        {
            return Ok(());
        }
        crate::logging::debug_with_fields(
            "runtime.interaction",
            "timeout runtime interaction requested",
            serde_json::json!({
                "session_id": session_id,
                "interaction_id": interaction_id,
                "pending_interaction_count_before": self.pending_interactions.write().len(),
            }),
        );
        let pending = {
            let pending = self.pending_interactions.write();
            if !pending.get(interaction_id).is_some_and(|value| {
                value.session_id == session_id
                    && value.belongs_to(&self.session_store)
                    && expected.is_none_or(|expected| {
                        std::sync::Arc::ptr_eq(&value.responder, &expected.responder)
                    })
            }) {
                let orphan = expected.is_none() && !pending.contains_key(interaction_id);
                drop(pending);
                if orphan {
                    let activity_mutation = self.begin_managed_activity_mutation();
                    let mut sessions = self.session_store.write();
                    let Ok(mut session) = sessions.get_session(session_id) else {
                        return Ok(());
                    };
                    if !session.active_interactions().iter().any(|interaction| {
                        interaction.id() == interaction_id
                            && (interaction.kernel_operation_id().is_some()
                                || matches!(&settlement, Settlement::Withdrawn))
                    }) {
                        return Ok(());
                    }
                    if let Some(interaction) = session.remove_active_interaction(interaction_id) {
                        if matches!(
                            &settlement,
                            Settlement::ConditionMet(_) | Settlement::Withdrawn
                        ) {
                            let resolution = settlement.resolution(&interaction);
                            self.publish_outside_interaction(
                                session_id,
                                &interaction,
                                settlement.phase(&resolution),
                            )?;
                        }
                    }
                    sessions.restore_session(session);
                    drop(sessions);
                    activity_mutation.record();
                    self.session_snapshot(session_id)?;
                    self.terminal_stream
                        .notify_terminal_projection_change(session_id);
                    self.person_inbox_changes.record_change();
                }
                return Ok(());
            }
            pending
                .get(interaction_id)
                .expect("checked pending interaction")
                .clone()
        };
        if !self.agent_interaction_is_live(&pending) {
            return self.withdraw_agent_interaction_locked(interaction_id, &pending);
        }
        if pending.async_task_id.is_some() {
            let session = self.session_store.get_session(session_id)?;
            let interaction = session
                .active_interactions()
                .iter()
                .find(|i| i.id() == interaction_id)
                .ok_or_else(|| interaction_error("question is not active"))?;
            self.record_async_question_resolution(
                interaction,
                &settlement.resolution(interaction),
                None,
                None,
            )?;
        }
        let consume = || {
            self.pending_interactions.write().remove(interaction_id);
            self.withdraw_settled_child_decision(interaction_id, &pending);
            if pending.passkey_prompt.is_some() {
                let reason = if pending
                    .kernel_operation_deadline
                    .is_some_and(|deadline| std::time::Instant::now() >= deadline)
                {
                    crate::local::PasskeyPromptClosureReason::Expired
                } else {
                    crate::local::PasskeyPromptClosureReason::Revoked
                };
                self.passkey_prompts
                    .record_closed(session_id, interaction_id, reason);
            }
        };
        if let Some(interaction) = &pending.user_domain_interaction {
            consume();
            self.finish_user_domain_interaction(
                &pending,
                interaction_id,
                settlement.resolution(interaction),
            );
            return Ok(());
        }
        if let Some(interaction) = pending.kernel_wide_interaction.as_ref() {
            consume();
            // A kernel-wide card has no Room event; the person's cards source still hears its end.
            let resolution = settlement.resolution(interaction);
            self.queue_person_card(session_id, interaction, &settlement.phase(&resolution));
            self.person_inbox_changes.record_change();
            if let Some(sender) = pending
                .responder
                .lock()
                .expect("interaction responder")
                .take()
            {
                let _ = sender.send(settlement.resolution(interaction));
            }
            return Ok(());
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(session_id)?.clone();
        if !self.agent_interaction_turn_is_live(&pending, &session) {
            drop(sessions);
            drop(activity_mutation);
            return self.withdraw_agent_interaction_locked(interaction_id, &pending);
        }
        let Some(interaction) = session.remove_active_interaction(interaction_id) else {
            drop(sessions);
            drop(activity_mutation);
            return self.withdraw_agent_interaction_locked(interaction_id, &pending);
        };
        let resolution = settlement.resolution(&interaction);
        self.publish_outside_interaction(session_id, &interaction, settlement.phase(&resolution))?;
        // The provider continues its turn with the timeout reply, so the goal leaves the wait.
        self.answer_goal_native_approval(pending.goal_approval.as_ref())?;
        consume();
        sessions.restore_session(session);
        drop(sessions);
        activity_mutation.record();
        if let Some(sender) = pending
            .responder
            .lock()
            .expect("pending interaction responder mutex poisoned")
            .take()
        {
            let _ = sender.send(resolution);
        }
        crate::logging::debug_with_fields(
            "runtime.interaction",
            "timed out runtime interaction",
            serde_json::json!({
                "session_id": session_id,
                "interaction_id": interaction_id,
                "pending_interaction_count_after": self.pending_interactions.write().len(),
            }),
        );
        self.session_snapshot(session_id)?;
        self.person_inbox_changes.record_change();
        self.terminal_stream
            .notify_terminal_projection_change(session_id);
        self.person_inbox_changes.record_change();
        Ok(())
    }
}

/// How a pending interaction ends when no one picks one of its choices.
#[derive(Clone)]
pub enum Settlement {
    TimedOut,
    Withdrawn,
    VaultUnlocked(crate::local::VaultUnlockSurface),
    /// The wake source the card follows occurred; the text is kernel-written.
    ConditionMet(String),
    Unavailable(String),
}

impl Settlement {
    pub fn resolution(
        &self,
        interaction: &crate::session::RuntimeInteraction,
    ) -> super::PendingInteractionResolution {
        match self {
            Self::TimedOut => timeout_runtime_interaction_resolution(interaction),
            Self::Withdrawn => super::PendingInteractionResolution {
                status: "cancelled",
                choice_id: None,
                reply: None,
                files: Vec::new(),
                withdrawn: true,
                site_login: false,
            },
            Self::VaultUnlocked(surface) => super::PendingInteractionResolution {
                status: "answered",
                choice_id: Some("unlocked".into()),
                reply: Some(surface.as_str().into()),
                files: Vec::new(),
                withdrawn: false,
                site_login: false,
            },
            Self::ConditionMet(how) => super::PendingInteractionResolution {
                status: "answered",
                choice_id: Some("condition_met".into()),
                reply: Some(how.clone()),
                files: Vec::new(),
                withdrawn: false,
                site_login: false,
            },
            Self::Unavailable(reason) => super::PendingInteractionResolution {
                status: "unavailable",
                choice_id: None,
                reply: Some(reason.clone()),
                files: Vec::new(),
                withdrawn: false,
                site_login: false,
            },
        }
    }

    pub fn phase(&self, resolution: &super::PendingInteractionResolution) -> InteractionPhase<'_> {
        if matches!(self, Self::Withdrawn) {
            return InteractionPhase::cancelled();
        }
        let event = crate::local::EventResolution {
            via: self.via(),
            choice_id: resolution.choice_id.clone(),
        };
        match self {
            Self::ConditionMet(reason) | Self::Unavailable(reason) => {
                InteractionPhase::Recovered(event, reason)
            }
            _ => InteractionPhase::Resolved(event),
        }
    }

    pub fn via(&self) -> crate::local::EventResolutionVia {
        match self {
            Self::TimedOut => crate::local::EventResolutionVia::Timeout,
            Self::Withdrawn => crate::local::EventResolutionVia::Cancelled,
            Self::VaultUnlocked(_) | Self::ConditionMet(_) | Self::Unavailable(_) => {
                crate::local::EventResolutionVia::Terminal
            }
        }
    }
}

pub fn timeout_runtime_interaction_resolution(
    interaction: &crate::session::RuntimeInteraction,
) -> super::PendingInteractionResolution {
    if interaction.kernel_operation_id().is_some() {
        return super::PendingInteractionResolution {
            status: "timed_out",
            choice_id: None,
            reply: None,
            files: Vec::new(),
            withdrawn: false,
            site_login: false,
        };
    }
    let Some(default_choice_id) = interaction.default_on_timeout() else {
        return super::PendingInteractionResolution {
            status: "timed_out",
            choice_id: None,
            reply: None,
            files: Vec::new(),
            withdrawn: false,
            site_login: false,
        };
    };
    let Some(choice) = interaction.choice(default_choice_id) else {
        return super::PendingInteractionResolution {
            status: "timed_out",
            choice_id: None,
            reply: None,
            files: Vec::new(),
            withdrawn: false,
            site_login: false,
        };
    };
    super::PendingInteractionResolution {
        status: "timed_out",
        choice_id: Some(choice.id().to_string()),
        reply: Some(choice.reply().to_string()),
        files: Vec::new(),
        withdrawn: false,
        site_login: false,
    }
}

pub fn validate_runtime_interaction_custom_reply(
    custom_choice: &crate::session::RuntimeInteractionCustomChoice,
    reply: &str,
) -> Result<(), DaemonError> {
    let reply_len = reply.chars().count();
    if reply_len < custom_choice.min_length() {
        return Err(DaemonError::LocalTransport {
            operation: "resolve runtime interaction",
            message: format!(
                "custom_reply must be at least {} characters",
                custom_choice.min_length()
            ),
        });
    }
    if let Some(max_length) = custom_choice.max_length() {
        if reply_len > max_length {
            return Err(DaemonError::LocalTransport {
                operation: "resolve runtime interaction",
                message: format!("custom_reply must be at most {max_length} characters"),
            });
        }
    }
    Ok(())
}

/// Holds one secret card for the store of its answer; dropping it releases the card.
pub struct SecretStoreReservation {
    pub store: super::PendingInteractionStore,
    pub interaction_id: String,
}

impl Drop for SecretStoreReservation {
    fn drop(&mut self) {
        self.store
            .storing_secrets
            .lock()
            .expect("secret store set poisoned")
            .remove(&self.interaction_id);
    }
}

impl KernelRuntimeOwnedState {
    /// Row 539: a secret answer is stored only for a card that is still open and inside its deadline,
    /// and only once. Reserving it under the interaction mutation keeps a timeout or a withdrawal from
    /// settling the card between the store and the answer: whichever reaches the card first wins, and a
    /// rejected answer never reaches the Vault.
    pub fn reserve_secret_store(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<SecretStoreReservation, DaemonError> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| interaction_error("Interaction store is unavailable"))?;
        let live = self
            .pending_interactions
            .write()
            .get(interaction_id)
            .is_some_and(|pending| {
                pending.session_id == session_id && pending.belongs_to(&self.session_store)
            });
        let card = self
            .session_store
            .get_session(session_id)?
            .active_interactions()
            .iter()
            .find(|card| card.id() == interaction_id)
            .cloned();
        let Some(card) = card.filter(|_| live) else {
            return Err(interaction_error("This secret request is no longer open"));
        };
        if card.timeout_sec().is_some_and(|seconds| {
            crate::session::unix_epoch_ms()
                >= card
                    .requested_at_ms()
                    .saturating_add(seconds.saturating_mul(1000))
        }) {
            return Err(interaction_error("This secret request expired"));
        }
        let mut storing = self
            .pending_interactions
            .storing_secrets
            .lock()
            .expect("secret store set poisoned");
        if storing.contains_key(interaction_id) {
            return Err(interaction_error("This secret is already being stored"));
        }
        storing.insert(interaction_id.to_owned(), crate::session::unix_epoch_ms());
        Ok(SecretStoreReservation {
            store: self.pending_interactions.clone(),
            interaction_id: interaction_id.to_owned(),
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn interaction(default_on_timeout: Option<&str>) -> crate::session::RuntimeInteraction {
        crate::session::RuntimeInteraction::new(
            "interaction-1".to_string(),
            "agent-1".to_string(),
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Info,
            Some("Pick".to_string()),
            "Pick one".to_string(),
            vec![
                crate::session::RuntimeInteractionChoice::new(
                    "yes".to_string(),
                    "Yes".to_string(),
                    "User picked yes.".to_string(),
                    None,
                ),
                crate::session::RuntimeInteractionChoice::new(
                    "no".to_string(),
                    "No".to_string(),
                    "User picked no.".to_string(),
                    None,
                ),
            ],
            None,
            Some(1),
            default_on_timeout.map(ToOwned::to_owned),
        )
    }

    #[test]
    fn timeout_runtime_interaction_resolution_cases() {
        {
            eprintln!("case: timeout_without_default_returns_explicit_timeout_result");
            let resolution = timeout_runtime_interaction_resolution(&interaction(None));

            assert_eq!(resolution.status, "timed_out");
            assert_eq!(resolution.choice_id, None);
            assert_eq!(resolution.reply, None);
        }
        {
            eprintln!("case: timeout_with_default_returns_timed_out_status_never_answered");
            let resolution = timeout_runtime_interaction_resolution(&interaction(Some("no")));

            assert_eq!(resolution.status, "timed_out");
            assert!(resolution.is_timed_out());
            assert_eq!(resolution.explicit_choice(), None);
            assert_eq!(resolution.choice_id.as_deref(), Some("no"));
            assert_eq!(resolution.reply.as_deref(), Some("User picked no."));
        }
    }

    #[test]
    fn row691_unavailable_settlement_carries_plain_reason_to_outside_event_phase() {
        let reason = "The sign-in popup was interrupted by a restart. Start the sign-in again from the original page.";
        let settlement = Settlement::Unavailable(reason.into());
        let resolution = settlement.resolution(&interaction(None));
        assert_eq!(resolution.status, "unavailable");
        assert_eq!(resolution.choice_id, None);
        assert_eq!(resolution.reply.as_deref(), Some(reason));
        match settlement.phase(&resolution) {
            InteractionPhase::Recovered(_, summary) => assert_eq!(summary, reason),
            _ => panic!("unavailable settlement must carry its plain reason in the event phase"),
        }
    }

    #[test]
    fn explicit_choice_distinguishes_owner_answer_from_timeout() {
        let answered = super::super::PendingInteractionResolution {
            status: "answered",
            choice_id: Some("deny".to_string()),
            reply: Some("deny".to_string()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(answered.explicit_choice(), Some("deny"));
        assert!(!answered.is_timed_out());

        let timed_out_with_default = super::super::PendingInteractionResolution {
            status: "timed_out",
            choice_id: Some("deny".to_string()),
            reply: Some("deny".to_string()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(timed_out_with_default.explicit_choice(), None);
        assert!(timed_out_with_default.is_timed_out());

        let unavailable = super::super::PendingInteractionResolution {
            status: "unavailable",
            choice_id: Some("deny".to_string()),
            reply: Some("replaced".to_string()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        };
        assert_eq!(unavailable.explicit_choice(), None);
        assert!(!unavailable.is_timed_out());
    }
}
