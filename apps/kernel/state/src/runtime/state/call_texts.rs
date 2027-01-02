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
    /// An agent outside Chariox that the owner did not accept, or whose kernel does not say so, never gets the words.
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

impl KernelRuntimeOwnedState {
    /// The work of a turn that a guest wrote in stays the guest's when it goes on later.
    pub fn keep_guest_mark(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
        turn: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        if !task.for_a_guest && a_guest_wrote(turn, &self.attachment_store, &self.config_projection)
        {
            self.durable_state_store.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::MarkForAGuest {
                    task: task.task_id.clone(),
                },
            )?;
        }
        Ok(())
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

    /// Whether `agent_id`'s live provider run (or handed-over run before a prompt claims it) has
    /// taken in a guest's words since it started or since the owner's last own turn began.
    pub fn provider_run_took_guest_words(&self, session_id: &str, agent_id: &str) -> bool {
        self.provider_store
            .get_run_for_agent(session_id, agent_id)
            .or_else(|| crate::hot_reload::unclaimed_run_for_agent(session_id, agent_id))
            .is_some_and(|run| run.took_guest_words_since_owner_turn())
    }

    /// Records whether the turn that just began on `agent_id` carries a guest's words. An owner's
    /// own turn clears any earlier guest mark on the provider run; a guest turn sets it so work
    /// between turns keeps only guest rights until the owner's next own turn.
    pub fn note_provider_run_turn_started(
        &self,
        session_id: &str,
        agent_id: &str,
        turn: &crate::session::PromptQueueItem,
    ) {
        let for_a_guest =
            self.agent_store.get_agent(agent_id).is_ok_and(|agent| {
                agent.works_for_a_guest()
                    || !self
                        .config_projection
                        .is_the_kernel_owners_login(agent.owner_user_id())
            }) || a_guest_wrote(turn, &self.attachment_store, &self.config_projection);
        self.provider_store
            .write()
            .set_agent_took_guest_words_since_owner_turn(session_id, agent_id, for_a_guest);
        crate::hot_reload::set_unclaimed_run_took_guest_words(session_id, agent_id, for_a_guest);
    }

    /// Owned-state equivalent of `starts_work_for_a_guest` used when arming wakes and child cards.
    pub fn agent_starts_work_for_a_guest(&self, session_id: &str, agent_id: &str) -> bool {
        let Ok(agent) = self.agent_store.get_agent(agent_id) else {
            return false;
        };
        if agent.answers_visitor()
            || agent.works_for_a_guest()
            || !self
                .config_projection
                .is_the_kernel_owners_login(agent.owner_user_id())
        {
            return true;
        }
        let Ok(session) = self.session_store.get_session(session_id) else {
            return false;
        };
        match self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        {
            Some(turn) => a_guest_wrote(&turn, &self.attachment_store, &self.config_projection),
            None => self.provider_run_took_guest_words(session_id, agent_id),
        }
    }

    /// Whether this inbox event carries work or words of a guest (or an agent on another kernel):
    /// the durable `for_a_guest` mark applies uniformly across every event kind (messages, timers,
    /// watched processes, after-turn wakes, helper finished/blocked/decision results, and peer
    /// outcomes). A phone's own sentence that a call has ended is nobody's message.
    pub fn is_from_a_guests_agent(
        &self,
        event: &crate::durable_state::agent_lifecycle::InboxEvent,
    ) -> bool {
        let payload = &event.payload;
        if payload["for_a_guest"] == true {
            return true;
        }
        if event.kind == "message" {
            return match &payload["sender_kernel_id"] {
                serde_json::Value::Null => {
                    self.agent_store
                        .get_agent(&event.source_id)
                        .is_ok_and(|sender| {
                            sender.works_for_a_guest()
                                || !self
                                    .config_projection
                                    .is_the_kernel_owners_login(sender.owner_user_id())
                        })
                }
                kernel => {
                    if payload["peer_owners_consent"] == true || payload["same_owner_peer"] == true
                    {
                        return false;
                    }
                    let alone = payload["attachments"].as_array().is_none_or(Vec::is_empty);
                    let (kernel, message) = (kernel.as_str(), payload["message"].as_str());
                    !alone
                        || !kernel.zip(message).is_some_and(|(kernel, message)| {
                            super::call_tools::only_says_that_a_call_ended(message, kernel)
                        })
                }
            };
        }
        if matches!(
            event.kind.as_str(),
            "child_finished"
                | "child_blocked"
                | "child_decision"
                | "message_turn_failed"
                | "peer_event"
                | "source_completed"
                | "source_lost"
        ) {
            return self
                .agent_store
                .get_agent(&event.source_id)
                .is_ok_and(|sender| {
                    sender.works_for_a_guest()
                        || !self
                            .config_projection
                            .is_the_kernel_owners_login(sender.owner_user_id())
                });
        }
        false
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
        let turn = (self.owned.prompt_state_owner).active_prompt_for_agent(session, agent_id)?;
        self.person_asked_in(&turn, agent_id)
    }

