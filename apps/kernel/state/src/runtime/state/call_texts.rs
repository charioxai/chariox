// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1936: who gets the words of a call. The person's own clients do. An agent does only in a turn that the
//! person's own message began, and no agent does while this phone is locked, from whichever machine it asks.
//! Decision 217: the agent that asked for a call reads that one call without the person asking again.
use super::*;
use crate::calls::CallAsker;
use crate::local::{CallCommand, CallResult, PersonInboxCard, PersonInboxCardBody};
use crate::runtime::command::{ForwardedAgent, KernelCommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallTexts {
    Open,
    Locked,
    NotAsked,
    /// An agent outside Chariox has no turn here that the person could have begun, so it never gets the words.
    OutsideChariox {
        locked: bool,
    },
}

impl CallTexts {
    /// Refuses what is only words and what deletes them, and while the phone is locked also the call list with its
    /// names and times.
    pub fn admit(self, command: &CallCommand) -> Result<(), DaemonError> {
        let (code, message) = match (self, command) {
            // First, also while locked: unlocking the phone would not help it.
            (Self::OutsideChariox { .. }, CallCommand::Read { .. }) => (
                "call_text_only_in_chariox",
                "The text of a call can be read by an agent in Chariox.",
            ),
            (Self::OutsideChariox { .. }, CallCommand::Delete { .. }) => (
                "call_delete_only_in_chariox",
                "A call can be deleted by the person, or by an agent in Chariox that the person asks.",
            ),
            (Self::Locked, CallCommand::Read { .. } | CallCommand::Delete { .. })
            | (
                Self::Locked | Self::OutsideChariox { locked: true },
                CallCommand::History { .. },
            ) => (
                "call_text_locked",
                "The phone is locked. The person has to unlock it, then ask again.",
            ),
            (Self::NotAsked, CallCommand::Read { .. }) => (
                "call_text_not_asked",
                "What was said on a call is for the person's own question: read it only in a turn that the person's message began.",
            ),
            (Self::NotAsked, CallCommand::Delete { .. }) => (
                "call_delete_not_asked",
                "A call is deleted when the person asks for it: delete it only in a turn that the person's message began.",
            ),
            _ => return Ok(()),
        };
        Err(DaemonError::RelayTransport {
            operation: "calls",
            code: code.into(),
            message: message.into(),
            retryable: false,
        })
    }

    /// For the tool that reads a call's text.
    pub fn admit_reading(self) -> Result<(), DaemonError> {
        self.admit(&CallCommand::Read {
            call_id: String::new(),
            after_seq: 0,
        })
    }

    pub fn redact(self, result: &mut CallResult) {
        if self.locked() {
            redact_call_result_for_lock(result);
        } else if self != Self::Open {
            redact_call_words(result);
        }
    }

    /// An agent the person did not ask still reads the call it asked for itself. A locked phone stays locked.
    fn or_asked_for(self, asked_for: impl FnOnce() -> bool) -> Self {
        if self == Self::NotAsked && asked_for() {
            Self::Open
        } else {
            self
        }
    }

    fn locked(self) -> bool {
        matches!(self, Self::Locked | Self::OutsideChariox { locked: true })
    }
}

pub use chariox_kernel_base::boundary_helpers::{a_guest_wrote, is_started_for_a_guest};
use chariox_kernel_base::boundary_helpers::{
    guest_behind_agent, guest_behind_agent_in, guest_in_turn,
};

use crate::session::{TurnGuest, TurnWriter};

impl KernelRuntimeOwnedState {
    /// The work of a turn that a guest wrote in stays the guest's when it goes on later.
    pub fn keep_guest_mark(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
        turn: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        use crate::durable_state::agent_lifecycle::Operation;
        let guest = guest_in_turn(turn, &self.attachment_store, &self.config_projection);
        let known = TurnGuest::joined(task.guest.clone(), guest.clone()) == task.guest;
        let task_id = task.task_id.clone();
        if let Some(guest) = guest.filter(|_| !known) {
            self.durable_state_store
                .agent_lifecycle(Operation::MarkForThisGuest {
                    task: task_id,
                    guest,
                })?;
        } else if !task.for_a_guest
            && a_guest_wrote(turn, &self.attachment_store, &self.config_projection)
        {
            self.durable_state_store
                .agent_lifecycle(Operation::MarkForAGuest { task: task_id })?;
        }
        Ok(())
    }

    /// The guest whose words this agent works on now, or whom it belongs to (row 3317): what it asks of the kernel is
    /// what that guest may do in this Room.
    pub fn guest_behind(&self, agent: &crate::agent::AgentInstance) -> Option<TurnGuest> {
        guest_behind_agent(
            agent,
            &self.durable_state_store,
            &self.session_store,
            &self.prompt_state_owner,
            &self.attachment_store,
            &self.config_projection,
        )
    }

    /// [`Self::guest_behind`] for an agent whose own Room the caller has read; safe while the Rooms are locked.
    pub fn guest_behind_in(
        &self,
        room: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
    ) -> Option<TurnGuest> {
        if room.id() != agent.session_id() {
            return self.guest_behind(agent);
        }
        guest_behind_agent_in(
            Some(room),
            agent,
            &self.durable_state_store,
            &self.prompt_state_owner,
            &self.attachment_store,
            &self.config_projection,
        )
    }

    /// Minimum relay peer protocol version required on a worker before sending a guest's leased turn.
    pub(crate) const MINIMUM_LEASED_GUEST_TURN_PEER_VERSION: u32 = 500;

    /// Whether a guest's words are in the turn of a leased agent, or come into it with `message`.
    pub fn leased_turn_needs_guest_mark(
        &self,
        agent: &crate::agent::AgentInstance,
        message: Option<&crate::session::PromptQueueItem>,
    ) -> bool {
        let theirs = |message| {
            guest_in_turn(message, &self.attachment_store, &self.config_projection).is_some()
        };
        // Only the turn that runs: what the last one left behind says nothing about the next.
        let runs = || {
            let room = self.session_store.get_session(agent.session_id()).ok();
            let turn = (room.as_ref()).and_then(|room| {
                (self.prompt_state_owner).active_prompt_for_agent(room, agent.id())
            });
            chariox_kernel_base::boundary_helpers::guest_behind_turn(
                room.as_ref(),
                agent,
                turn.as_ref(),
                &self.durable_state_store,
                &self.attachment_store,
                &self.config_projection,
            )
        };
        runs().is_some() || message.is_some_and(theirs)
    }

    /// Whether a guest's words are in the turn of a leased agent, or come into it with `message`.
    ///
    /// Refuses before sending to the worker when the turn is for a guest and the worker's
    /// recorded relay peer version is below `MINIMUM_LEASED_GUEST_TURN_PEER_VERSION` (500).
    pub fn leased_turn_is_for_a_guest(
        &self,
        agent: &crate::agent::AgentInstance,
        message: Option<&crate::session::PromptQueueItem>,
    ) -> Result<bool, DaemonError> {
        let for_a_guest = self.leased_turn_needs_guest_mark(agent, message);
        if for_a_guest
            && !agent
                .remote_execution()
                .and_then(|remote| remote.relay_peer_protocol_version)
                .is_some_and(|version| version >= Self::MINIMUM_LEASED_GUEST_TURN_PEER_VERSION)
        {
            return Err(DaemonError::RelayTransport {
                operation: "relay leased guest turn",
                code: "worker_update_required".to_string(),
                message: "Update that computer to the current version of Chariox before sending this turn there.".to_string(),
                retryable: false,
            });
        }
        Ok(for_a_guest)
    }

    /// `user_id` as the guest it is; `None` for the owner of this kernel.
    pub fn guest_named(&self, user_id: &str) -> Option<TurnGuest> {
        (!self.config_projection.is_the_kernel_owners_login(user_id))
            .then(|| TurnGuest::named(user_id))
    }

    /// The mark that a prompt going on with this one carries.
    pub fn guest_mark_of(&self, turn: &crate::session::PromptQueueItem) -> Option<TurnWriter> {
        guest_in_turn(turn, &self.attachment_store, &self.config_projection)
            .map(TurnWriter::Guest)
            .or_else(|| turn.a_guest_wrote().then_some(TurnWriter::AgentElsewhere))
    }

    pub fn mark_started_for_a_guest(&self, request: &mut crate::agent::CreateAgentRequest) {
        chariox_kernel_base::boundary_helpers::mark_started_for_a_guest(
            request,
            &self.durable_state_store,
            &self.agent_store,
            &self.session_store,
            &self.prompt_state_owner,
            &self.attachment_store,
            &self.config_projection,
        );
    }

    pub fn is_started_for_a_guest(&self, request: &crate::agent::CreateAgentRequest) -> bool {
        is_started_for_a_guest(
            request,
            &self.agent_store,
            &self.session_store,
            &self.prompt_state_owner,
            &self.attachment_store,
            &self.config_projection,
        )
    }
}

impl KernelRuntimeState {
    /// When the person last wrote to this agent in the turn it works on now: the message that began it, or one sent
    /// into it. `None`: another agent's message, an event, a schedule, a text message, a workflow or one of the
    /// kernel's own follow-ups began the turn, and the person has not joined it; or a guest wrote in it too.
    pub fn person_asked_at(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Option<u64> {
        if self.a_guest_wrote_in_the_turn(session, agent_id) {
            return None;
        }
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent(session, agent_id)
            .and_then(|prompt| prompt.person_asked_at_ms())
    }

    /// Row 1628 (tracker #388): shared turn-origin check across all owner agents (Assistants and
    /// Room agents alike); the kernel trusts where the turn came from (`person_asked_at`) and does
    /// not read the prompt words, so `Off` switches, payments, guests, outside agents, and
    /// autonomous turns stay unchanged.
    pub fn person_asked_in_turn(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return false;
        };
        if !self.acts_for_kernel_owner(agent.owner_user_id()) || agent.answers_visitor() {
            return false;
        }
        self.person_asked_at(session, agent_id).is_some()
    }

    /// Same shared turn-origin check for a `KernelCommand` caller; honors forwarded Chariox
    /// turn origin and returns `false` for outside / external agents, guest-owned agents, or
    /// autonomous turns.
    pub fn person_asked_in_caller_turn(
        &self,
        caller: &crate::runtime::command::KernelCommand,
    ) -> bool {
        match &caller.forwarded_for_agent {
            Some(ForwardedAgent::InChariox { person_asked, .. }) => return *person_asked,
            Some(ForwardedAgent::OutsideChariox) => return false,
            None => {}
        }
        if matches!(
            caller.caller.connection_class,
            Some(crate::local::KernelConnectionClass::ExternalAgent)
        ) {
            return false;
        }
        let agent_id = self.calling_agent(caller);
        if agent_id.is_empty() {
            return false;
        }
        self.person_asked_in_agent_turn(&agent_id)
    }

    fn person_asked_in_agent_turn(&self, agent_id: &str) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return false;
        };
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return false;
        };
        self.person_asked_in_turn(&session, agent.id())
    }

    /// Decision 221: a turn that a guest of the Room, or an agent of theirs, began or wrote in gets no words of a
    /// call, also when the person wrote in it: what the agent answers there is for the guest too. The same holds for
    /// every turn of an agent that was started for a guest.
    pub fn a_guest_wrote_in_the_turn(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> bool {
        self.owned
            .agent_store
            .get_agent(agent_id)
            .is_ok_and(|agent| agent.works_for_a_guest())
            || self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(session, agent_id)
                .is_some_and(|turn| {
                    a_guest_wrote(
                        &turn,
                        &self.owned.attachment_store,
                        &self.owned.config_projection,
                    )
                })
    }

    /// Whether what this agent sends now counts as a guest's own words: a guest owns it, or wrote in the turn it works
    /// on.
    pub fn sends_for_a_guest(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
    ) -> bool {
        !self.acts_for_kernel_owner(sender.owner_user_id())
            || self.a_guest_wrote_in_the_turn(session, sender.id())
    }

    /// Whether a prompt that this command sends counts as a guest's own words: a guest's login sent it, or an agent that
    /// sends for a guest now. One of another kernel does too: who asked that agent is not known here.
    pub fn is_sent_for_a_guest(&self, command: &KernelCommand) -> bool {
        command.forwarded_for_agent.is_some()
            || !self
                .acts_for_kernel_owner(&crate::runtime::command::command_caller_user_id(command))
            || match self.agent_behind(command) {
                Some(agent_id) => self.agent_sends_for_a_guest(&agent_id),
                // Elevated rights are always an agent's. Which one is not known when its run has just ended.
                None => command.is_sudo_command(),
            }
    }

    /// The mark that a prompt sent by this command carries when it counts as a guest's (`is_sent_for_a_guest`).
    pub fn guest_who_sent(&self, command: &KernelCommand) -> Option<TurnWriter> {
        if !self.is_sent_for_a_guest(command) {
            return None;
        }
        let user = crate::runtime::command::command_caller_user_id(command);
        let theirs = (!self.acts_for_kernel_owner(&user)).then(|| TurnGuest::named(user));
        let behind = self
            .agent_behind(command)
            .map(|agent| self.guest_behind_agent_id(&agent));
        Some(
            match (TurnGuest::joined(theirs, behind.clone().flatten()), behind) {
                (Some(guest), _) => TurnWriter::Guest(guest),
                // Elevated rights of an agent that is not known any more.
                (None, None) if command.is_sudo_command() => {
                    TurnWriter::Guest(TurnGuest::unnamed())
                }
                (None, _) => TurnWriter::AgentElsewhere,
            },
        )
    }

    pub fn guest_behind_agent_id(&self, agent_id: &str) -> Option<TurnGuest> {
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        self.owned.guest_behind(&agent)
    }

    /// Peer 500, on the worker of a leased agent: its home says whether a guest's words are in the turn. Which guest it
    /// is means nothing here, because the Room is at home. A turn of a guest that still runs keeps its mark.
    pub async fn note_whose_leased_turn(
        &self,
        leased_agent_id: &str,
        for_a_guest: bool,
    ) -> Result<(), DaemonError> {
        let leased_agent_id = leased_agent_id.to_owned();
        let owned = self.owned.clone();
        self.with_app_side_effect_blocking(move |app| {
            let leased = app.leased_agents.get(&leased_agent_id);
            // An unknown agent is refused where the turn is taken.
            if let Some(leased) =
                leased.filter(|leased| for_a_guest || leased.active_home_prompt_id.is_none())
            {
                let guest = for_a_guest.then(TurnGuest::unnamed);
                let mut agents = owned.agent_store.write();
                agents.set_agent_guest(&leased.backing_agent_id, guest);
            }
            Ok(())
        })
        .await
    }

    /// The user whose rights the Room tools of this agent have now: its owner's, or those of the guest it works for. A
    /// guest without a name is nobody.
    pub fn acting_user_of(&self, agent: &crate::agent::AgentInstance) -> String {
        match self.owned.guest_behind(agent) {
            None => agent.owner_user_id().to_owned(),
            Some(guest) => guest.user_id().unwrap_or_default().to_owned(),
        }
    }

    /// The mark that what this agent sends now carries, when it counts as a guest's (`sends_for_a_guest`).
    pub fn guest_who_sends(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
    ) -> Option<TurnWriter> {
        let guest = self.owned.guest_behind(sender).map(TurnWriter::Guest);
        guest.or_else(|| {
            self.sends_for_a_guest(session, sender)
                .then_some(TurnWriter::AgentElsewhere)
        })
    }

    pub fn agent_sends_for_a_guest(&self, agent_id: &str) -> bool {
        self.owned
            .agent_store
            .get_agent(agent_id)
            .is_ok_and(|agent| {
                self.owned
                    .session_store
                    .get_session(agent.session_id())
                    .is_ok_and(|session| self.sends_for_a_guest(&session, &agent))
            })
    }

    pub fn is_live_owner_agent_for_slices(&self, agent_id: &str) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return false;
        };
        if agent.archived()
            || agent.works_for_a_guest()
            || agent.remote_execution().is_some()
            || !self.acts_for_kernel_owner(agent.owner_user_id())
        {
            return false;
        }
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return false;
        };
        !self.sends_for_a_guest(&session, &agent)
    }

    /// An elevated request of an agent that sends for a guest is carried out now: what it starts is the guest's.
    /// Such a request names no agent as the parent of the new one, so the usual check does not see it.
    pub fn mark_carried_out_elevated(&self, request: &mut crate::agent::CreateAgentRequest) {
        let Some(entry) = self
            .external_command_authority
            .as_ref()
            .map(|authority| authority.grant_id.as_str())
            .filter(|entry| entry.starts_with("sudo:"))
        else {
            return;
        };
        let agent = (self.owned.sudo_turns.lock().ok())
            .and_then(|turns| Some(turns.get(entry)?.agent_id.clone()));
        request.works_for_a_guest |= agent
            .as_deref()
            .is_none_or(|agent| self.agent_sends_for_a_guest(agent));
        let guest = match agent {
            Some(agent) => self.guest_behind_agent_id(&agent),
            None => Some(TurnGuest::unnamed()),
        };
        request.guest = TurnGuest::joined(request.guest.take(), guest);
    }

    /// The agent of this kernel whose turn sent the command, with its usual rights or with elevated ones.
    pub(super) fn agent_behind(&self, command: &KernelCommand) -> Option<String> {
        if command.is_sudo_command() {
            let run_id = command.provider_run_id.as_deref()?;
            // An agent on another machine: its run is not among the runs of this kernel.
            if let Some(agent) = self.leased_agent_for_projected_run(run_id) {
                return Some(agent.id().to_owned());
            }
            let run = self.owned.provider_store.get_run(run_id);
            return run.ok()?.agent_instance_id().map(str::to_owned);
        }
        self.reach_for_id(&command.caller.caller_id)
            .map(|reach| reach.agent_id)
    }

    /// Whether this inbox event is a message that an agent sent for a guest: the sending turn may have ended since, so
    /// the event itself says so. One on another kernel counts as a guest's too: who asked it is not known here. A phone's
    /// own sentence that a call has ended is nobody's message.
    pub fn is_from_a_guests_agent(
        &self,
        event: &crate::durable_state::agent_lifecycle::InboxEvent,
    ) -> bool {
        let payload = &event.payload;
        if event.kind != "message" {
            return false;
        }
        if payload["for_a_guest"] == true {
            return true;
        }
        match &payload["sender_kernel_id"] {
            serde_json::Value::Null => self
                .owned
                .agent_store
                .get_agent(&event.source_id)
                .is_ok_and(|sender| !self.acts_for_kernel_owner(sender.owner_user_id())),
            kernel => {
                let alone = payload["attachments"].as_array().is_none_or(Vec::is_empty);
                let (kernel, message) = (kernel.as_str(), payload["message"].as_str());
                !alone
                    || !kernel.zip(message).is_some_and(|(kernel, message)| {
                        super::call_tools::only_says_that_a_call_ended(message, kernel)
                    })
            }
        }
    }

    /// The agent reads its inbox in its turn: a guest's agent's message there takes the words of calls from that turn.
    /// What the turn was given before stays given.
    pub fn note_events_read<'a>(
        &self,
        session_id: &str,
        agent_id: &str,
        events: impl Iterator<Item = &'a crate::durable_state::agent_lifecycle::InboxEvent>,
    ) {
        if let Some(guest) = self.guest_who_wrote(events) {
            let _ = self.note_someone_writes(session_id, agent_id, Ok((guest, None)));
        }
    }

    /// The mark that a turn gets from these inbox events: a named guest, or an agent on another machine.
    pub fn guest_who_wrote<'a>(
        &self,
        events: impl Iterator<Item = &'a crate::durable_state::agent_lifecycle::InboxEvent>,
    ) -> Option<TurnWriter> {
        let mut elsewhere = false;
        let mut guest = None;
        for event in events.filter(|event| self.is_from_a_guests_agent(event)) {
            elsewhere = true;
            let named = event.payload["guest"].as_str().map(|user| match user {
                "" => TurnGuest::unnamed(),
                user => TurnGuest::named(user),
            });
            let of_its_sender = || self.guest_behind_sender(event);
            guest = TurnGuest::joined(guest, named.or_else(of_its_sender));
        }
        guest
            .map(TurnWriter::Guest)
            .or(elsewhere.then_some(TurnWriter::AgentElsewhere))
    }

    /// An agent that belongs to a guest wrote it.
    fn guest_behind_sender(
        &self,
        event: &crate::durable_state::agent_lifecycle::InboxEvent,
    ) -> Option<TurnGuest> {
        if !event.payload["sender_kernel_id"].is_null() {
            return None;
        }
        let sender = self.owned.agent_store.get_agent(&event.source_id).ok()?;
        let owner = sender.owner_user_id();
        (!self.acts_for_kernel_owner(owner)).then(|| TurnGuest::named(owner))
    }

    /// The person or a guest writes into the agent's running turn: `Ok` says who, and names that turn (`None`:
    /// whichever runs), `Err` a waiting message sent into it, which counts for whoever wrote it.
    pub fn note_someone_writes<W: Into<TurnWriter>>(
        &self,
        session_id: &str,
        agent_id: &str,
        turn_or_waiting: Result<(W, Option<&str>), &str>,
    ) -> Option<crate::runtime::prompt_state::WroteInTurn> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        self.owned.prompt_state_owner.mark_turn_written_by(
            &session,
            agent_id,
            turn_or_waiting.map(|(writer, turn)| (writer.into(), turn)),
            crate::session::unix_epoch_ms(),
        )
    }

    /// A waiting message is sent into the running turn: it counts for whoever wrote it.
    pub fn note_waiting_goes_in(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Option<crate::runtime::prompt_state::WroteInTurn> {
        self.note_someone_writes::<TurnWriter>(session_id, agent_id, Err(prompt_id))
    }

    /// How the delivery of their message ended: one that is not in the turn changes nothing there.
    pub fn note_how_it_ended(
        &self,
        session_id: &str,
        agent_id: &str,
        wrote: Option<crate::runtime::prompt_state::WroteInTurn>,
        delivered: Result<bool, &DaemonError>,
    ) {
        if wrote.as_ref().is_some_and(|wrote| !wrote.stays(delivered)) {
            self.note_it_did_not_arrive(session_id, agent_id, wrote);
        }
    }

    /// Their message did not arrive in that turn: it changes nothing there.
    pub fn note_it_did_not_arrive(
        &self,
        session_id: &str,
        agent_id: &str,
        wrote: Option<crate::runtime::prompt_state::WroteInTurn>,
    ) {
        if let (Some(wrote), Ok(session)) =
            (wrote, self.owned.session_store.get_session(session_id))
        {
            self.owned
                .prompt_state_owner
                .take_back_written_by(&session, agent_id, &wrote);
        }
    }

    /// Whether the person whose phone this is writes through this client: not a guest of a Room, and not an agent's
    /// or the kernel's own seat, which belong to the person too.
    pub fn is_the_phone_owners_client(&self, attachment_id: &str) -> bool {
        self.owned
            .attachment_store
            .get_attachment(attachment_id)
            .is_ok_and(|client| {
                self.acts_for_kernel_owner(client.owner_user_id())
                    && !crate::session::is_not_a_persons_client(client.client_id())
            })
    }

    /// The guest of a Room who writes through this client, or whose agent does.
    pub fn guest_of_client(&self, attachment_id: &str) -> Option<TurnGuest> {
        let client = self.owned.attachment_store.get_attachment(attachment_id);
        let client = client.ok()?;
        let user = client.owner_user_id();
        (!self.acts_for_kernel_owner(user)).then(|| TurnGuest::named(user))
    }

    /// Someone other than the person, a guest or an agent (`None`), changes a waiting message: it is no longer the
    /// person's own.
    pub fn note_another_edits(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        writer: Option<TurnWriter>,
    ) {
        let guest = writer
            .filter(|writer| *writer != TurnWriter::Person)
            .map(|guest| (guest, crate::session::unix_epoch_ms()));
        if let Ok(session) = self.owned.session_store.get_session(session_id) {
            self.owned
                .prompt_state_owner
                .mark_queued_prompt_edited_by_another(&session, agent_id, prompt_id, guest);
        }
    }

    /// The same for a reach caller: what a forwarded request's `OnBehalfOf.person_asked` vouches for.
    pub fn reach_person_asked(&self, grant_id: &str) -> bool {
        self.of_the_reach_turn(grant_id, |session, agent_id| {
            self.person_asked_in_turn(session, agent_id)
        })
    }

    fn of_the_reach_turn(
        &self,
        grant_id: &str,
        holds: impl FnOnce(&crate::session::RuntimeSession, &str) -> bool,
    ) -> bool {
        self.reach_for_id(grant_id)
            .and_then(|reach| {
                let session_id = self.reach_agent_session_id(&reach.agent_id)?;
                let session = self.owned.session_store.get_session(&session_id).ok()?;
                Some(holds(&session, &reach.agent_id))
            })
            .unwrap_or(false)
    }

    /// Decision 221 for a call on another kernel, which knows the agent that asked for it but not who wrote in its
    /// turn: this kernel does, and refuses the read before it leaves.
    pub fn admit_forwarded_read(
        &self,
        grant_id: &str,
        request: &crate::local::LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        match request {
            crate::local::LocalDaemonRequest::Call(call) if self.reach_has_a_guest(grant_id) => {
                CallTexts::NotAsked.admit(&call.command)
            }
            _ => Ok(()),
        }
    }

    fn reach_has_a_guest(&self, grant_id: &str) -> bool {
        self.of_the_reach_turn(grant_id, |session, agent_id| {
            self.a_guest_wrote_in_the_turn(session, agent_id)
        })
    }

    /// The Inbox for an agent the person did not ask, or while the phone is locked: it says that a call took place,
    /// not what was said on it. All that the call agent writes there is about its calls.
    pub fn redact_calls_in_inbox<'a>(
        &self,
        texts: CallTexts,
        cards: impl Iterator<Item = &'a mut PersonInboxCard>,
    ) {
        if texts == CallTexts::Open {
            return;
        }
        let call_agent = self.owned.calls.call_agent_ref();
        for card in cards {
            let about_a_call = card
                .card_id
                .starts_with(crate::runtime::person_inbox::CALL_SUMMARY_NOTICE_PREFIX);
            match &mut card.body {
                PersonInboxCardBody::Notice(notice) => {
                    let by_the_call_agent = call_agent.as_ref().is_some_and(|agent| {
                        agent.agent_id == notice.agent_id && agent.session_id == card.session_id
                    });
                    if !about_a_call && !by_the_call_agent {
                        continue;
                    }
                    // The kernel's own title says with whom and how long; the call agent's own is its words.
                    if !about_a_call || texts.locked() {
                        notice.title = "The phone's call agent left a notice about a call.".into();
                    }
                    notice.body = None;
                    notice.link = None;
                }
                PersonInboxCardBody::NeedsYou { interaction } => {
                    if interaction.card_type() == super::call_tools::HAND_OVER_CARD_TYPE {
                        **interaction = (**interaction).clone().with_message(String::new());
                    }
                }
            }
        }
    }

    /// Whether `agent_id`'s active turn was started by a verified owner voice on the locked phone
    /// (or on a phone without a PIN), granting unlocked conversation rights (row 1409).
    pub fn turn_has_owner_voice_rights(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> bool {
        self.owned
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(session, agent_id)
            .is_some_and(|prompt| self.device_services().is_voice_unlocked_turn(prompt.id()))
    }

    fn reach_has_owner_voice_rights(&self, caller_id: &str) -> bool {
        let Some(reach) = self.reach_for_id(caller_id) else {
            return false;
        };
        let Ok(agent) = self.owned.agent_store.get_agent(&reach.agent_id) else {
            return false;
        };
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return false;
        };
        self.turn_has_owner_voice_rights(&session, &reach.agent_id)
    }

    /// For a tool of an agent of this phone.
    pub fn call_texts_for_agent(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> CallTexts {
        if self.remote_phone_guarded(session.id(), agent_id)
            || self.device_services().is_locked()
                && !self.turn_has_owner_voice_rights(session, agent_id)
        {
            CallTexts::Locked
        } else if self.person_asked_at(session, agent_id).is_some() {
            CallTexts::Open
        } else {
            CallTexts::NotAsked
        }
    }

    /// The same for one call: an agent of this phone that asked for it needs no question of the person.
    pub fn call_texts_for_agent_and_call(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        call_id: Option<&str>,
    ) -> CallTexts {
        let asker = CallAsker::Here {
            agent_id: agent_id.to_owned(),
        };
        self.call_texts_for_agent(session, agent_id)
            .or_asked_for(|| {
                call_id.is_some_and(|call| self.owned.calls.asked_for_ended_call(call, &asker))
                    && !self.a_guest_wrote_in_the_turn(session, agent_id)
            })
    }

    /// The agent that sent this request, when it is one that may ask for a call. Never what the request says of it.
    pub fn call_asker(&self, command: &KernelCommand) -> Option<CallAsker> {
        match &command.forwarded_for_agent {
            Some(ForwardedAgent::InChariox {
                kernel, grant_id, ..
            }) => Some(CallAsker::There {
                kernel: kernel.clone(),
                grant_id: grant_id.clone(),
            }),
            Some(ForwardedAgent::OutsideChariox) => None,
            None => self
                .reach_for_id(&command.caller.caller_id)
                .map(|reach| CallAsker::Here {
                    agent_id: reach.agent_id,
                }),
        }
    }

    pub fn call_texts_for_request(&self, command: &KernelCommand, call: &CallCommand) -> CallTexts {
        self.call_texts_for(command).or_asked_for(|| match call {
            CallCommand::Read { call_id, .. } => {
                self.call_asker(command)
                    .is_some_and(|asker| self.owned.calls.asked_for_ended_call(call_id, &asker))
                    && !self.reach_has_a_guest(&command.caller.caller_id)
            }
            _ => false,
        })
    }

    pub fn call_texts_for(&self, command: &KernelCommand) -> CallTexts {
        let person_asked = match &command.forwarded_for_agent {
            Some(ForwardedAgent::InChariox { person_asked, .. }) => Some(*person_asked),
            Some(ForwardedAgent::OutsideChariox) => None,
            // The person's own client, or the kernel itself (no connection).
            None if command.is_terminal_caller() || command.caller.connection_class.is_none() => {
                return CallTexts::Open
            }
            None if command.caller.connection_class
                == Some(crate::local::KernelConnectionClass::ExternalAgent) =>
            {
                None
            }
            None => Some(self.reach_person_asked(&command.caller.caller_id)),
        };
        let remote = self
            .reach_for_id(&command.caller.caller_id)
            .is_some_and(|reach| {
                self.owned
                    .agent_store
                    .get_agent(&reach.agent_id)
                    .map_or(true, |agent| {
                        self.remote_phone_guarded(agent.session_id(), &reach.agent_id)
                    })
            });
        let locked = remote
            || self.device_services().is_locked()
                && !self.reach_has_owner_voice_rights(&command.caller.caller_id);
        match person_asked {
            None => CallTexts::OutsideChariox { locked },
            Some(_) if locked => CallTexts::Locked,
            Some(true) => CallTexts::Open,
            Some(false) => CallTexts::NotAsked,
        }
    }
}

