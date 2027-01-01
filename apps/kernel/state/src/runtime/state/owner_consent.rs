// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Whether the owner of this kernel stands behind what a caller asks for. Everything that acts on
//! the owner's computer, accounts or settings asks here and nowhere else.
use super::reach::{JOB_REACH_PREFIX, OWNER_GRANT_PREFIX, REACH_PREFIX};
use super::*;
use crate::local::{KernelConnectionClass, OnBehalfOf};
use crate::runtime::command::{
    command_caller_user_id, ForwardedAgent, KernelCaller, KernelCommand,
};
use crate::runtime::kernel_gateway::Origin;

/// Who asks, as far as the owner's consent is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerConsent {
    /// The owner, from a client of theirs.
    OwnerDirect,
    /// The owner's own machine, for work nobody asked for just now.
    OwnersMachine,
    /// An agent of the owner, in a turn the owner wrote in.
    OwnerAgentInTurn,
    /// An agent of the owner on a timer, a schedule or an event.
    OwnerAgentAutonomous,
    /// An agent outside Chariox that the owner accepted.
    AcceptedOutsideAgent,
    /// Someone else, or an agent working on their words.
    Guest,
    /// An agent whose words are not known here: its run has ended, or it is on another machine that
    /// does not say who wrote in its turn.
    Unverified,
}

impl OwnerConsent {
    /// What only the owner does in person: a payment, unlocking or showing the Vault, accepting an
    /// outside agent.
    pub fn is_owner_direct(self) -> bool {
        self == Self::OwnerDirect
    }

    pub fn carries_owners_consent(self) -> bool {
        !matches!(self, Self::Guest | Self::Unverified)
    }

    /// Whether this is an agent that does what is otherwise the owner's own (row 2823).
    pub(super) fn acts_in_the_owners_place(self) -> bool {
        matches!(
            self,
            Self::OwnerAgentInTurn | Self::OwnerAgentAutonomous | Self::AcceptedOutsideAgent
        )
    }

    pub(super) fn or_refusal(self) -> Result<(), String> {
        match self {
            Self::Guest => Err(A_GUEST_ASKED.into()),
            Self::Unverified => Err(
                "The agent that asked for this has stopped. Ask for it again in its Room.".into(),
            ),
            _ => Ok(()),
        }
    }
}

pub(super) fn is_under_sudo(agent: &ForwardedAgent) -> bool {
    matches!(agent, ForwardedAgent::InChariox { grant_id, .. } if !grant_id.starts_with(REACH_PREFIX))
}

pub(crate) const A_GUEST_ASKED: &str = "A guest asked for this. Only the owner can have it done.";

impl KernelRuntimeState {
    /// `Err` is the sentence for whoever asked: why it is not done, and what to do.
    pub fn require_owners_consent(&self, caller: &KernelCommand) -> Result<(), String> {
        self.consent_or_refusal(
            self.owner_consent(caller),
            caller.forwarded_for_agent.as_ref(),
        )
    }

    /// Why a call of an App of `app_owner` that `agent_id` makes now is not on the kernel owner's
    /// words. `None`: it is, or the App belongs to someone else.
    pub fn why_not_the_owners(&self, app_owner: &str, agent_id: &str) -> Option<String> {
        self.acts_for_kernel_owner(app_owner)
            .then(|| self.require_owners_consent_of_agent(agent_id).err())
            .flatten()
    }

    /// The same for an agent of the owner on another machine, which `origin` vouches for.
    pub fn why_not_the_owners_there(
        &self,
        app_owner: &str,
        origin: &crate::local::OnBehalfOf,
    ) -> Option<String> {
        let agent = ForwardedAgent::of(origin);
        let consent = self.forwarded_consent(&agent);
        self.acts_for_kernel_owner(app_owner)
            .then(|| {
                match consent {
                    OwnerConsent::Unverified => {
                        let machine = self
                            .listed_machine_name(&origin.origin_kernel)
                            .or_else(|| origin.origin_name.clone())
                            .unwrap_or_else(|| "the other computer".into());
                        Err(format!(
                            "This computer cannot tell who asked for this on {machine}: update {machine} first, or do it here directly."
                        ))
                    }
                    other => other.or_refusal(),
                }
                .err()
            })
            .flatten()
    }

