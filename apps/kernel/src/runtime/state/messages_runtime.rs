//! Runtime wiring for cellular SMS Messages (row 1039): request handling, memory-only contact
//! name enrichment via `Device.Contacts` (o#2105), `PersonInbox` notification sync, and
//! `sms_reply_approval` (`ask_me` incoming-rule) card settlement.
use super::*;
use crate::local::{
    ContactsCommand, DeviceCommand, DeviceResult, MessagesCommand, MessagesResult, SmsSenderKind,
    SmsThreadSummary, CONTACTS_LIST_LIMIT_MAX,
};
#[cfg(test)]
use crate::messages::sms_backend::SmsBackend;
use crate::messages::{IncomingSmsEvent, MessagesService};
use std::collections::BTreeMap;

pub(super) const SMS_ASK_PROMPT_PREFIX: &str = "sms-ask-";
pub(crate) const SMS_APPROVAL_SEND_CHOICE_ID: &str = "send";
pub(crate) const SMS_APPROVAL_CANCEL_CHOICE_ID: &str = "cancel";

impl KernelRuntimeState {
    pub(crate) fn messages_service(&self) -> Arc<MessagesService> {
        self.owned
            .messages
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn messages_changes(&self) -> Arc<RuntimeChangeSignal> {
        Arc::clone(&self.owned.messages_changes)
    }

    fn notify_messages_changed(&self) {
        self.owned.messages_changes.record_change();
    }

    #[cfg(test)]
    pub(crate) fn set_messages_backend(&self, backend: Arc<dyn SmsBackend>) {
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

    /// Runs for as long as the kernel does on a cellular machine with ModemManager SMS support,
    /// and returns immediately on machines without one (zero polling).
    pub(crate) async fn run_messages_watcher(&self) {
        let service = self.messages_service();
        let Ok(maybe_rx) = service.subscribe_modem_incoming().await else {
            return;
        };
        let owner = self.kernel_owner_user_id();
        if let Ok(events) = service.sync_modem_once(&owner).await {
            for event in events {
                self.handle_incoming_sms_event(event).await;
            }
        }
        let Some(mut rx) = maybe_rx else {
            return;
        };
        while let Some(item) = rx.recv().await {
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
    }

    pub(crate) async fn messages_for_caller(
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
        self.messages_agent_request(&session, &agent, command).await
    }

    pub(super) async fn messages_agent_request(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        command: MessagesCommand,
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
        // Parity belongs to the phone owner's own agents; guests in a shared Room cannot read or
        // send the owner's cellular SMS.
        let guest = self.notification_guest(session.owner_user_id(), agent.owner_user_id());
        if guest {
            return Err(crate::messages::refuse(
                "messages_owner_only",
                "Only the phone owner's agents can access cellular SMS messages.",
                false,
            ));
        }

        if matches!(command, MessagesCommand::Send { .. }) {
            let needs_approval = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(session, agent.id())
                .is_some_and(|prompt| prompt.id().starts_with(SMS_ASK_PROMPT_PREFIX));
            if needs_approval {
                return Err(crate::messages::refuse(
                    "messages_approval_required",
                    "Use chariox.messages.propose_reply so the person can approve this reply.",
                    false,
                ));
            }
        }
        self.messages_request(
            session.owner_user_id(),
            command,
            SmsSenderKind::Agent,
            Some(agent.id().to_string()),
            Some(session.id().to_string()),
        )
        .await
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
                let before = service.current_revision();
                let result = service
                    .send_message(owner_user_id, &to, &body, sent_by, agent_id, session_id)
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
                let unread_count = service.mark_read(owner_user_id, &thread_id, up_to_seq)?;
                let _ = self.clear_thread_sms_notice(owner_user_id, &thread_id);
                self.notify_messages_changed();
                Ok(MessagesResult::MarkedRead {
                    thread_id,
                    unread_count,
                })
            }
            MessagesCommand::DeleteMessage { message_id } => {
                let unread_count = service.delete_message(owner_user_id, &message_id)?;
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
            MessagesCommand::ProposeAgentReply { thread_id, body } => {
                let card_id = self
                    .propose_sms_reply_approval(
                        owner_user_id,
                        &thread_id,
                        &body,
                        agent_id,
                        session_id,
                    )
                    .await?;
                Ok(MessagesResult::ApprovalRequested { card_id, thread_id })
            }
        }
    }

    pub(crate) async fn handle_incoming_sms_event(&self, event: IncomingSmsEvent) {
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
                &thread.last_message_preview,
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

    async fn propose_sms_reply_approval(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        body: &str,
        agent_id: Option<String>,
        session_id: Option<String>,
    ) -> Result<String, DaemonError> {
        let validated_body = crate::messages::validate_body(body)?;
        let service = self.messages_service();
        let (mut thread, _) = service.get_thread(owner_user_id, thread_id, Some(1), None)?;
        if !thread.can_reply {
            return Err(crate::messages::refuse(
                "messages_thread_read_only",
                "This sender cannot receive replies.",
                false,
            ));
        }
        self.enrich_threads_with_contacts(std::slice::from_mut(&mut thread))
            .await;
        let recipient = thread
            .contact_name
            .clone()
            .unwrap_or_else(|| thread.peer.clone());

        let target_session_id = session_id
            .clone()
            .or_else(|| {
                service
                    .get_rules(owner_user_id)
                    .ok()
                    .and_then(|r| r.default_agent.map(|a| a.session_id))
            })
            .or_else(|| {
                self.list_session_health_snapshots()
                    .into_iter()
                    .find(|s| self.acts_for_room_owner(s, owner_user_id))
                    .map(|s| s.id().to_string())
            })
            .ok_or_else(|| {
                crate::messages::refuse(
                    "messages_no_room_for_approval",
                    "Open or create a Room so the reply approval card can be shown.",
                    false,
                )
            })?;

        let interaction_id = format!("sms-reply-{}", uuid::Uuid::new_v4().simple());
        let mut interaction = crate::session::RuntimeInteraction::for_kernel_operation(
            &interaction_id,
            format!("sms-reply:{interaction_id}"),
            format!("Send reply to {recipient}?"),
            validated_body.clone(),
            vec![
                crate::session::RuntimeInteractionChoice::new(
                    SMS_APPROVAL_SEND_CHOICE_ID,
                    "Send",
                    SMS_APPROVAL_SEND_CHOICE_ID,
                    Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
                ),
                crate::session::RuntimeInteractionChoice::new(
                    SMS_APPROVAL_CANCEL_CHOICE_ID,
                    "Cancel",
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
                InteractionSurface::named("sms_reply_approval"),
                &target_session_id,
                owner_user_id,
                interaction,
            )
            .await?;
        let state = self.clone();
        let owner = owner_user_id.to_string();
        let tid = thread_id.to_string();
        tokio::spawn(async move {
            let Ok(resolution) = receiver.await else {
                return;
            };
            if resolution.explicit_choice() == Some(SMS_APPROVAL_SEND_CHOICE_ID) {
                if let Err(error) = state
                    .messages_service()
                    .send_message(
                        &owner,
                        &tid,
                        &validated_body,
                        SmsSenderKind::Agent,
                        agent_id,
                        Some(target_session_id),
                    )
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.messages",
                        "approved SMS could not be sent",
                        serde_json::json!({ "error": crate::transport::kernel_protocol::map_kernel_error(&error).code }),
                    );
                }
                state.notify_messages_changed();
            }
        });
        Ok(interaction_id)
    }

    async fn enrich_threads_with_contacts(&self, threads: &mut [SmsThreadSummary]) {
        if threads.is_empty() {
            return;
        }
        let Ok(DeviceResult::Contacts {
            contacts: crate::local::ContactsResult::List { contacts, .. },
        }) = self
            .device_request(DeviceCommand::Contacts(ContactsCommand::List {
                query: None,
                limit: Some(CONTACTS_LIST_LIMIT_MAX),
                offset: None,
            }))
            .await
        else {
            return;
        };
        let mut by_number = BTreeMap::<String, String>::new();
        for contact in contacts {
            for phone in contact.phones {
                if let Ok(norm) = crate::messages::normalize::normalize_e164(&phone.number) {
                    by_number
                        .entry(norm)
                        .or_insert_with(|| contact.name.clone());
                }
            }
        }
        for thread in threads {
            if let Some(name) = by_number.get(&thread.peer) {
                thread.contact_name = Some(name.clone());
            }
        }
    }
}
