// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! An external agent answers the person's cards on their behalf under the access the person
//! already gave it. Secret entry, Vault unlock, passkeys and payments stay the person's own
//! (`PendingInteraction::person_only`).
use super::*;
use crate::runtime::command::{ForwardedAgent, KernelCaller};
use crate::runtime::state::owner_consent::{is_under_sudo, OwnerConsent};
use crate::runtime::state::pending_runtime_state::CardDelegate;
use crate::runtime::state::PendingInteraction;

/// An answer an external agent gives for the person: its local grant, the same agent forwarded
/// through the person's other kernel, or an agent driving this Room through reach.
fn answers_for_person(answerer: &KernelCaller) -> bool {
    answerer.connection_class == Some(KernelConnectionClass::ExternalAgent)
        || (answerer.connection_class == Some(KernelConnectionClass::KernelAgent)
            && answerer.caller_id.starts_with(super::reach::REACH_PREFIX))
}

/// An agent on another machine that answers a card in the owner's place.
/// Boxed so `KernelRuntimeState` stays compact inside large async state machines.
#[derive(Clone, Debug)]
pub struct AnswersFromElsewhere(Box<AnswersFromElsewhereInner>);

#[derive(Clone, Debug)]
struct AnswersFromElsewhereInner {
    /// What the card's Room calls it.
    name: String,
    agent: ForwardedAgent,
    /// Its machine calls it the owner's Assistant.
    assistant: bool,
}

// Recovery of a stalled provider remains an owner's decision even when a
// parent can also resume the child. Require the kernel's own operation.
fn owner_decision(pending: &PendingInteraction, interaction: &RuntimeInteraction) -> bool {
    pending.holder == crate::runtime::state::DecisionHolder::User
        || (pending.kernel_operation_owner.is_some()
            && crate::runtime::state::provider_stall::is_provider_stall_decision(interaction))
}

impl KernelRuntimeState {
    /// The name of the agent answering for the person in this state, if one is.
    pub fn answering_agent(&self) -> Option<String> {
        (self.answers_from_elsewhere.as_ref())
            .map(|agent| agent.0.name.clone())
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

    /// The agent run or job of this kernel behind a reach id, as it answers a card.
    pub(super) fn local_card_delegate(&self, reach: &str) -> CardDelegate<'_> {
        self.local_card_delegate_for_work(reach, None)
    }