    fn consent_or_refusal(
        &self,
        consent: OwnerConsent,
        there: Option<&ForwardedAgent>,
    ) -> Result<(), String> {
        match (consent, there) {
            (OwnerConsent::Unverified, Some(agent)) => {
                let machine = self.name_of_the_machine_of(agent);
                Err(format!(
                    "This computer cannot tell who asked for this on {machine}: update {machine} first, or do it here directly."
                ))
            }
            (consent, _) => consent.or_refusal(),
        }
    }

    pub fn require_owners_consent_of_agent(&self, agent_id: &str) -> Result<(), String> {
        self.owner_consent_of_agent(agent_id).or_refusal()
    }

    fn name_of_the_machine_of(&self, agent: &ForwardedAgent) -> String {
        let ForwardedAgent::InChariox { kernel, .. } = agent else {
            return "the other computer".into();
        };
        self.listed_machine_name(kernel)
            .unwrap_or_else(|| "the other computer".into())
    }

    fn listed_machine_name(&self, kernel_id: &str) -> Option<String> {
        let (_, kernels) = self.owned.notification_inventory_projection.snapshot();
        kernels
            .iter()
            .find(|listed| listed.kernel_id == kernel_id)
            .and_then(|listed| {
                listed
                    .machine_alias
                    .clone()
                    .or_else(|| listed.kernel_alias.clone())
            })
    }

    /// Which of the owner's agents sent `command` in their place, for the owner's lists of what was
    /// let in and who did it. `None` when the owner did it, or whoever is no agent of theirs.
    pub fn agent_approval_origin(&self, command: &KernelCommand) -> Option<String> {
        if let Some(assistant) = &command.forwarded_assistant_origin {
            return Some(assistant.clone());
        }
        if !self.acts_in_the_owners_place(command) {
            return None;
        }
        match &command.forwarded_for_agent {
            Some(ForwardedAgent::InChariox {
                kernel, grant_id, ..
            }) => Some(format!(
                "Agent on {} ({grant_id})",
                self.listed_machine_name(kernel)
                    .unwrap_or_else(|| kernel.clone())
            )),
            Some(ForwardedAgent::OutsideChariox { .. }) => None,
            None => {
                let (_, agent) = self.agent_in_the_owners_place(command)?;
                Some(self.approval_name_of(&agent))
            }
        }
    }

    /// How the owner's lists name an agent of this kernel that let something in for them.
    pub fn approval_name_of(&self, agent: &crate::agent::AgentInstance) -> String {
        if self.owned.is_assistant_agent(agent) {
            let session = self.owned.session_store.get_session(agent.session_id());
            return match session.as_ref().ok().and_then(|room| room.assistant()) {
                Some(assistant) => {
                    format!("Assistant {} ({})", assistant.name, assistant.assistant_id)
                }
                None => format!("Assistant ({})", agent.id()),
            };
        }
        let name = self.agent_harness_name(agent.session_id(), agent.id());
        format!(
            "Agent {} ({})",
            name.as_deref()
                .unwrap_or_default()
                .trim_end_matches(" (Chariox agent)"),
            agent.id()
        )
    }

    pub fn owner_consent(&self, caller: &KernelCommand) -> OwnerConsent {
        if !self.acts_for_kernel_owner(&command_caller_user_id(caller)) {
            return OwnerConsent::Guest;
        }
        if let Some(agent) = &caller.forwarded_for_agent {
            return self.forwarded_consent(agent);
        }
        if let Some(work) = &caller.caller.background_work {
            return self.consent_of_background_work(work);
        }
        if caller.is_sudo_command()
            || caller.caller.metaagent_id.is_some()
            || caller.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
        {
            // Such a caller names its run. When that run has ended, nobody knows whose words it had.
            let names_its_run =
                caller.is_sudo_command() || caller.caller.caller_id.starts_with(REACH_PREFIX);
            return self
                .agent_behind(caller)
                .or_else(|| (caller.caller.metaagent_id.clone()).filter(|_| !names_its_run))
                .or_else(|| caller.agent_id.clone().filter(|_| !names_its_run))
                .map_or(OwnerConsent::Unverified, |agent_id| {
                    self.owner_consent_of_agent(&agent_id)
                });
        }
        match caller.caller.connection_class {
            Some(KernelConnectionClass::Terminal) => OwnerConsent::OwnerDirect,
            Some(KernelConnectionClass::Host) | None => OwnerConsent::OwnersMachine,
            Some(KernelConnectionClass::ExternalAgent) => {
                self.consent_of_access_grant(&caller.caller.caller_id)
            }
            Some(
                KernelConnectionClass::KernelAgent
                | KernelConnectionClass::RelayPeer
                | KernelConnectionClass::Unauthenticated,
            ) => OwnerConsent::Unverified,
        }
    }

