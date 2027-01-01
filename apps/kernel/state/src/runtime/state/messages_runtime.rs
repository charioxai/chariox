// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Runtime wiring for cellular SMS Messages (row 1039): request handling, memory-only contact
//! name enrichment via `Device.Contacts` (o#2105), `PersonInbox` notification sync, and the
//! `sms_reply_approval` send-preview card every agent text waits on (row 1336).
use super::agent_texts::{SaidBefore, Text};
use super::*;
use crate::local::{MessagesCommand, MessagesResult, SmsSenderKind, SmsThreadSummary};
#[cfg(any(test, feature = "test-support"))]
use crate::messages::sms_backend::SmsBackend;
use crate::messages::sms_backend::{ModemOutboundSms, ModemSmsItem, SmsSignal, SMS_TIME_UNKNOWN};
use crate::messages::{modem_was_silent, IncomingSmsEvent, MessagesService, ModemAnswer};

/// A modem that hung up or did not answer is asked again after this pause.
const SMS_MODEM_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

pub const SMS_ASK_PROMPT_PREFIX: &str = "sms-ask-";
pub const SMS_APPROVAL_CARD_TYPE: &str = "sms_reply_approval";
pub const SMS_APPROVAL_CARD_PREFIX: &str = "sms-reply-";
pub const SMS_APPROVAL_OPERATION_PREFIX: &str = "sms-reply:";
pub const SMS_APPROVAL_SEND_CHOICE_ID: &str = "send";
pub const SMS_APPROVAL_CANCEL_CHOICE_ID: &str = "cancel";
/// The agent inbox event that says how its send-preview card ended.
pub const SMS_SEND_ANSWERED_EVENT: &str = "sms_send_answered";

pub fn is_sms_send_preview_interaction_id(interaction_id: &str) -> bool {
    interaction_id.starts_with(SMS_APPROVAL_CARD_PREFIX)
}

pub fn is_sms_send_preview_decision(interaction: &crate::session::RuntimeInteraction) -> bool {
    is_sms_send_preview_interaction_id(interaction.id())
        || interaction
            .kernel_operation_id()
            .is_some_and(|op| op.starts_with(SMS_APPROVAL_OPERATION_PREFIX))
        || interaction.card_type() == SMS_APPROVAL_CARD_TYPE
}