    pub(super) fn local_card_delegate_for_work(
        &self,
        reach: &str,
        work: Option<&str>,
    ) -> CardDelegate<'_> {
        match (
            self.consent_of_reach_for_work(reach, work),
            self.reach_for_id(reach),
        ) {
            (OwnerConsent::Guest, _) => CardDelegate::ForAGuest,
            (consent, Some(reach)) if consent.acts_in_the_owners_place() => {
                self.delegate_that_is(Some(reach.agent_id))
            }
            _ => CardDelegate::Ordinary,
        }
    }

    /// An agent on another machine, as that machine describes it. It can be an agent of this kernel
    /// that only runs there; then it is judged as that agent. While its run there is not known (a job
    /// it started, or a run that has just changed), nobody can say that it is not the one that asks,
    /// so a machine that runs agents of this kernel decides no provider permission under such a run.
    pub(super) fn card_delegate_elsewhere(
        &self,
        agent: &ForwardedAgent,
        assistant: bool,
    ) -> CardDelegate<'_> {
        let consent = self.forwarded_consent(agent);
        if consent == OwnerConsent::Guest {
            return CardDelegate::ForAGuest;
        }
        if !assistant && (is_under_sudo(agent) || !consent.acts_in_the_owners_place()) {
            return CardDelegate::Ordinary;
        }
        let ForwardedAgent::InChariox {
            kernel, grant_id, ..
        } = agent
        else {
            return CardDelegate::AcceptedOutsideAgent;
        };
        let own = (grant_id.strip_prefix(super::reach::REACH_PREFIX))
            .and_then(|run| self.agent_whose_run_is_elsewhere(run));
        if own.is_none() && !assistant && self.runs_agents_on(kernel) {
            return CardDelegate::Ordinary;
        }
        self.delegate_that_is(own)
    }

    fn runs_agents_on(&self, kernel: &str) -> bool {
        (self.owned.agent_store.list_agents().iter())
            .filter_map(|agent| agent.remote_execution())
            .any(|remote| remote.worker_kernel_id == kernel)
    }

    /// An outside agent under a grant of this kernel.
    pub(super) fn outside_card_delegate(&self, grant_id: &str) -> CardDelegate<'_> {
        match self.consent_of_access_grant(grant_id) {
            OwnerConsent::AcceptedOutsideAgent => CardDelegate::AcceptedOutsideAgent,
            OwnerConsent::Guest => CardDelegate::ForAGuest,
            _ => CardDelegate::Ordinary,
        }
    }

    fn delegate_that_is(&self, agent_id: Option<String>) -> CardDelegate<'_> {
        CardDelegate::InTheOwnersPlace(Box::new(move |asking: &str| match &agent_id {
            Some(agent_id) => self.decides_a_permission_for(agent_id, asking),
            None => true,
        }))
    }

    /// Whether the agent `decider` may decide a provider permission of `asking` for the owner:
    /// never its own or that of an agent above it, and an agent in a Room only for one without more
    /// authority than itself, as with every other card there (`authorize_owner_card`).
    fn decides_a_permission_for(&self, decider: &str, asking: &str) -> bool {
        let agents = &self.owned.agent_store;
        let (Ok(decider), Ok(asking)) = (agents.get_agent(decider), agents.get_agent(asking))
        else {
            return false;
        };
        if decider.id() == asking.id() || agents.is_ancestor(asking.id(), &decider) {
            return false;
        }
        if self.owned.is_assistant_agent(&decider) {
            return true;
        }
        let rooms = &self.owned.session_store;
        let (Ok(own_room), Ok(room)) = (
            rooms.get_session(decider.session_id()),
            rooms.get_session(asking.session_id()),
        ) else {
            return false;
        };
        let mine = agents.effective_execution_config(&own_room, &decider, rooms);
        mine.permission_level != crate::provider::AgentPermissionLevel::Required
            && self.peer_authority_covers(mine, &room, &asking).is_ok()
    }

    /// The agent that sent `command` from another machine and answers cards in the owner's place.
    pub fn who_answers_from_elsewhere(
        &self,
        command: &crate::runtime::command::KernelCommand,
    ) -> Option<AnswersFromElsewhere> {
        let agent = command.forwarded_for_agent.clone()?;
        let assistant = command.forwarded_assistant_origin.is_some();
        if !assistant && !self.acts_in_the_owners_place(command) {
            return None;
        }
        let name = self
            .agent_approval_origin(command)
            .or_else(|| self.asking_agent(&command.caller))?;
        Some(AnswersFromElsewhere(Box::new(AnswersFromElsewhereInner {
            name,
            agent,
            assistant,
        })))
    }

    pub fn list_owner_interactions_for(
        &self,
        owner: &str,
        command: &crate::runtime::command::KernelCommand,
    ) -> Vec<OwnerInteraction> {
        self.owner_interactions_for(owner, self.card_delegate_of(command))
    }

    fn card_delegate_of(
        &self,
        command: &crate::runtime::command::KernelCommand,
    ) -> CardDelegate<'_> {
        if let Some(agent) = &command.forwarded_for_agent {
            let assistant = command.forwarded_assistant_origin.is_some();
            return self.card_delegate_elsewhere(agent, assistant);
        }
        if self.is_background_work_for_a_guest(&command.caller) {
            return CardDelegate::ForAGuest;
        }
        match command.reach_caller_id() {
            Some(id) => self.local_card_delegate(&id),
            // An outside agent that the owner accepted here.
            None if self.acts_in_the_owners_place(command) => CardDelegate::AcceptedOutsideAgent,
            None => CardDelegate::Ordinary,
        }
    }

    fn owner_interactions_for(
        &self,
        owner: &str,
        delegate: CardDelegate<'_>,
    ) -> Vec<OwnerInteraction> {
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
        let delegate = match (&self.answers_from_elsewhere, &self.interaction_answerer) {
            (Some(agent), _) => self.card_delegate_elsewhere(&agent.0.agent, agent.0.assistant),
            (None, Some(caller)) if self.is_background_work_for_a_guest(caller) => {
                CardDelegate::ForAGuest
            }
            (None, Some(caller))
                if caller.connection_class == Some(KernelConnectionClass::KernelAgent) =>
            {
                self.local_card_delegate(&caller.caller_id)
            }
            (None, Some(caller))
                if caller.connection_class == Some(KernelConnectionClass::ExternalAgent) =>
            {
                self.outside_card_delegate(&caller.caller_id)
            }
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