    /// Whether `caller` is an agent that does for the owner what is otherwise the owner's own: the
    /// owner's rules for texts, notes, Location (row 2823). On a timer, a schedule or as a helper
    /// too, never on a guest's words. A `/sudo` window adds nothing here: the owner's own agents
    /// need none, and it also serves workers of other accounts.
    pub fn acts_in_the_owners_place(&self, caller: &KernelCommand) -> bool {
        let under_sudo = match &caller.forwarded_for_agent {
            Some(agent) => is_under_sudo(agent),
            None => caller.is_sudo_command(),
        };
        !under_sudo && self.owner_consent(caller).acts_in_the_owners_place()
    }

    /// `acts_in_the_owners_place` for the agent run or job of this kernel behind a reach id.
    pub fn reach_acts_in_the_owners_place(&self, id: &str) -> bool {
        self.consent_of_reach(id).acts_in_the_owners_place()
    }

    /// `owner_consent` for the agent run or job of this kernel behind a reach id. A job is judged by
    /// its own start.
    pub fn consent_of_reach(&self, id: &str) -> OwnerConsent {
        let Some(reach) = self.reach_for_id(id) else {
            return OwnerConsent::Unverified;
        };
        let job = id
            .strip_prefix(REACH_PREFIX)
            .and_then(|run| run.strip_prefix(JOB_REACH_PREFIX));
        match job {
            Some(job) => self.consent_of_background_work(job),
            None => self.owner_consent_of_agent(&reach.agent_id),
        }
    }

    /// `owner_consent` for the agent run or job behind a reach id, honoring a job or watched
    /// process `work` id attached to the credential when present.
    pub fn consent_of_reach_for_work(&self, id: &str, work: Option<&str>) -> OwnerConsent {
        match work {
            Some(work) => self.consent_of_background_work(work),
            None => self.consent_of_reach(id),
        }
    }

    /// `acts_in_the_owners_place` for an agent of this kernel, by the turn it works on now.
    pub fn agent_acts_in_the_owners_place(&self, agent_id: &str) -> bool {
        self.owner_consent_of_agent(agent_id)
            .acts_in_the_owners_place()
    }

    /// `acts_in_the_owners_place` for whom another kernel passes a request on.
    pub fn sender_acts_in_the_owners_place(&self, sender: &OnBehalfOf) -> bool {
        let agent = ForwardedAgent::of(sender);
        !is_under_sudo(&agent) && self.forwarded_consent(&agent).acts_in_the_owners_place()
    }

    /// The owner's agent of this kernel that sent `command`, and its run, when it acts for the owner.
    pub fn agent_in_the_owners_place(
        &self,
        command: &KernelCommand,
    ) -> Option<(super::reach::ReachCaller, crate::agent::AgentInstance)> {
        if !self.acts_in_the_owners_place(command) {
            return None;
        }
        let reach = self.reach_for_id(&command.caller.caller_id)?;
        let agent = self.owned.agent_store.get_agent(&reach.agent_id).ok()?;
        Some((reach, agent))
    }