pub fn scrub_snapshot(call: &mut crate::local::CallSnapshot) {
    if let crate::local::CallHandler::Agent { instruction, .. } = &mut call.handler {
        instruction.clear();
    }
    call.audit.instruction = None;
    call.audit.summary = None;
    call.audit.guidance.clear();
    call.audit.tools_used.clear();
    call.text_locked = None;
}

/// Row 1936: the calls without anything that was said or agreed on them, for an agent the person did not ask. The
/// call list stays: who, when, how long.
pub fn redact_call_words(result: &mut crate::local::CallResult) {
    match result {
        crate::local::CallResult::Status { status } => {
            for open in &mut status.open_calls {
                open.lines.clear();
                scrub_snapshot(&mut open.call);
            }
        }
        crate::local::CallResult::Call { call, lines, .. } => {
            lines.clear();
            scrub_snapshot(call);
        }
        crate::local::CallResult::History { calls } => calls.iter_mut().for_each(scrub_snapshot),
        // The agent's own request comes back to it with its own words.
        crate::local::CallResult::CallRequested { .. }
        | crate::local::CallResult::EmergencyNumber { .. }
        | crate::local::CallResult::AudioAttached { .. }
        | crate::local::CallResult::AudioAccepted { .. }
        | crate::local::CallResult::Deleted { .. } => {}
    }
}