impl KernelRuntimeState {
    pub fn messages_service(&self) -> Arc<MessagesService> {
        self.owned
            .messages
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn messages_changes(&self) -> Arc<RuntimeChangeSignal> {
        Arc::clone(&self.owned.messages_changes)
    }

    pub fn notify_messages_changed(&self) {
        self.owned.messages_changes.record_change();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_messages_backend(&self, backend: Arc<dyn SmsBackend>) {
        let replacement = Arc::new(MessagesService::new(
            backend,
            Arc::new(self.owned.durable_state_store.clone()),
        ));
        *self
            .owned
            .messages
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = replacement;
        self.notify_messages_changed();
    }

    /// Follows this machine's modem for as long as the kernel runs, also one that is not there or
    /// not ready yet. Returns at once on a machine without anything to follow (zero polling).
    pub async fn run_messages_watcher(&self) {
        let service = self.messages_service();
        let mut answers = service.modem_answers();
        let mut followed = false;
        loop {
            match service.subscribe_modem().await {
                Ok(Some(signals)) => {
                    followed = true;
                    self.follow_sms_modem(&service, signals, &mut answers).await;
                }
                Ok(None) if !followed => return,
                Ok(None) | Err(_) => {}
            }
            tokio::time::sleep(SMS_MODEM_RETRY).await;
        }
    }

    /// Until the modem's signals end: takes in each text, and after every other signal asks the
    /// modem what it can do and which texts it holds. A restart that is over before anybody could
    /// ask is one of those signals too. A modem that did not answer, whoever asked, is asked again
    /// after a pause; pages only wait for the word that it answered.
    async fn follow_sms_modem(
        &self,
        service: &MessagesService,
        mut signals: tokio::sync::mpsc::Receiver<SmsSignal>,
        answers: &mut tokio::sync::watch::Receiver<ModemAnswer>,
    ) {
        let mut revisions = service.subscribe_changes();
        let mut ask = true;
        loop {
            let mut unanswered = false;
            if std::mem::take(&mut ask) {
                let modem = service.read_modem().await;
                // Before the texts: reading those can take long.
                self.pass_on_modem_answer(answers);
                unanswered = match modem {
                    Ok(modem) if modem.sms_capable => {
                        let received_ok = self.take_in_waiting_texts(service).await;
                        let outbound_ok = self.reconcile_unconfirmed_texts(service).await;
                        !(received_ok && outbound_ok)
                    }
                    Ok(_) => false,
                    Err(_) => true,
                };
            }
            unanswered |= answers.borrow().silent;
            tokio::select! {
                signal = signals.recv() => match signal {
                    Some(SmsSignal::Received(item)) => {
                        self.take_in_text(service, item).await;
                        ask = unanswered;
                    }
                    Some(SmsSignal::Outbound(item)) => {
                        self.handle_outbound_sms_signal(service, item).await;
                        ask = unanswered;
                    }
                    Some(SmsSignal::Modem) => ask = true,
                    None => break,
                },
                // Late outbound delivery transitions (e.g. Uncertain -> Sent/Failed) update revision.
                Ok(()) = revisions.changed() => {
                    self.notify_messages_changed();
                }
                // Another reader of the modem was the first to see it change.
                Ok(()) = answers.changed() => {
                    if !answers.borrow().silent {
                        self.notify_messages_changed();
                        ask = true;
                    }
                }
                () = tokio::time::sleep(SMS_MODEM_RETRY), if unanswered => ask = true,
            }
        }
        let _ = service.read_modem().await;
        self.pass_on_modem_answer(answers);
    }

    /// A silent modem is no news: reading it again would only make the pages wait too.
    fn pass_on_modem_answer(&self, answers: &mut tokio::sync::watch::Receiver<ModemAnswer>) {
        if answers.has_changed().unwrap_or(false) && !answers.borrow_and_update().silent {
            self.notify_messages_changed();
        }
    }

    /// Whether the modem answered. One that is not enabled yet refuses, and says when it is.
    async fn take_in_waiting_texts(&self, service: &MessagesService) -> bool {
        let owner = self.kernel_owner_user_id();
        match service.sync_modem_once(&owner).await {
            Ok(events) => {
                for event in events {
                    self.handle_incoming_sms_event(event).await;
                }
                true
            }
            Err(error) => !modem_was_silent(&error),
        }
    }

    async fn reconcile_unconfirmed_texts(&self, service: &MessagesService) -> bool {
        let owner = self.kernel_owner_user_id();
        match service.reconcile_unconfirmed_outbound(&owner).await {
            Ok(updated) => {
                if updated > 0 {
                    self.notify_messages_changed();
                }
                true
            }
            Err(error) => !modem_was_silent(&error),
        }
    }

    async fn handle_outbound_sms_signal(&self, service: &MessagesService, item: ModemOutboundSms) {
        let owner = self.kernel_owner_user_id();
        match service.apply_outbound_modem_state(&owner, item).await {
            Ok(true) => self.notify_messages_changed(),
            Ok(false) => {}
            Err(error) => {
                let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                crate::logging::warn_with_fields(
                    "daemon.messages",
                    "failed to apply outbound SMS modem state",
                    serde_json::json!({ "error": code }),
                );
            }
        }
    }

    async fn take_in_text(&self, service: &MessagesService, item: ModemSmsItem) {
        let owner = self.kernel_owner_user_id();
        match service.ingest_modem_sms(&owner, item).await {
            Ok(Some(event)) => self.handle_incoming_sms_event(event).await,
            Ok(None) => {}
            Err(error) => {
                let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                crate::logging::warn_with_fields(
                    "daemon.messages",
                    "failed to ingest incoming SMS",
                    serde_json::json!({ "error": code }),
                );
            }
        }
    }

    pub async fn messages_for_caller(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        command: MessagesCommand,
    ) -> Result<MessagesResult, DaemonError> {
        let user = crate::runtime::command::command_caller_user_id(caller);
        if caller.is_terminal_caller() {
            return self
                .messages_request(&user, command, SmsSenderKind::Person, None, None)
                .await;
        }
        if let MessagesCommand::SetRules { rules } = &command {
            if self.acts_in_the_owners_place(caller) {
                self.check_agent_text_rules(&user, rules, true)?;
                return self
                    .messages_request(&user, command, SmsSenderKind::Agent, None, None)
                    .await;
            }
            return Err(crate::messages::refuse(
                "messages_rules_owner_only",
                "Only the owner or an agent acting for the owner can change Messages rules.",
                false,
            ));
        }
        if let Some(grant_id) = caller.external_grant_id() {
            let has_independent_origin =
                caller.caller.background_work.is_some() || caller.forwarded_for_agent.is_some();
            let guest_origin =
                has_independent_origin && !self.owner_consent(caller).carries_owners_consent();
            return self
                .messages_for_grant(
                    &user,
                    &grant_id,
                    &caller.command_id,
                    command,
                    has_independent_origin,
                    guest_origin,
                )
                .await;
        }
        // The CLI socket and kernel requests carry the live run's reach identity.
        // Never let an agent send as a person or skip an incoming Ask me decision.
        let reach = caller
            .reach_caller_id()
            .and_then(|id| self.reach_for_id(&id))
            .filter(|reach| reach.owner_user_id == user)
            .ok_or(DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted,
            })?;
        let agent = self.owned.agent_store.get_agent(&reach.agent_id)?;
        let session = self.owned.session_store.get_session(agent.session_id())?;
        let has_independent_origin =
            caller.caller.background_work.is_some() || caller.forwarded_for_agent.is_some();
        let guest_caller = if has_independent_origin {
            !self.owner_consent(caller).carries_owners_consent()
        } else {
            agent.answers_visitor() || self.a_guest_wrote_in_the_turn(&session, agent.id())
        };
        self.messages_agent_request_with_consent(&session, &agent, command, guest_caller, false)
            .await
    }

    /// Messages under a grant: a /sudo window acts as its agent, an approved external agent as
    /// itself. The grant lets it ask to text; the person's switch says whether it may (row 1628).
    async fn messages_for_grant(
        &self,
        user: &str,
        grant_id: &str,
        command_id: &str,
        command: MessagesCommand,
        has_independent_origin: bool,
        guest_origin: bool,
    ) -> Result<MessagesResult, DaemonError> {
        let not_granted = DaemonError::UserDomainRefused {
            reason: crate::error::UserDomainRefusalReason::NotGranted,
        };
        if grant_id.starts_with("sudo:") {
            let window = self.sudo_window_bound(grant_id)?;
            if window.owner_user_id != user {
                return Err(not_granted);
            }
            let agent = self.owned.agent_store.get_agent(&window.agent_id)?;
            let session = self.owned.session_store.get_session(agent.session_id())?;
            let guest_caller = if has_independent_origin {
                guest_origin
            } else {
                agent.answers_visitor() || self.a_guest_wrote_in_the_turn(&session, agent.id())
            };
            return self
                .messages_agent_request_with_consent(&session, &agent, command, guest_caller, false)
                .await;
        }
        if guest_origin {
            return Err(crate::messages::refuse(
                "messages_owner_only",
                "Only the phone owner's agents can access cellular SMS messages.",
                false,
            ));
        }
        self.sweep_kernel_access();
        if self
            .access_grant_summary(grant_id)
            .is_none_or(|grant| grant.owner_user_id != user)
        {
            return Err(not_granted);
        }
        let MessagesCommand::Send { to, body } = &command else {
            return self
                .messages_for_approved_agent(user, grant_id, command, false)
                .await;
        };
        let send =
            self.messages_service()
                .approved_send(format!("{grant_id}:{command_id}"), to, body)?;
        let mut sent = send.sent.lock().await;
        if let Some(result) = sent.as_ref() {
            return Ok(result.clone());
        }
        let result = self
            .messages_for_approved_agent(user, grant_id, command, false)
            .await?;
        *sent = Some(result.clone());
        Ok(result)
    }

    /// An agent the person approved, here or on the kernel that forwarded its request, which has
    /// already been admitted (`authorize_external_request`, `authorize_on_behalf_of_request`).
    /// Its texts are recorded as an agent's, never as the person's, and go through the person's
    /// switch like every agent's. `grant_id` says how it was admitted: under a live /sudo window
    /// of its own kernel, or as the owner's agent there without one.
    /// Applies the shared call/text phone-number rule (rows 2464 and 3135) before SMS validation:
    /// - Existing thread IDs check their peer against the shared emergency guard before passing
    ///   through untouched.
    /// - Emergency numbers (built-in or SIM-listed) are never rewritten and are refused explicitly.
    /// - `00...` international numbers convert to `+...` (unless emergency or short).
    /// - Plain national numbers matching a saved contact without a country code qualify with the
    ///   SIM's home country (never the visited foreign network).
    /// - Hand-typed plain national numbers and short/service codes stay untouched.
    async fn resolve_outbound_sms_recipient(
        &self,
        owner_user_id: &str,
        raw_to: &str,
    ) -> Result<String, DaemonError> {
        let trimmed = raw_to.trim();
        if trimmed.is_empty() {
            return Ok(trimmed.to_owned());
        }
        let refuse_emergency = || {
            crate::messages::refuse(
                "messages_invalid_recipient",
                "Emergency numbers cannot be texted.",
                false,
            )
        };
        if let Some(peer) = self
            .messages_service()
            .thread_peer(owner_user_id, trimmed)?
        {
            if crate::phone_number::is_emergency_number(&peer, &[])
                || self.calls().is_emergency_number(&peer)
            {
                return Err(refuse_emergency());
            }
            let (_, sim_emergency_numbers) =
                self.calls().sim_home_country_and_emergency_numbers().await;
            if crate::phone_number::is_emergency_number(&peer, &sim_emergency_numbers) {
                return Err(refuse_emergency());
            }
            return Ok(trimmed.to_owned());
        }
        let Ok(normalized) = crate::phone_number::normalize_dial_number(trimmed) else {
            return Ok(trimmed.to_owned());
        };
        if crate::phone_number::is_emergency_number(&normalized, &[])
            || self.calls().is_emergency_number(&normalized)
        {
            return Err(refuse_emergency());
        }
        if normalized.starts_with('+') {
            let (_, sim_emergency_numbers) =
                self.calls().sim_home_country_and_emergency_numbers().await;
            if crate::phone_number::is_emergency_number(&normalized, &sim_emergency_numbers) {
                return Err(refuse_emergency());
            }
            return Ok(normalized);
        }
        let source = if normalized.starts_with("00") {
            crate::phone_number::DialSource::Direct
        } else {
            self.dial_source_for_number(&normalized).await
        };
        if !normalized.starts_with("00")
            && source != crate::phone_number::DialSource::SavedContactWithoutCountryCode
        {
            let (_, sim_emergency_numbers) =
                self.calls().sim_home_country_and_emergency_numbers().await;
            if crate::phone_number::is_emergency_number(&normalized, &sim_emergency_numbers) {
                return Err(refuse_emergency());
            }
            return Ok(trimmed.to_owned());
        }
        let (home, sim_emergency_numbers) =
            self.calls().sim_home_country_and_emergency_numbers().await;
        if crate::phone_number::is_emergency_number(&normalized, &sim_emergency_numbers) {
            return Err(refuse_emergency());
        }
        Ok(crate::phone_number::qualify_number_with_home_country(
            &normalized,
            source,
            home,
            true,
            &sim_emergency_numbers,
        ))
    }

    pub async fn messages_for_approved_agent(
        &self,
        user: &str,
        grant_id: &str,
        mut command: MessagesCommand,
        forwarded_person_asked: bool,
    ) -> Result<MessagesResult, DaemonError> {
        // The phone and its texts are the kernel owner's.
        if !self.is_gateway_owner(user) {
            return Err(crate::messages::refuse(
                "messages_owner_only",
                "Only the phone owner's agents can access cellular SMS messages.",
                false,
            ));
        }
        if let MessagesCommand::Send { to, body } = &mut command {
            *to = self.resolve_outbound_sms_recipient(user, to).await?;
            let target = self.messages_service().outbound_target(user, to)?;
            let said = SaidBefore {
                sudo: grant_id.starts_with("sudo:"),
                standing: self.messages_service().standing_send(user, &target)?,
                person_asked: forwarded_person_asked,
                ..Default::default()
            };
            if self.agent_text(&target, said)? == Text::Ask {
                if grant_id.starts_with(super::reach::REACH_PREFIX) {
                    return Err(crate::runtime::kernel_access::Refusal::TextNeedsApproval.error());
                }
                return self
                    .request_sms_send_preview(user, target, body, None, None)
                    .await;
            }
        }
        self.messages_request(user, command, SmsSenderKind::Agent, None, None)
            .await
    }

    pub async fn messages_agent_request(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        command: MessagesCommand,
    ) -> Result<MessagesResult, DaemonError> {
        let guest_caller =
            agent.answers_visitor() || self.a_guest_wrote_in_the_turn(session, agent.id());
        let sets_rules_for_owner = self
            .owner_consent_of_agent(agent.id())
            .carries_owners_consent();
        self.messages_agent_request_with_consent(
            session,
            agent,
            command,
            guest_caller,
            sets_rules_for_owner,
        )
        .await
    }

    async fn messages_agent_request_with_consent(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        mut command: MessagesCommand,
        guest_caller: bool,
        sets_rules_for_owner: bool,
    ) -> Result<MessagesResult, DaemonError> {
        if agent.archived()
            || agent.session_id() != session.id()
            || session.status() == crate::session::SessionStatus::Ended
        {
            return Err(crate::messages::refuse(
                "messages_tool_unavailable",
                "Messages tools require a live Room agent.",
                false,
            ));
        }
        self.authorize_room_provider_epoch(
            self.room_provider_origin
                .as_ref()
                .map(|(agent, _)| agent.as_str()),
            self.room_provider_origin
                .as_ref()
                .map(|(_, run)| run.as_str()),
        )?;
        // Parity belongs to the phone owner's own agents acting with the owner's consent;
        // guests, guest-written turns, and guest-started background work cannot read or send the
        // owner's cellular SMS. When a caller carries an independent work origin (`background_work`
        // or forwarded origin), `guest_caller` reflects that saved origin rather than the parent
        // agent's later turn.
        let guest =
            self.notification_guest(session.owner_user_id(), agent.owner_user_id()) || guest_caller;
        if guest {
            return Err(crate::messages::refuse(
                "messages_owner_only",
                "Only the phone owner's agents can access cellular SMS messages.",
                false,
            ));
        }

        let owner = session.owner_user_id();
        let agent_id = Some(agent.id().to_string());
        let session_id = Some(session.id().to_string());
        match &mut command {
            MessagesCommand::Send { to, body } => {
                *to = self.resolve_outbound_sms_recipient(owner, to).await?;
                // An Ask me prompt keeps the owner's choice at its delivery.
                let ask_me = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(session, agent.id())
                    .is_some_and(|prompt| prompt.id().starts_with(SMS_ASK_PROMPT_PREFIX));
                let sudo = self
                    .sudo_task_authorizes_agent(session.id(), agent.id())
                    .await;
                let service = self.messages_service();
                let target = service.outbound_target(owner, to)?;
                let said = SaidBefore {
                    sudo,
                    ask_me,
                    standing: service.standing_send(owner, &target)?,
                    person_asked: self.person_asked_in_turn(session, agent.id()),
                };
                let unlocked_by_voice = self.turn_has_owner_voice_rights(session, agent.id());
                let locked = self.remote_phone_guarded(session.id(), agent.id())
                    || self.device_services().is_locked() && !unlocked_by_voice;
                if self.agent_text_with_lock(&target, said, locked)? == Text::Ask {
                    return self
                        .request_sms_send_preview(owner, target, body, agent_id, session_id)
                        .await;
                }
            }
            MessagesCommand::ProposeAgentReply { thread_id, body } => {
                self.refuse_agent_texts_when_off()?;
                let target = self.messages_service().outbound_target(owner, thread_id)?;
                return self
                    .request_sms_send_preview(owner, target, body, agent_id, session_id)
                    .await;
            }
            MessagesCommand::SetRules { rules } => {
                self.check_agent_text_rules(owner, rules, sets_rules_for_owner)?;
            }
            // The person taps a text they see; an agent names one, so a wrong id must not
            // read as "deleted".
            MessagesCommand::DeleteMessage { message_id }
                if self
                    .durable_state_store()
                    .get_sms_message(owner, message_id)?
                    .is_none() =>
            {
                return Err(crate::messages::refuse(
                    "messages_message_not_found",
                    "No text has that message_id. Take it from chariox.messages.read_thread.",
                    false,
                ));
            }
            _ => {}
        }
        self.messages_request(owner, command, SmsSenderKind::Agent, agent_id, session_id)
            .await
    }

    fn check_agent_text_rules(
        &self,
        owner: &str,
        rules: &crate::local::MessagesRules,
        for_the_owner: bool,
    ) -> Result<(), DaemonError> {
        let next = crate::messages::validate_rules(rules.clone())?;
        let current = self.messages_service().get_rules(owner)?;
        let mut granted = crate::messages::new_standing_sends(&current, &next);
        if for_the_owner {
            // A contact exception overrides the paid-number check at send time.
            // A general rule still leaves that check in place.
            granted.retain(|peer| {
                next.contact_rules.iter().any(|rule| rule.peer == *peer)
                    && crate::messages::paid::costs_extra(peer)
            });
        }
        if granted.is_empty() {
            return Ok(());
        }
        let who = granted.join(", ");
        Err(crate::messages::refuse(
            "messages_standing_send_person_only",
            format!(
                "Only the person can let agents text {who} without confirming each text. Ask the person to set auto_reply for {who} in Messages rules; until then chariox.messages.send shows them each text on a Send/Cancel card."
            ),
            false,
        ))
    }

    async fn messages_request(
        &self,
        owner_user_id: &str,
        command: MessagesCommand,
        sent_by: SmsSenderKind,
        agent_id: Option<String>,
        session_id: Option<String>,
    ) -> Result<MessagesResult, DaemonError> {
        let service = self.messages_service();
        match command {
            MessagesCommand::Status => {
                let status = service.status(owner_user_id).await?;
                Ok(MessagesResult::Status { status })
            }
            MessagesCommand::ListThreads { limit, before_ms } => {
                let (mut threads, unread_count) =
                    service.list_threads(owner_user_id, limit, before_ms)?;
                self.enrich_threads_with_contacts(&mut threads).await;
                Ok(MessagesResult::Threads {
                    threads,
                    unread_count,
                })
            }
            MessagesCommand::GetThread {
                thread_id,
                limit,
                before_seq,
            } => {
                let (mut thread, messages) =
                    service.get_thread(owner_user_id, &thread_id, limit, before_seq)?;
                self.enrich_threads_with_contacts(std::slice::from_mut(&mut thread))
                    .await;
                Ok(MessagesResult::Thread { thread, messages })
            }
            MessagesCommand::Send { to, body } => {
                let resolved_to = self
                    .resolve_outbound_sms_recipient(owner_user_id, &to)
                    .await?;
                self.prepare_call_texts_logged();
                let before = service.current_revision();
                let result = service
                    .send_message(
                        owner_user_id,
                        &resolved_to,
                        &body,
                        sent_by,
                        agent_id,
                        session_id,
                    )
                    .await;
                // Network failures also create a durable bubble for retry. Wake every
                // subscriber before returning the modem error to the sending client.
                if service.current_revision() != before {
                    self.notify_messages_changed();
                }
                let (message, mut thread) = result?;
                self.enrich_threads_with_contacts(std::slice::from_mut(&mut thread))
                    .await;
                Ok(MessagesResult::Sent { message, thread })
            }
            MessagesCommand::MarkRead {
                thread_id,
                up_to_seq,
            } => {
                self.prepare_call_texts_logged();
                let unread_count = service.mark_read(owner_user_id, &thread_id, up_to_seq)?;
                let _ = self.clear_thread_sms_notice(owner_user_id, &thread_id);
                self.notify_messages_changed();
                Ok(MessagesResult::MarkedRead {
                    thread_id,
                    unread_count,
                })
            }
            MessagesCommand::DeleteMessage { message_id } => {
                let thread_id = self
                    .durable_state_store()
                    .get_sms_message(owner_user_id, &message_id)?
                    .map(|message| message.thread_id);
                let unread_count = service.delete_message(owner_user_id, &message_id)?;
                if let Some(thread_id) = thread_id {
                    let _ = self.forget_message_in_sms_notice(owner_user_id, &thread_id);
                }
                self.notify_messages_changed();
                Ok(MessagesResult::Deleted {
                    id: message_id,
                    unread_count,
                })
            }
            MessagesCommand::DeleteThread { thread_id } => {
                let unread_count = service.delete_thread(owner_user_id, &thread_id)?;
                let _ = self.clear_thread_sms_notice(owner_user_id, &thread_id);
                self.notify_messages_changed();
                Ok(MessagesResult::Deleted {
                    id: thread_id,
                    unread_count,
                })
            }
            MessagesCommand::GetRules => {
                let rules = service.get_rules(owner_user_id)?;
                Ok(MessagesResult::Rules { rules })
            }
            MessagesCommand::SetRules { rules } => {
                let saved = service.set_rules(owner_user_id, rules)?;
                self.notify_messages_changed();
                Ok(MessagesResult::Rules { rules: saved })
            }
            MessagesCommand::ProposeAgentReply { .. } => Err(crate::messages::refuse(
                "messages_agent_only",
                "Only an agent proposes a text for the person to send; send it from Messages instead.",
                false,
            )),
        }
    }

    pub async fn handle_incoming_sms_event(&self, event: IncomingSmsEvent) {
        // Nobody knows when it came: it counts as unread, but is not announced or answered as new.
        if event.message.timestamp_ms == SMS_TIME_UNKNOWN {
            self.notify_messages_changed();
            return;
        }
        let mut thread = event.thread;
        self.enrich_threads_with_contacts(std::slice::from_mut(&mut thread))
            .await;
        let sender_label = thread
            .contact_name
            .clone()
            .unwrap_or_else(|| thread.peer.clone());
        let _ = self
            .notify_incoming_sms(
                &event.owner_user_id,
                &thread.thread_id,
                &event.message.message_id,
                &sender_label,
            )
            .await;
        self.notify_messages_changed();

        if matches!(
            event.matched_rule.mode,
            crate::local::SmsAutoReplyMode::AutoReply | crate::local::SmsAutoReplyMode::AskMe
        ) {
            self.dispatch_incoming_sms_rule_to_agent(
                &event.owner_user_id,
                &thread,
                &sender_label,
                &event.message,
                &event.matched_rule,
            )
            .await;
        }
    }

    async fn dispatch_incoming_sms_rule_to_agent(
        &self,
        owner_user_id: &str,
        thread: &SmsThreadSummary,
        sender_label: &str,
        message: &crate::local::SmsMessageRecord,
        rule: &crate::local::SmsRule,
    ) {
        // The rule asks an agent for an answer, and agents may not send one.
        if self.agent_texts_are_off() {
            return;
        }
        let Ok(rules) = self.messages_service().get_rules(owner_user_id) else {
            return;
        };
        let Some(target) = rules.default_agent else {
            return;
        };
        let Ok(session) = self.owned.session_store.get_session(&target.session_id) else {
            return;
        };
        if session.status() == crate::session::SessionStatus::Ended
            || !self.acts_for_room_owner(&session, owner_user_id)
        {
            return;
        }
        let Ok(agent) = self.owned.agent_store.get_agent(&target.agent_id) else {
            return;
        };
        if agent.archived() || agent.session_id() != session.id() {
            return;
        }
        let Ok(attachment) = self.ensure_agent_message_attachment(session.id(), &agent) else {
            return;
        };
        let action_line = match rule.mode {
            crate::local::SmsAutoReplyMode::AutoReply => format!(
                "Rule mode: auto_reply. Send your reply now with `chariox.messages.send` (load via `chariox.tools.find` if needed) using `to: \"{}\"`.",
                thread.thread_id
            ),
            crate::local::SmsAutoReplyMode::AskMe => format!(
                "Rule mode: ask_me. Draft a reply and ask the person for approval with `chariox.messages.propose_reply` (load via `chariox.tools.find` if needed) using `thread_id: \"{}\"`.",
                thread.thread_id
            ),
            crate::local::SmsAutoReplyMode::Off => return,
        };
        let instruction_line = if rule.instruction.is_empty() {
            String::new()
        } else {
            format!("\nOwner instruction: {}", rule.instruction)
        };
        let prompt_text = format!(
            "Incoming SMS from {sender_label} (thread_id: {thread_id}):\n{body}\n\n{action_line}{instruction_line}",
            thread_id = thread.thread_id,
            body = message.body,
        );
        // Preserve the owner's choice at delivery, even if rules change while queued.
        let prompt_id = match rule.mode {
            crate::local::SmsAutoReplyMode::AskMe => {
                format!("{SMS_ASK_PROMPT_PREFIX}{}", message.message_id)
            }
            _ => format!("sms-in-{}", message.message_id),
        };
        let prompt = crate::session::PromptQueueItem::new(
            prompt_id,
            attachment,
            agent.id(),
            prompt_text,
            crate::session::PromptStatus::Queued,
        )
        .with_prompt_author("Messages");
        let mut prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        };
        if prepared
            .prepare_task_prompt_identity(|| self.owned.session_store.reserve_prompt_id())
            .is_err()
        {
            return;
        }
        let Ok(submission) = self.submit_prepared_prompt(prepared).await else {
            return;
        };
        if let Some(dispatch) = submission.dispatch {
            if let crate::session::PromptSubmissionOutcome::Started { prompt } = submission.outcome
            {
                self.start_active_turn_with_trace_id(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    prompt.id(),
                    &dispatch.provider_run_id,
                    "incoming-sms",
                );
            }
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
    }

    /// The person's send-preview card (`sms_reply_approval`): recipient and exact text, Send or
    /// Cancel. Nothing is sent before Send; the agent hears how the card ended in its inbox.
    async fn request_sms_send_preview(
        &self,
        owner_user_id: &str,
        target: crate::messages::OutboundTarget,
        body: &str,
        agent_id: Option<String>,
        session_id: Option<String>,
    ) -> Result<MessagesResult, DaemonError> {
        let validated_body = crate::messages::validate_body(body)?;
        let service = self.messages_service();
        let copy = |key: &str, values: &[(&str, &str)]| {
            super::calls_runtime::card_copy(SMS_APPROVAL_CARD_TYPE, key, values)
        };
        let recipient = match self.contact_name(&target.peer).await {
            Some(name) => format!("{name} ({})", target.peer),
            None => target.peer.clone(),
        };
        let title_key = if target.existing_thread {
            "title_reply"
        } else {
            "title_new"
        };
        let title = copy(title_key, &[("recipient", &recipient)]);

        // Without a Room of its own: the one of the person's agent for texts while it is open, else any open one.
        let shows_cards = |room: &crate::session::RuntimeSession| {
            room.status() != crate::session::SessionStatus::Ended
                && self.acts_for_room_owner(room, owner_user_id)
        };
        let target_session_id = session_id
            .clone()
            .or_else(|| {
                let agent = service.get_rules(owner_user_id).ok()?.default_agent?;
                self.owned
                    .session_store
                    .get_session(&agent.session_id)
                    .ok()
                    .filter(|room| shows_cards(room))
                    .map(|room| room.id().to_string())
            })
            .or_else(|| {
                self.list_session_health_snapshots()
                    .into_iter()
                    .find(|room| shows_cards(room))
                    .map(|room| room.id().to_string())
            })
            .ok_or_else(|| {
                crate::messages::refuse(
                    "messages_no_room_for_approval",
                    "Open or create a Room so the send-preview card can be shown.",
                    false,
                )
            })?;

        let interaction_id = format!(
            "{SMS_APPROVAL_CARD_PREFIX}{}",
            uuid::Uuid::new_v4().simple()
        );
        let mut interaction = crate::session::RuntimeInteraction::for_kernel_operation(
            &interaction_id,
            format!("{SMS_APPROVAL_OPERATION_PREFIX}{interaction_id}"),
            title,
            validated_body.clone(),
            vec![
                crate::session::RuntimeInteractionChoice::new(
                    SMS_APPROVAL_SEND_CHOICE_ID,
                    copy("send", &[]),
                    SMS_APPROVAL_SEND_CHOICE_ID,
                    Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
                ),
                crate::session::RuntimeInteractionChoice::new(
                    SMS_APPROVAL_CANCEL_CHOICE_ID,
                    copy("cancel", &[]),
                    SMS_APPROVAL_CANCEL_CHOICE_ID,
                    Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
                ),
            ],
        );
        if let Some(ref agent) = agent_id {
            interaction = interaction.with_related_agent_id(agent.clone());
        }
        let receiver = self
            .create_kernel_operation_interaction(
                InteractionSurface::named(SMS_APPROVAL_CARD_TYPE),
                &target_session_id,
                owner_user_id,
                interaction,
            )
            .await?;
        let state = self.clone();
        let owner = owner_user_id.to_string();
        let card_id = interaction_id.clone();
        let thread_id = target.thread_id.clone();
        tokio::spawn(async move {
            let choice = receiver
                .await
                .ok()
                .and_then(|resolution| resolution.explicit_choice().map(str::to_owned));
            let outcome = match choice.as_deref() {
                Some(SMS_APPROVAL_SEND_CHOICE_ID) => {
                    let sent = state
                        .messages_service()
                        .send_message(
                            &owner,
                            &target.peer,
                            &validated_body,
                            SmsSenderKind::Agent,
                            agent_id.clone(),
                            Some(target_session_id.clone()),
                        )
                        .await;
                    state.notify_messages_changed();
                    match sent {
                        Ok((message, _))
                            if message.state == crate::local::SmsDeliveryState::Uncertain =>
                        {
                            SmsSendOutcome::Uncertain(message.error_message.unwrap_or_else(|| {
                                crate::messages::UNCERTAIN_SMS_MESSAGE.to_string()
                            }))
                        }
                        Ok(_) => SmsSendOutcome::Sent,
                        Err(error) => {
                            let code =
                                crate::transport::kernel_protocol::map_kernel_error(&error).code;
                            crate::logging::warn_with_fields(
                                "daemon.messages",
                                "approved SMS could not be sent",
                                serde_json::json!({ "error": code }),
                            );
                            SmsSendOutcome::Failed(code)
                        }
                    }
                }
                Some(SMS_APPROVAL_CANCEL_CHOICE_ID) => SmsSendOutcome::Cancelled,
                _ => SmsSendOutcome::Closed,
            };
            if let Some(agent) = agent_id {
                state
                    .tell_agent_sms_send_answered(
                        &target_session_id,
                        &agent,
                        &card_id,
                        &target.thread_id,
                        outcome,
                    )
                    .await;
            }
        });
        Ok(MessagesResult::ApprovalRequested {
            card_id: interaction_id,
            thread_id,
        })
    }

    async fn tell_agent_sms_send_answered(
        &self,
        session_id: &str,
        agent_id: &str,
        card_id: &str,
        thread_id: &str,
        outcome: SmsSendOutcome,
    ) {
        let (status, message) = match &outcome {
            SmsSendOutcome::Sent => (
                "sent",
                format!("The person tapped Send on card {card_id}: your text was sent."),
            ),
            SmsSendOutcome::Uncertain(note) => (
                "uncertain",
                format!("The person tapped Send on card {card_id}. {note}"),
            ),
            SmsSendOutcome::Cancelled => (
                "cancelled",
                format!(
                    "The person tapped Cancel on card {card_id}: your text was not sent. Do not send it again unless they ask."
                ),
            ),
            SmsSendOutcome::Closed => (
                "closed",
                format!("Card {card_id} closed without Send: your text was not sent."),
            ),
            SmsSendOutcome::Failed(code) => (
                "failed",
                format!(
                    "The person tapped Send on card {card_id}, but the modem refused the text ({code}). It shows as failed in the thread, where the person can retry it."
                ),
            ),
        };
        let event = crate::durable_state::agent_lifecycle::occurrence(
            session_id,
            agent_id,
            &format!("sms-send:{card_id}"),
            card_id,
            SMS_SEND_ANSWERED_EVENT,
            serde_json::json!({
                "card_id": card_id,
                "thread_id": thread_id,
                "status": status,
                "message": message,
            }),
        );
        match self.owned.durable_state_store.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::Occur(event),
        ) {
            Ok(_) => {
                if let Err(error) = Box::pin(self.deliver_agent_inbox(session_id, agent_id)).await {
                    crate::logging::warn_with_fields(
                        "daemon.messages",
                        "the agent could not be woken after its send-preview card ended",
                        serde_json::json!({ "error": crate::transport::kernel_protocol::map_kernel_error(&error).code }),
                    );
                }
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.messages",
                    "the agent could not be told how its send-preview card ended",
                    serde_json::json!({ "error": crate::transport::kernel_protocol::map_kernel_error(&error).code }),
                );
            }
        }
    }

    async fn contact_name(&self, number: &str) -> Option<String> {
        self.contacts_for_names().await?.name_of_number(number)
    }

    async fn enrich_threads_with_contacts(&self, threads: &mut [SmsThreadSummary]) {
        if threads.is_empty() {
            return;
        }
        let Some(contacts) = self.contacts_for_names().await else {
            return;
        };
        for thread in threads {
            if let Some(name) = contacts.name_of_number(&thread.peer) {
                thread.contact_name = Some(name);
            }
        }
    }
}

