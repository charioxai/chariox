// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An external agent answers the person's cards on their behalf under the access the person
//! already gave it. Secret entry, Vault unlock, passkeys and payments stay the person's own
//! (`PendingInteraction::person_only`).
use super::*;
use crate::runtime::command::KernelCaller;
use crate::runtime::state::pending_runtime_state::CardDelegate;
use crate::runtime::state::PendingInteraction;

/// An answer an external agent gives for the person: its local grant, the same agent forwarded
/// through the person's other kernel, or an agent driving this Room through reach.
fn answers_for_person(answerer: &KernelCaller) -> bool {
    answerer.connection_class == Some(KernelConnectionClass::ExternalAgent)
        || (answerer.connection_class == Some(KernelConnectionClass::KernelAgent)
            && answerer.caller_id.starts_with(super::reach::REACH_PREFIX))
}

// Recovery of a stalled provider remains an owner's decision even when a
// parent can also resume the child. Require the kernel's own operation.
fn owner_decision(pending: &PendingInteraction, interaction: &RuntimeInteraction) -> bool {
    pending.holder == crate::runtime::state::DecisionHolder::User
        || (pending.kernel_operation_owner.is_some()
            && crate::runtime::state::provider_stall::is_provider_stall_decision(interaction))
}

impl KernelRuntimeState {
    /// Whether `request` answers, for the owner, the question about an App update the kernel began:
    /// any agent of theirs may say yes or "Not now" as they would. Never in a turn a guest wrote in,
    /// and never for an install the agent may have begun itself.
    pub fn answers_update_question_for_owner(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: &LocalDaemonRequest,
    ) -> bool {
        let LocalDaemonRequest::AnswerUserDomainInteraction(answer) = request else {
            return false;
        };
        let owner = crate::runtime::command::command_caller_user_id(command);
        self.owned
            .user_domain_interactions(&owner)
            .iter()
            .any(|question| {
                question.id() == answer.interaction_id
                    && question
                        .app_install()
                        .is_some_and(|install| self.asks_about_an_update(&owner, install))
            })
            && self.carries_owners_consent(command)
            && !self.answers_a_person_only_card(request)
    }

    /// A question of the kernel's own update check, or one raised because nobody who asked for the
    /// update could say yes to its new rights.
    fn asks_about_an_update(
        &self,
        owner: &str,
        install: &crate::local::AppInstallPresentation,
    ) -> bool {
        crate::runtime::store::is_auto_update_request_id(&install.request_id)
            || self
                .durable_state_store()
                .first_app_install_status(owner, &install.request_id)
                .is_ok_and(|operation| {
                    operation
                        .input
                        .is_some_and(|input| input.asks_owner && input.update.is_some())
                })
    }

    /// The name of the agent answering for the person in this state, if one is.
    pub fn answering_agent(&self) -> Option<String> {
        self.forwarded_answering_assistant
            .clone()
            .or_else(|| self.asking_agent(self.interaction_answerer.as_ref()?))
    }

    /// The agent behind a request, by the name the person knows; `None` when the request comes
    /// from the person's own client.
    pub fn asking_agent(&self, caller: &KernelCaller) -> Option<String> {
        if !answers_for_person(caller) {
            return None;
        }
        Some(match self.reach_for_id(&caller.caller_id) {
            Some(reach) => self.agent_notice_name(&reach.agent_id),
            None => self.outside_agent_name(caller),
        })
    }

    fn outside_agent_name(&self, caller: &KernelCaller) -> String {
        match self.access_grant_summary(&caller.caller_id) {
            Some(grant) => crate::runtime::kernel_access::requester::harness_name(
                grant.holder_harness.as_deref(),
            )
            .map_or_else(
                || crate::runtime::kernel_gateway::harness_name(&grant),
                str::to_owned,
            ),
            None => self
                .gateway_origin(&caller.caller_id)
                .map_or_else(|| "An external agent".to_owned(), |origin| origin.harness),
        }
    }