/// The same for a receipt on disk, which also keeps nothing of what the agent asked the call agent to say.
pub fn redact_call_words_for_receipt(result: &mut crate::local::CallResult) {
    redact_call_words(result);
    if let crate::local::CallResult::CallRequested { call, .. } = result {
        scrub_snapshot(call);
    }
}

/// Scrubs private call policy, call-agent settings, agent guidance/instructions, and live
/// transcript lines from any call response returned to a locked device screen while preserving
/// active-call controls.
pub fn redact_call_result_for_lock(result: &mut crate::local::CallResult) {
    match result {
        crate::local::CallResult::Status { status } => {
            status.policy = crate::calls::CallPolicy::default();
            status.policy_warning = None;
            if let Some(agent) = &mut status.call_agent {
                // Only whether it can take the call: no account, model or name.
                agent.provider = "hidden".into();
                agent.model = "hidden".into();
                agent.account_id = None;
                agent.name.clear();
                if let crate::local::CallAgentState::Unavailable { reason, remedy } =
                    &mut agent.state
                {
                    if *remedy != Some(crate::local::CallAgentRemedy::Wifi) {
                        *reason = "Unlock the phone to see why your agent can’t take over.".into();
                    }
                    *remedy = None;
                }
            }
            for open in &mut status.open_calls {
                open.lines.clear();
                scrub_snapshot(&mut open.call);
            }
        }
        crate::local::CallResult::Call { call, lines, .. } => {
            lines.clear();
            scrub_snapshot(call);
        }
        crate::local::CallResult::History { calls } => {
            calls.clear();
        }
        crate::local::CallResult::CallRequested { call, .. } => {
            scrub_snapshot(call);
        }
        crate::local::CallResult::EmergencyNumber { .. }
        | crate::local::CallResult::AudioAttached { .. }
        | crate::local::CallResult::AudioAccepted { .. }
        | crate::local::CallResult::Deleted { .. } => {}
    }
}