/// How a send-preview card ended, as the agent that asked is told.
enum SmsSendOutcome {
    Sent,
    Uncertain(String),
    Cancelled,
    Closed,
    Failed(String),
}

#[cfg(test)]
mod card_copy_tests {
    use super::*;

    #[test]
    fn sms_send_preview_card_copy_comes_from_the_registry() {
        for key in ["title_new", "title_reply", "send", "cancel"] {
            assert!(
                crate::session::runtime_card_copy(SMS_APPROVAL_CARD_TYPE, key).is_some(),
                "sms_reply_approval copy `{key}`"
            );
        }
        assert_eq!(
            super::super::calls_runtime::card_copy(
                SMS_APPROVAL_CARD_TYPE,
                "title_new",
                &[("recipient", "Ada (+15550001336)")],
            ),
            "Send text to Ada (+15550001336)?"
        );
        assert_eq!(
            super::super::calls_runtime::card_copy(
                SMS_APPROVAL_CARD_TYPE,
                "title_reply",
                &[("recipient", "+15550001336")],
            ),
            "Send reply to +15550001336?"
        );
        assert_eq!(
            super::super::calls_runtime::card_copy(SMS_APPROVAL_CARD_TYPE, "send", &[]),
            "Send"
        );
        assert_eq!(
            super::super::calls_runtime::card_copy(SMS_APPROVAL_CARD_TYPE, "cancel", &[]),
            "Cancel"
        );
    }
}