    /// The same for a turn already read. Whoever asks more than one thing about a turn asks it of one reading: the next
    /// reading may find another turn.
    fn person_asked_in(
        &self,
        turn: &crate::session::PromptQueueItem,
        agent_id: &str,
    ) -> Option<u64> {
        if self.agent_works_for_a_guest(agent_id) || self.is_a_guests_message(turn) {
            return None;
        }
        turn.person_asked_at_ms()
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
        self.turn_the_person_asked_in(session, agent_id).is_some()
    }

    fn turn_the_person_asked_in(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Option<crate::session::PromptQueueItem> {
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        if !self.acts_for_kernel_owner(agent.owner_user_id()) || agent.answers_visitor() {
            return None;
        }
        let turn = (self.owned.prompt_state_owner).active_prompt_for_agent(session, agent_id)?;
        self.person_asked_in(&turn, agent_id)?;
        Some(turn)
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
            Some(ForwardedAgent::OutsideChariox { .. }) => return false,
            None => {}
        }
        if matches!(
            caller.caller.connection_class,
            Some(crate::local::KernelConnectionClass::ExternalAgent)
        ) {
            return false;
        }
        let agent_id = self.calling_agent(caller);
        if agent_id.is_empty() || self.is_background_work_for_a_guest(&caller.caller) {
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

    /// Whether a guest, or an agent of theirs, wrote this message.
    pub fn is_a_guests_message(&self, message: &crate::session::PromptQueueItem) -> bool {
        a_guest_wrote(
            message,
            &self.owned.attachment_store,
            &self.owned.config_projection,
        )
    }

    /// Decision 221: a turn that a guest of the Room, or an agent of theirs, began or wrote in gets no words of a
    /// call, also when the person wrote in it: what the agent answers there is for the guest too. The same holds for
    /// every turn of an agent that was started for a guest, and between turns once this provider run took in a
    /// guest's words until the owner's next own turn begins.
    pub fn a_guest_wrote_in_the_turn(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> bool {
        if self.agent_works_for_a_guest(agent_id) {
            return true;
        }
        match self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(session, agent_id)
        {
            Some(turn) => self.is_a_guests_message(&turn),
            None => self
                .owned
                .provider_run_took_guest_words(session.id(), agent_id),
        }
    }

    fn agent_works_for_a_guest(&self, agent_id: &str) -> bool {
        self.owned
            .agent_store
            .get_agent(agent_id)
            .is_ok_and(|agent| agent.works_for_a_guest())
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
                _ if command.caller.background_work.is_some() => {
                    self.is_background_work_for_a_guest(&command.caller)
                }
                Some(agent_id) => self.agent_sends_for_a_guest(&agent_id),
                // Elevated rights are always an agent's. Which one is not known when its run has just ended.
                None => command.is_sudo_command(),
            }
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

    /// Whether an elevated request of an agent that sends for a guest is carried out now, or one of a job or watched
    /// process that a guest's words started: what it starts is the guest's. The usual check does not see it: an
    /// elevated request names no agent as the parent of the new one, and a job's agent may work on other words now.
    pub fn is_carried_out_beside_a_guests_turn(&self) -> bool {
        if (self.interaction_answerer.as_ref())
            .is_some_and(|caller| self.is_background_work_for_a_guest(caller))
        {
            return true;
        }
        let Some(entry) = self
            .external_command_authority
            .as_ref()
            .map(|authority| authority.grant_id.as_str())
            .filter(|entry| entry.starts_with("sudo:"))
        else {
            return false;
        };
        let agent = (self.owned.sudo_turns.lock().ok())
            .and_then(|turns| Some(turns.get(entry)?.agent_id.clone()));
        agent.is_none_or(|agent| self.agent_sends_for_a_guest(&agent))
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

    /// Whether this inbox event carries work or words of a guest (or an agent on another kernel).
    pub fn is_from_a_guests_agent(
        &self,
        event: &crate::durable_state::agent_lifecycle::InboxEvent,
    ) -> bool {
        self.owned.is_from_a_guests_agent(event)
    }

    /// Who wrote the messages among these inbox events: a guest's agent, if one did, or another agent. `None`: there is
    /// no agent's message among them. What a helper sends as its result is not one.
    pub fn who_wrote_events<'a>(
        &self,
        events: impl Iterator<Item = &'a crate::durable_state::agent_lifecycle::InboxEvent>,
    ) -> Option<crate::session::PromptWriter> {
        let mut writer = None;
        for event in events {
            if self.is_from_a_guests_agent(event) {
                return Some(crate::session::PromptWriter::Guest);
            }
            // A local or same-owner peer message withholds call texts unless it is only
            // a phone's own sentence that a call ended.
            if event.kind == "message" {
                let call_ended_only = event.payload["sender_kernel_id"]
                    .as_str()
                    .zip(event.payload["message"].as_str())
                    .is_some_and(|(kernel, message)| {
                        event.payload["attachments"]
                            .as_array()
                            .is_none_or(Vec::is_empty)
                            && super::call_tools::only_says_that_a_call_ended(message, kernel)
                    });
                if !call_ended_only {
                    writer = Some(crate::session::PromptWriter::Agent);
                }
            }
        }
        writer
    }

    /// The person, a guest or another agent writes into the agent's running turn: `Ok` says who, and names that turn
    /// (`None`: whichever runs), `Err` a waiting message sent into it, which counts for whoever wrote it.
    pub fn note_someone_writes(
        &self,
        session_id: &str,
        agent_id: &str,
        turn_or_waiting: Result<(crate::session::PromptWriter, Option<&str>), &str>,
    ) -> Option<crate::runtime::prompt_state::WroteInTurn> {
        let session = self.owned.session_store.get_session(session_id).ok()?;
        let wrote = self.owned.prompt_state_owner.mark_turn_written_by(
            &session,
            agent_id,
            turn_or_waiting,
            crate::session::unix_epoch_ms(),
        );
        if wrote.is_some() {
            if let Some(active) = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
            {
                if self.is_a_guests_message(&active) {
                    self.owned
                        .provider_store
                        .write()
                        .set_agent_took_guest_words_since_owner_turn(session_id, agent_id, true);
                    if let Ok(Some(task)) = self.owned.durable_state_store.agent_turn_task(
                        session_id,
                        agent_id,
                        active.id(),
                    ) {
                        let _ = self.owned.keep_guest_mark(&task, &active);
                    }
                }
            }
        }
        wrote
    }

    /// Reading a guest's agent's event by sequence marks the turn as having taken a guest's words.
    /// Reading a same-owner peer message still withholds call texts without removing owner rights.
    pub fn note_events_read<'a>(
        &self,
        session_id: &str,
        agent_id: &str,
        events: impl Iterator<Item = &'a crate::durable_state::agent_lifecycle::InboxEvent>,
    ) {
        let mut peer_message = false;
        for event in events {
            if self.is_from_a_guests_agent(event) {
                let guest = crate::session::PromptWriter::Guest;
                let _ = self.note_someone_writes(session_id, agent_id, Ok((guest, None)));
                return;
            }
            if event.kind == "message" && !event.payload["sender_kernel_id"].is_null() {
                let call_ended_only = event.payload["sender_kernel_id"]
                    .as_str()
                    .zip(event.payload["message"].as_str())
                    .is_some_and(|(kernel, message)| {
                        event.payload["attachments"]
                            .as_array()
                            .is_none_or(Vec::is_empty)
                            && super::call_tools::only_says_that_a_call_ended(message, kernel)
                    });
                if !call_ended_only {
                    peer_message = true;
                }
            }
        }
        if peer_message {
            let agent = crate::session::PromptWriter::Agent;
            let _ = self.note_someone_writes(session_id, agent_id, Ok((agent, None)));
        }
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
            if let Some(active) = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
            {
                if !self.agent_works_for_a_guest(agent_id) && !self.is_a_guests_message(&active) {
                    self.owned
                        .provider_store
                        .write()
                        .set_agent_took_guest_words_since_owner_turn(session_id, agent_id, false);
                }
            }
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

    /// Whether a guest of a Room, or an agent of theirs, writes through this client.
    pub fn is_a_guests_client(&self, attachment_id: &str) -> bool {
        self.owned
            .attachment_store
            .get_attachment(attachment_id)
            .is_ok_and(|client| !self.acts_for_kernel_owner(client.owner_user_id()))
    }

    /// Someone other than the person changes a waiting message: it is no longer the person's own.
    pub fn note_another_edits(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        writer: Option<crate::session::PromptWriter>,
    ) {
        let writer = writer.map(|writer| (writer, crate::session::unix_epoch_ms()));
        if let Ok(session) = self.owned.session_store.get_session(session_id) {
            self.owned
                .prompt_state_owner
                .mark_queued_prompt_edited_by_another(&session, agent_id, prompt_id, writer);
        }
    }

    /// The same for a reach caller: what a forwarded request's `OnBehalfOf.person_asked` vouches for.
    pub fn reach_person_asked(&self, grant_id: &str) -> bool {
        self.of_the_reach_turn(grant_id, |session, agent_id| {
            self.person_asked_in_turn(session, agent_id)
        })
    }

    /// Whether the agent run behind a reach id may pair something for the person: they began its turn or wrote in it, and
    /// no one else did, neither a guest nor another agent. A job has no turn of its own, and of an agent that another
    /// kernel runs here only that kernel knows it.
    pub fn reach_only_the_person_asked(&self, id: &str) -> bool {
        let is_job = (id.strip_prefix(super::reach::REACH_PREFIX))
            .is_some_and(|run| run.starts_with(super::reach::JOB_REACH_PREFIX));
        !is_job
            && self.of_the_reach_turn(id, |session, agent_id| {
                self.turn_the_person_asked_in(session, agent_id)
                    .is_some_and(|turn| {
                        !turn.another_agent_wrote()
                            && !turn.source_client_id().is_some_and(|client| {
                                client.starts_with(crate::session::LEASED_AGENT_CLIENT_PREFIX)
                            })
                    })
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

    /// Another kernel knows the agent that asks but not who wrote in its turn. This one does, and refuses what a
    /// guest's words may not have before it leaves: the text of a call (decision 221), and a change to a Vault or a
    /// Cloud sign-in.
    pub fn admit_forwarded_request(
        &self,
        origin: &crate::runtime::kernel_gateway::Origin,
        request: &crate::local::LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        match request {
            crate::local::LocalDaemonRequest::Call(call)
                if self.reach_has_a_guest(&origin.grant_id)
                    || self.is_work_for_a_guest(origin.background_work.as_deref()) =>
            {
                CallTexts::NotAsked.admit(&call.command)
            }
            _ => self.admit_forwarded_change(origin, request),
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
            Some(ForwardedAgent::OutsideChariox { .. }) => None,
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
                    && !self.is_background_work_for_a_guest(&command.caller)
            }
            _ => false,
        })
    }

    pub fn call_texts_for(&self, command: &KernelCommand) -> CallTexts {
        let person_asked = match &command.forwarded_for_agent {
            _ if self.is_accepted_outside_agent(command) => Some(true),
            Some(ForwardedAgent::InChariox { person_asked, .. }) => Some(*person_asked),
            Some(ForwardedAgent::OutsideChariox { .. }) => None,
            // The person's own client, or the kernel itself (no connection).
            None if command.is_terminal_caller() || command.caller.connection_class.is_none() => {
                return CallTexts::Open
            }
            None if command.caller.connection_class
                == Some(crate::local::KernelConnectionClass::ExternalAgent) =>
            {
                None
            }
            None => Some(
                self.reach_person_asked(&command.caller.caller_id)
                    && !self.is_background_work_for_a_guest(&command.caller),
            ),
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