    /// Why only the person answers the open decision `interaction`, by the rule its answer
    /// path applies; `None` when an agent acting for them may answer it.
    pub fn decision_person_only(
        &self,
        interaction: &crate::session::RuntimeInteraction,
    ) -> Option<&'static str> {
        match self
            .owned
            .pending_interactions
            .write()
            .get(interaction.id())
        {
            Some(pending) => pending.person_only(interaction),
            None => Some("it is no longer open"),
        }
    }

    /// The person's open cards, oldest first, each with why only the person answers it, if so.
    pub fn list_owner_interactions(&self, owner: &str) -> Vec<OwnerInteraction> {
        self.owner_interactions_for(owner, CardDelegate::Ordinary)
    }

    pub(super) fn local_card_delegate(&self, reach: &str) -> CardDelegate {
        self.owner_assistant(reach)
            .map(|(reach, _)| CardDelegate::LocalAssistant(reach.agent_id))
            .unwrap_or_default()
    }

    pub fn list_owner_interactions_for(
        &self,
        owner: &str,
        command: &crate::runtime::command::KernelCommand,
    ) -> Vec<OwnerInteraction> {
        let delegate = if let Some(id) = command.reach_caller_id() {
            self.local_card_delegate(&id)
        } else if self.is_owner_assistant(command) {
            CardDelegate::RemoteAssistant
        } else {
            CardDelegate::Ordinary
        };
        self.owner_interactions_for(owner, delegate)
    }

    fn owner_interactions_for(&self, owner: &str, delegate: CardDelegate) -> Vec<OwnerInteraction> {
        let now = std::time::Instant::now();
        let pending = self
            .owned
            .pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| pending.belongs_to(&self.owned.session_store))
            .map(|(id, pending)| (id.clone(), pending.clone()))
            .collect::<Vec<_>>();
        let mut cards = pending
            .into_iter()
            .filter_map(|(id, pending)| {
                let interaction = if let Some(recorded) = &pending.kernel_operation_owner {
                    if !self.owned.kernel_decision_owner_matches(owner, recorded) {
                        return None;
                    }
                    self.owned
                        .open_kernel_decision(&id, &pending, now, &|session| {
                            self.owned.session_store.get_session(session).ok()
                        })
                        .filter(|card| owner_decision(&pending, card))?
                } else {
                    self.owner_card(owner, &id, &pending)?
                };
                let listed = crate::runtime::state::provider_stall::listed_with_cards(&interaction)
                    || (pending.kernel_operation_owner.is_some()
                        && crate::runtime::state::agent_deadline_status::is_deadline_status_decision(
                            &interaction,
                        ));
                if !listed {
                    return None;
                }
                let reply_choice = interaction.custom_choice().filter(|custom| {
                    custom.input_kind() == crate::session::RuntimeInteractionInputKind::Text
                });
                Some((
                    interaction.requested_at_ms(),
                    OwnerInteraction {
                        session_id: (!pending.session_id.is_empty())
                            .then(|| pending.session_id.clone()),
                        interaction_id: id,
                        title: interaction.title().map(str::to_owned),
                        message: interaction.message().to_owned(),
                        choices: interaction
                            .choices()
                            .iter()
                            .map(|choice| OwnerInteractionChoice {
                                id: choice.id().to_owned(),
                                label: choice.label().to_owned(),
                                description: choice.description().map(str::to_owned),
                            })
                            .collect(),
                        reply_choice_id: reply_choice.map(|choice| choice.id().to_owned()),
                        reply_choice_description: reply_choice
                            .and_then(|choice| choice.description())
                            .map(str::to_owned),
                        person_only: pending
                            .person_only_for(&interaction, &delegate)
                            .map(str::to_owned),
                    },
                ))
            })
            .collect::<Vec<_>>();
        cards.sort_by_key(|(at, _)| *at);
        cards.into_iter().map(|(_, card)| card).collect()
    }

    /// The card `id`, when it is open and belongs to `owner`: a card of one of their Rooms,
    /// whichever agent asked, or a kernel-wide card of theirs. Decisions currently held by an
    /// ancestor agent stay with that agent except for shared stall recovery.
    fn owner_card(
        &self,
        owner: &str,
        id: &str,
        pending: &PendingInteraction,
    ) -> Option<RuntimeInteraction> {
        let session = self
            .owned
            .session_store
            .get_session(&pending.session_id)
            .ok();
        let card_owner = pending
            .kernel_operation_owner
            .as_deref()
            .or(pending.terminal_credential_owner.as_deref())
            .or(session.as_ref().map(|session| session.owner_user_id()))?;
        if !self.access_owned_by(owner, card_owner) {
            return None;
        }
        pending
            .kernel_wide_interaction
            .clone()
            .or_else(|| pending.user_domain_interaction.clone())
            .or_else(|| {
                session?
                    .active_interactions()
                    .iter()
                    .find(|interaction| interaction.id() == id)
                    .cloned()
            })
            .filter(|card| owner_decision(pending, card))
    }

    /// The card an agent answers for the person: refused, with the reason, when it is not the
    /// person's or the person keeps it.
    pub fn delegated_card(
        &self,
        owner: Option<&str>,
        interaction_id: &str,
    ) -> Result<RuntimeInteraction, DaemonError> {
        let pending = self
            .owned
            .pending_interactions
            .write()
            .get(interaction_id)
            .cloned()
            .ok_or_else(crate::runtime::state::passkey_prompts::interaction_closed)?;
        let interaction = owner
            .and_then(|owner| self.owner_card(owner, interaction_id, &pending))
            .ok_or_else(|| error("this card is not the person's you act for"))?;
        let delegate = match &self.interaction_answerer {
            Some(caller) if caller.connection_class == Some(KernelConnectionClass::KernelAgent) => {
                self.local_card_delegate(&caller.caller_id)
            }
            _ if self.forwarded_answering_assistant.is_some() => CardDelegate::RemoteAssistant,
            _ => CardDelegate::Ordinary,
        };
        if let Some(reason) = pending.person_only_for(&interaction, &delegate) {
            return Err(error(format!(
                "the person must answer this card in a Chariox client: {reason}"
            )));
        }
        Ok(interaction)
    }

    /// The card's Room shows every client who answered it for the person.
    pub fn record_delegated_answer(
        &self,
        session_id: &str,
        agent: &str,
        interaction: &RuntimeInteraction,
        choice_id: &str,
    ) {
        let card = interaction.title().unwrap_or("a card");
        let choice = interaction
            .choice(choice_id)
            .map_or(choice_id, |choice| choice.label());
        self.owned.record_internal_notice(
            session_id,
            None,
            self.owned
                .attachment_store
                .list_session_attachment_ids(session_id),
            format!("{agent} answered \"{card}\" on the owner's behalf: {choice}."),
        );
    }
}

impl crate::runtime::state::KernelRuntimeOwnedState {
    /// Whether `answerer` is an external agent answering for the person.
    pub fn answers_for_person(&self, answerer: Option<&KernelCaller>) -> bool {
        answerer.is_some_and(answers_for_person)
    }
}