    /// `owner_consent` for an agent of this kernel, by the turn it works on now.
    pub fn owner_consent_of_agent(&self, agent_id: &str) -> OwnerConsent {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return OwnerConsent::Unverified;
        };
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return OwnerConsent::Unverified;
        };
        if agent.answers_visitor() || self.sends_for_a_guest(&session, &agent) {
            OwnerConsent::Guest
        } else if self.person_asked_in_turn(&session, agent_id) {
            OwnerConsent::OwnerAgentInTurn
        } else {
            OwnerConsent::OwnerAgentAutonomous
        }
    }

    /// Whether a job that `command` opens acts on a guest's words. `None`: not known here.
    pub fn job_acts_for_a_guest(&self, command: &KernelCommand) -> Option<bool> {
        match self.owner_consent(command) {
            OwnerConsent::Unverified => None,
            consent => Some(!consent.carries_owners_consent()),
        }
    }

    /// Whether work that `agent_id` starts in its turn acts on a guest's words.
    pub fn starts_work_for_a_guest(&self, agent_id: &str) -> bool {
        !self
            .owner_consent_of_agent(agent_id)
            .carries_owners_consent()
    }

    /// Whether a job or watched process that a guest's words started sent this, or one that has
    /// ended. What its agent works on meanwhile does not count.
    pub fn is_background_work_for_a_guest(&self, caller: &KernelCaller) -> bool {
        self.is_work_for_a_guest(caller.background_work.as_deref())
    }

    pub fn is_work_for_a_guest(&self, work: Option<&str>) -> bool {
        work.is_some_and(|work| {
            !self
                .consent_of_background_work(work)
                .carries_owners_consent()
        })
    }

    fn consent_of_background_work(&self, work: &str) -> OwnerConsent {
        let for_a_guest = match self.running_job(work) {
            Some(job) => job.for_a_guest,
            None => (self.wake_of_work_here(work).ok())
                .flatten()
                .filter(|wake| !wake.is_terminal())
                .and_then(|wake| {
                    if wake.for_a_guest {
                        Some(true)
                    } else {
                        wake.detail["for_a_guest"].as_bool()
                    }
                }),
        };
        match for_a_guest {
            Some(false) => OwnerConsent::OwnerAgentAutonomous,
            Some(true) => OwnerConsent::Guest,
            None => OwnerConsent::Unverified,
        }
    }

    /// What this kernel tells another one about the sender of a request it passes on.
    pub fn owners_consent_of(&self, origin: &Origin) -> bool {
        self.consent_of_origin(origin).carries_owners_consent()
    }

    /// A request that changes a Vault or a Cloud sign-in leaves this kernel only with the owner's
    /// consent: an older kernel cannot tell a guest's words and would carry it out.
    pub(super) fn admit_forwarded_change(
        &self,
        origin: &Origin,
        request: &crate::local::LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !vault_owner_gate::changes_vault(request)
            && !cloud_sign_in_gate::changes_cloud_sign_in(request)
            && !matches!(
                request,
                crate::local::LocalDaemonRequest::RespondToInteraction(_)
                    | crate::local::LocalDaemonRequest::AnswerUserDomainInteraction(_)
            )
        {
            return Ok(());
        }
        self.consent_of_origin(origin)
            .or_refusal()
            .map_err(|message| DaemonError::RelayTransport {
                operation: "pass on a request",
                code: "owners_consent_required".into(),
                message,
                retryable: false,
            })
    }

    fn consent_of_origin(&self, origin: &Origin) -> OwnerConsent {
        if let Some(work) = &origin.background_work {
            return self.consent_of_background_work(work);
        }
        let grant_id = origin.grant_id.as_str();
        if grant_id.starts_with(OWNER_GRANT_PREFIX) {
            return OwnerConsent::OwnersMachine;
        }
        self.agent_of_grant(grant_id).map_or_else(
            || self.consent_of_access_grant(grant_id),
            |agent_id| self.owner_consent_of_agent(&agent_id),
        )
    }

    /// The agent of this kernel that sends under `grant_id`: through its run's reach or under `/sudo`.
    pub fn agent_of_grant(&self, grant_id: &str) -> Option<String> {
        if grant_id.starts_with("sudo:") {
            (self.owned.sudo_turns.lock().ok())
                .and_then(|turns| Some(turns.get(grant_id)?.agent_id.clone()))
        } else {
            self.reach_for_id(grant_id).map(|reach| reach.agent_id)
        }
    }

    pub(super) fn consent_of_access_grant(&self, grant_id: &str) -> OwnerConsent {
        match self.access_grant_summary(grant_id) {
            Some(grant) if self.acts_for_kernel_owner(&grant.owner_user_id) => {
                OwnerConsent::AcceptedOutsideAgent
            }
            Some(_) => OwnerConsent::Guest,
            None => OwnerConsent::Unverified,
        }
    }

    /// Another kernel states whether the owner stands behind the forwarded agent.
    pub(super) fn forwarded_consent(&self, agent: &ForwardedAgent) -> OwnerConsent {
        match agent {
            ForwardedAgent::InChariox {
                owners_consent: Some(false),
                ..
            }
            | ForwardedAgent::OutsideChariox {
                owners_consent: Some(false),
                ..
            } => OwnerConsent::Guest,
            ForwardedAgent::InChariox {
                person_asked: true, ..
            } => OwnerConsent::OwnerAgentInTurn,
            ForwardedAgent::InChariox {
                owners_consent: Some(true),
                ..
            } => OwnerConsent::OwnerAgentAutonomous,
            ForwardedAgent::OutsideChariox {
                owners_consent: Some(true),
                ..
            } => OwnerConsent::AcceptedOutsideAgent,
            ForwardedAgent::InChariox { .. } | ForwardedAgent::OutsideChariox { .. } => {
                OwnerConsent::Unverified
            }
        }
    }
}
