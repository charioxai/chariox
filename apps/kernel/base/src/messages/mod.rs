//! Kernel SMS messaging service (row 1039): threads per contact, durable storage in
//! `DurableKernelStateStore`, ModemManager D-Bus backend with post-commit SIM cleanup,
//! and incoming-text rules (`off` / `ask_me` / `auto_reply`).
pub mod normalize;
pub mod paid;
pub mod sms_backend;

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod sms_time_tests;
#[cfg(test)]
mod tests;

use crate::durable_state::{DurableKernelStateStore, StoredSmsRecord};
use crate::error::DaemonError;
use crate::local::{
    MessagesRules, MessagesStatus, SmsAutoReplyMode, SmsContactRule, SmsDeliveryState,
    SmsDirection, SmsMessageRecord, SmsRule, SmsSenderKind, SmsThreadSummary,
    MESSAGES_THREADS_LIMIT_DEFAULT, MESSAGES_THREADS_LIMIT_MAX,
    MESSAGES_THREAD_MESSAGES_LIMIT_DEFAULT, MESSAGES_THREAD_MESSAGES_LIMIT_MAX, SMS_MAX_BODY_CHARS,
    SMS_RULE_INSTRUCTION_MAX_CHARS,
};
use crate::session::unix_epoch_ms;
use normalize::{normalize_e164, normalize_inbound_peer, thread_id_for_peer};
use sms_backend::{ModemSmsItem, ModemSmsSendOutcome, ModemSmsStatus, SmsBackend, SmsSignal};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

pub(crate) const SMS_SEND_UNCERTAIN_CODE: &str = "messages_send_uncertain";
pub(crate) const SMS_SEND_UNCERTAIN_MESSAGE: &str =
    "The network hasn't confirmed the text yet, so check Messages before sending it again.";

pub fn refuse(code: &str, message: impl Into<String>, retryable: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "messages",
        code: code.to_string(),
        message: message.into(),
        retryable,
    }
}

#[derive(Debug, Clone)]
pub struct IncomingSmsEvent {
    pub owner_user_id: String,
    pub thread: SmsThreadSummary,
    pub message: SmsMessageRecord,
    pub matched_rule: SmsRule,
}

/// One text an approved agent sent under a command id. A retry waits here and gets its answer.
pub struct ApprovedSend {
    to: String,
    body: String,
    pub sent: tokio::sync::Mutex<Option<crate::local::MessagesResult>>,
}

const APPROVED_SENDS_KEPT: usize = 256;

pub fn modem_silence() -> DaemonError {
    refuse(
        "messages_modem_timeout",
        "The phone's modem did not answer. Try again in a moment.",
        true,
    )
}

/// The modem's program runs and did not answer in time, so nothing is known.
pub fn modem_was_silent(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::MachineRequest { code, .. } | DaemonError::RelayTransport { code, .. }
            if code == "messages_modem_timeout"
    )
}

/// Whether the modem does texts, as the newest reading of it says.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModemAnswer {
    sms_capable: bool,
    read: u64,
    /// A question since then got no answer. The next answer is news to whoever asked it, also when
    /// it says the same.
    pub silent: bool,
}

pub struct MessagesService {
    backend: Arc<dyn SmsBackend>,
    store: Arc<DurableKernelStateStore>,
    notice_lock: Mutex<()>,
    approved_sends: Mutex<VecDeque<(String, Arc<ApprovedSend>)>>,
    /// The /sudo window each text sent through another kernel left under, by its command.
    forwarded_windows: Mutex<VecDeque<(String, String)>>,
    modem_answer: watch::Sender<ModemAnswer>,
    modem_reads: AtomicU64,
    revision_tx: watch::Sender<u64>,
    incoming_tx: broadcast::Sender<IncomingSmsEvent>,
}

impl MessagesService {
    pub fn new(backend: Arc<dyn SmsBackend>, store: Arc<DurableKernelStateStore>) -> Self {
        let initial_capable = backend.sms_capable_hint();
        let (revision_tx, _) = watch::channel(0u64);
        let (incoming_tx, _) = broadcast::channel(64);
        Self {
            backend,
            store,
            notice_lock: Mutex::new(()),
            approved_sends: Mutex::new(VecDeque::new()),
            forwarded_windows: Mutex::new(VecDeque::new()),
            modem_answer: watch::Sender::new(ModemAnswer {
                sms_capable: initial_capable,
                read: 0,
                silent: false,
            }),
            modem_reads: AtomicU64::new(0),
            revision_tx,
            incoming_tx,
        }
    }

    /// The send a command id stands for (row 1336). Each run of the CLI is a new process, which
    /// the transport's command cache does not match, so a retry would text twice. Kept in memory
    /// only: it holds a number and a text.
    pub fn approved_send(
        &self,
        key: String,
        to: &str,
        body: &str,
    ) -> Result<Arc<ApprovedSend>, DaemonError> {
        let mut sends = self
            .approved_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, send)) = sends.iter().find(|(kept, _)| *kept == key) {
            if send.to != to || send.body != body {
                return Err(refuse(
                    "duplicate_command_conflict",
                    "This command id already sent another text. Use a new command id.",
                    false,
                ));
            }
            return Ok(Arc::clone(send));
        }
        if sends.len() == APPROVED_SENDS_KEPT {
            sends.pop_front();
        }
        let send = Arc::new(ApprovedSend {
            to: to.to_owned(),
            body: body.to_owned(),
            sent: tokio::sync::Mutex::new(None),
        });
        sends.push_back((key, Arc::clone(&send)));
        Ok(send)
    }

    /// Keeps the window a text left this kernel under: its receipt there is read under that window.
    pub fn note_forwarded_window(&self, command: String, window: String) {
        let mut windows = self
            .forwarded_windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        windows.retain(|(kept, _)| *kept != command);
        if windows.len() == APPROVED_SENDS_KEPT {
            windows.pop_front();
        }
        windows.push_back((command, window));
    }

    pub fn forwarded_window(&self, command: &str) -> Option<String> {
        self.forwarded_windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(kept, _)| kept == command)
            .map(|(_, window)| window.clone())
    }

    /// Serialize the unread check and the inbox write, never modem or contact I/O.
    pub fn lock_notices(&self) -> MutexGuard<'_, ()> {
        self.notice_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Last known cellular SMS hardware capability (non-blocking, used to gate agent tool specs).
    pub fn sms_capable_cached(&self) -> bool {
        self.modem_answer.borrow().sms_capable
    }

    pub fn current_revision(&self) -> u64 {
        *self.revision_tx.borrow()
    }

    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.revision_tx.subscribe()
    }

    pub fn subscribe_incoming_events(&self) -> broadcast::Receiver<IncomingSmsEvent> {
        self.incoming_tx.subscribe()
    }

    fn bump_revision(&self) -> u64 {
        let mut next = 0u64;
        self.revision_tx.send_modify(|rev| {
            *rev = rev.saturating_add(1);
            next = *rev;
        });
        next
    }

    /// Moves each time a reading of the modem says another thing than the one before, when the modem
    /// stops answering, and when it answers again.
    pub fn modem_answers(&self) -> watch::Receiver<ModemAnswer> {
        self.modem_answer.subscribe()
    }

    /// Also after a newer answer: whoever asked this one did not hear that.
    pub fn modem_did_not_answer(&self) {
        self.modem_answer
            .send_if_modified(|answer| !std::mem::replace(&mut answer.silent, true));
    }

    /// Whether the modem is silent and its follower runs, which asks it again after a pause.
    pub fn modem_is_asked_again(&self) -> bool {
        self.modem_answer.receiver_count() > 0 && self.modem_answer.borrow().silent
    }

    /// Asks the modem. Whoever asks, a changed answer is a change for every client and agent.
    pub async fn read_modem(&self) -> Result<ModemSmsStatus, DaemonError> {
        let read = self.modem_reads.fetch_add(1, Ordering::Relaxed) + 1;
        let modem = match self.backend.status().await {
            Ok(modem) => modem,
            Err(error) => {
                if modem_was_silent(&error) {
                    self.modem_did_not_answer();
                }
                return Err(error);
            }
        };
        let mut changed = false;
        self.modem_answer.send_if_modified(|answer| {
            // A slow reading that began before the newest one says nothing about now.
            if read < answer.read {
                return false;
            }
            answer.read = read;
            changed =
                std::mem::replace(&mut answer.sms_capable, modem.sms_capable) != modem.sms_capable;
            std::mem::replace(&mut answer.silent, false) || changed
        });
        if changed {
            self.bump_revision();
            crate::boundary_stores::mcp_catalog_changed();
        }
        Ok(modem)
    }

    pub async fn status(&self, owner_user_id: &str) -> Result<MessagesStatus, DaemonError> {
        let modem = self.read_modem().await?;
        let unread_count = self.store.sms_unread_count(owner_user_id)?;
        let rules = self.store.sms_rules(owner_user_id)?;
        Ok(MessagesStatus {
            sms_capable: modem.sms_capable,
            modem_name: modem.modem_name,
            unread_count,
            threads_revision: self.current_revision(),
            rules,
        })
    }

    pub fn list_threads(
        &self,
        owner_user_id: &str,
        limit: Option<u32>,
        before_ms: Option<u64>,
    ) -> Result<(Vec<SmsThreadSummary>, u32), DaemonError> {
        let clamped = limit
            .unwrap_or(MESSAGES_THREADS_LIMIT_DEFAULT)
            .clamp(1, MESSAGES_THREADS_LIMIT_MAX);
        let threads = self
            .store
            .list_sms_threads(owner_user_id, clamped, before_ms)?;
        let unread_count = self.store.sms_unread_count(owner_user_id)?;
        Ok((threads, unread_count))
    }

    pub fn get_thread(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        limit: Option<u32>,
        before_seq: Option<u64>,
    ) -> Result<(SmsThreadSummary, Vec<SmsMessageRecord>), DaemonError> {
        let thread = self
            .store
            .find_sms_thread(owner_user_id, thread_id)?
            .ok_or_else(|| {
                refuse(
                    "messages_thread_not_found",
                    "That message thread was not found.",
                    false,
                )
            })?;
        let clamped = limit
            .unwrap_or(MESSAGES_THREAD_MESSAGES_LIMIT_DEFAULT)
            .clamp(1, MESSAGES_THREAD_MESSAGES_LIMIT_MAX);
        let messages =
            self.store
                .list_sms_thread_messages(owner_user_id, thread_id, clamped, before_seq)?;
        Ok((thread, messages))
    }

    pub fn get_rules(&self, owner_user_id: &str) -> Result<MessagesRules, DaemonError> {
        self.store.sms_rules(owner_user_id)
    }

    pub fn set_rules(
        &self,
        owner_user_id: &str,
        rules: MessagesRules,
    ) -> Result<MessagesRules, DaemonError> {
        let validated = validate_rules(rules)?;
        let saved = self
            .store
            .set_sms_rules(owner_user_id, validated, unix_epoch_ms())?;
        self.bump_revision();
        Ok(saved)
    }

    pub fn mark_read(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        up_to_seq: Option<u64>,
    ) -> Result<u32, DaemonError> {
        let unread = self.store.mark_sms_thread_read(
            owner_user_id,
            thread_id,
            up_to_seq,
            unix_epoch_ms(),
        )?;
        self.bump_revision();
        Ok(unread)
    }

    pub fn delete_message(
        &self,
        owner_user_id: &str,
        message_id: &str,
    ) -> Result<u32, DaemonError> {
        let unread = self.store.delete_sms_message(owner_user_id, message_id)?;
        self.bump_revision();
        Ok(unread)
    }

    pub fn delete_thread(&self, owner_user_id: &str, thread_id: &str) -> Result<u32, DaemonError> {
        let unread = self.store.delete_sms_thread(owner_user_id, thread_id)?;
        self.bump_revision();
        Ok(unread)
    }

    /// Resolves `to` (either an E.164 phone number or an existing `thread_id`), sends via the
    /// cellular modem, records the durable sent or failed message, and updates the feed revision.
    pub async fn send_message(
        &self,
        owner_user_id: &str,
        to: &str,
        body: &str,
        sent_by: SmsSenderKind,
        agent_id: Option<String>,
        session_id: Option<String>,
    ) -> Result<(SmsMessageRecord, SmsThreadSummary), DaemonError> {
        let body = validate_body(body)?;
        let OutboundTarget {
            peer, thread_id, ..
        } = self.outbound_target(owner_user_id, to)?;
        let now_ms = unix_epoch_ms();
        let message_id = format!("sms-{}", Uuid::new_v4().simple());

        match self.backend.send_sms(&peer, &body).await {
            Ok(ModemSmsSendOutcome::Sent { modem_sms_path }) => {
                let message = self.store.record_sms_message(StoredSmsRecord {
                    message_id,
                    thread_id: thread_id.clone(),
                    owner_user_id: owner_user_id.to_string(),
                    peer,
                    can_reply: true,
                    direction: SmsDirection::Outbound,
                    state: SmsDeliveryState::Sent,
                    body,
                    timestamp_ms: now_ms,
                    read_at_ms: Some(now_ms),
                    sent_by,
                    agent_id,
                    session_id,
                    modem_sms_path: Some(modem_sms_path),
                    error_code: None,
                    error_message: None,
                })?;
                self.bump_revision();
                let thread = self
                    .store
                    .find_sms_thread(owner_user_id, &thread_id)?
                    .ok_or_else(|| {
                        refuse(
                            "messages_state_error",
                            "Failed to read message thread after sending.",
                            false,
                        )
                    })?;
                Ok((message, thread))
            }
            Ok(ModemSmsSendOutcome::Uncertain { modem_sms_path }) => {
                self.store.record_sms_message(StoredSmsRecord {
                    message_id,
                    thread_id: thread_id.clone(),
                    owner_user_id: owner_user_id.to_string(),
                    peer,
                    can_reply: true,
                    direction: SmsDirection::Outbound,
                    state: SmsDeliveryState::Sending,
                    body,
                    timestamp_ms: now_ms,
                    read_at_ms: Some(now_ms),
                    sent_by,
                    agent_id,
                    session_id,
                    modem_sms_path: Some(modem_sms_path),
                    error_code: Some(SMS_SEND_UNCERTAIN_CODE.to_string()),
                    error_message: Some(SMS_SEND_UNCERTAIN_MESSAGE.to_string()),
                })?;
                self.bump_revision();
                Err(refuse(
                    SMS_SEND_UNCERTAIN_CODE,
                    SMS_SEND_UNCERTAIN_MESSAGE,
                    false,
                ))
            }
            Err(error) => {
                let (code, msg) = match &error {
                    DaemonError::RelayTransport { code, message, .. } => {
                        (code.clone(), message.clone())
                    }
                    _ => (
                        "messages_send_failed".to_string(),
                        "The message could not be sent.".to_string(),
                    ),
                };
                self.store.record_sms_message(StoredSmsRecord {
                    message_id,
                    thread_id: thread_id.clone(),
                    owner_user_id: owner_user_id.to_string(),
                    peer,
                    can_reply: true,
                    direction: SmsDirection::Outbound,
                    state: SmsDeliveryState::Failed,
                    body,
                    timestamp_ms: now_ms,
                    read_at_ms: Some(now_ms),
                    sent_by,
                    agent_id,
                    session_id,
                    modem_sms_path: None,
                    error_code: Some(code),
                    error_message: Some(msg),
                })?;
                self.bump_revision();
                Err(error)
            }
        }
    }

    /// Commits an inbound SMS to `DurableKernelStateStore` FIRST and deletes the consumed SIM
    /// slot from ModemManager ONLY AFTER the durable commit succeeds.
    pub async fn ingest_modem_sms(
        &self,
        owner_user_id: &str,
        item: ModemSmsItem,
    ) -> Result<Option<IncomingSmsEvent>, DaemonError> {
        if !item.received {
            return Ok(None);
        }
        let (peer, can_reply) = normalize_inbound_peer(&item.number)
            .map_err(|reason| refuse("messages_invalid_sender", reason, false))?;
        let thread_id = thread_id_for_peer(owner_user_id, &peer);
        // ModemManager numbers its texts anew at each start: a path alone says nothing about a text.
        if self.store.has_received_sms(
            owner_user_id,
            &thread_id,
            item.timestamp_ms,
            &item.text,
            &item.dbus_path,
        )? {
            let _ = self.backend.delete_sms(&item.dbus_path).await;
            return Ok(None);
        }
        let message_id = format!("sms-{}", Uuid::new_v4().simple());

        // Step 1: Durable SQLite commit FIRST.
        let message = self.store.record_sms_message(StoredSmsRecord {
            message_id,
            thread_id: thread_id.clone(),
            owner_user_id: owner_user_id.to_string(),
            peer: peer.clone(),
            can_reply,
            direction: SmsDirection::Inbound,
            state: SmsDeliveryState::Received,
            body: item.text,
            timestamp_ms: item.timestamp_ms,
            read_at_ms: None,
            sent_by: SmsSenderKind::Peer,
            agent_id: None,
            session_id: None,
            modem_sms_path: Some(item.dbus_path.clone()),
            error_code: None,
            error_message: None,
        })?;

        // Step 2: Delete from modem SIM slot ONLY AFTER durable commit succeeded.
        let _ = self.backend.delete_sms(&item.dbus_path).await;

        let thread = self
            .store
            .find_sms_thread(owner_user_id, &thread_id)?
            .ok_or_else(|| {
                refuse(
                    "messages_state_error",
                    "Failed to read message thread after ingesting SMS.",
                    false,
                )
            })?;
        let rules = self.store.sms_rules(owner_user_id)?;
        let matched_rule = if can_reply {
            resolve_rule_for_peer(&rules, &peer)
        } else {
            SmsRule {
                mode: SmsAutoReplyMode::Off,
                instruction: String::new(),
            }
        };
        self.bump_revision();
        let event = IncomingSmsEvent {
            owner_user_id: owner_user_id.to_string(),
            thread,
            message,
            matched_rule,
        };
        let _ = self.incoming_tx.send(event.clone());
        Ok(Some(event))
    }

    /// Reconciles any buffered SMS on the modem once, returning every newly ingested event.
    pub async fn sync_modem_once(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<IncomingSmsEvent>, DaemonError> {
        let items = self.backend.list_received().await?;
        let mut events = Vec::new();
        for item in items {
            match self.ingest_modem_sms(owner_user_id, item).await {
                Ok(Some(event)) => events.push(event),
                Ok(None) => {}
                Err(error) => {
                    let code = crate::transport::kernel_protocol::map_kernel_error(&error).code;
                    crate::logging::warn_with_fields(
                        "daemon.messages",
                        "SMS left on modem for retry during reconciliation",
                        serde_json::json!({ "error": code }),
                    );
                }
            }
        }
        Ok(events)
    }

    pub async fn subscribe_modem(
        &self,
    ) -> Result<Option<tokio::sync::mpsc::Receiver<SmsSignal>>, DaemonError> {
        self.backend.subscribe().await
    }

    /// Resolves `to`, either an E.164 phone number or an existing `thread_id`, to the peer and
    /// thread a text to it goes to.
    pub fn outbound_target(
        &self,
        owner_user_id: &str,
        to: &str,
    ) -> Result<OutboundTarget, DaemonError> {
        let trimmed = to.trim();
        if trimmed.is_empty() {
            return Err(refuse(
                "messages_invalid_recipient",
                "Enter a recipient phone number.",
                false,
            ));
        }
        if let Some(thread) = self.store.find_sms_thread(owner_user_id, trimmed)? {
            if !thread.can_reply {
                return Err(refuse(
                    "messages_thread_read_only",
                    "This sender cannot receive replies.",
                    false,
                ));
            }
            return Ok(OutboundTarget {
                peer: thread.peer,
                thread_id: thread.thread_id,
                existing_thread: true,
            });
        }
        let peer = normalize_e164(trimmed)
            .map_err(|reason| refuse("messages_invalid_recipient", reason, false))?;
        let thread_id = thread_id_for_peer(owner_user_id, &peer);
        let existing_thread = self
            .store
            .find_sms_thread(owner_user_id, &thread_id)?
            .is_some();
        Ok(OutboundTarget {
            peer,
            thread_id,
            existing_thread,
        })
    }

    /// Standing send: the person let agents text this contact without confirming each text. A
    /// contact rule decides for its peer; the default `auto_reply` covers replies in threads that
    /// exist, never a first text to a new number.
    pub fn standing_send(
        &self,
        owner_user_id: &str,
        target: &OutboundTarget,
    ) -> Result<StandingSend, DaemonError> {
        let rules = self.store.sms_rules(owner_user_id)?;
        let auto_reply = |mode, standing| match mode {
            SmsAutoReplyMode::AutoReply => standing,
            _ => StandingSend::No,
        };
        Ok(
            match rules.contact_rules.iter().find(|r| r.peer == target.peer) {
                Some(contact) => auto_reply(contact.mode, StandingSend::ThisContact),
                None if target.existing_thread => {
                    auto_reply(rules.default_rule.mode, StandingSend::Everyone)
                }
                None => StandingSend::No,
            },
        )
    }
}

/// Whose texts the person lets agents answer without confirming each one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StandingSend {
    #[default]
    No,
    /// Everyone who wrote, by the default rule: the person did not choose this number.
    Everyone,
    /// A rule for this contact.
    ThisContact,
}

#[derive(Clone, PartialEq, Eq)]
pub struct OutboundTarget {
    pub peer: String,
    pub thread_id: String,
    pub existing_thread: bool,
}

impl std::fmt::Debug for OutboundTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutboundTarget")
            .field("peer", &"<redacted>")
            .field("thread_id", &self.thread_id)
            .field("existing_thread", &self.existing_thread)
            .finish()
    }
}

/// What `next` newly lets agents text without the person's confirmation that `current` did not:
/// each contact's number (including removing a per-contact opt-out under an `auto_reply` default
/// rule), or "every existing thread" for the default rule. Only the person grants it.
pub fn new_standing_sends(current: &MessagesRules, next: &MessagesRules) -> Vec<String> {
    let auto = |mode: SmsAutoReplyMode| mode == SmsAutoReplyMode::AutoReply;
    let mut granted: Vec<String> = next
        .contact_rules
        .iter()
        .filter(|rule| {
            auto(rule.mode)
                && !current
                    .contact_rules
                    .iter()
                    .any(|old| old.peer == rule.peer && auto(old.mode))
        })
        .map(|rule| rule.peer.clone())
        .collect();
    if auto(next.default_rule.mode) {
        for old in &current.contact_rules {
            if !auto(old.mode) && !next.contact_rules.iter().any(|rule| rule.peer == old.peer) {
                granted.push(old.peer.clone());
            }
        }
        if !auto(current.default_rule.mode) {
            granted.push("every existing thread".to_string());
        }
    }
    granted
}

pub fn validate_body(body: &str) -> Result<String, DaemonError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(refuse(
            "messages_empty_body",
            "Write a message before sending.",
            false,
        ));
    }
    if trimmed.chars().count() > SMS_MAX_BODY_CHARS {
        return Err(refuse(
            "messages_body_too_long",
            format!("Messages can be at most {SMS_MAX_BODY_CHARS} characters."),
            false,
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_rules(mut rules: MessagesRules) -> Result<MessagesRules, DaemonError> {
    rules.default_rule.instruction = validate_instruction(&rules.default_rule.instruction)?;
    let mut dedup = BTreeMap::<String, SmsContactRule>::new();
    for rule in rules.contact_rules {
        let peer = normalize_e164(&rule.peer)
            .map_err(|reason| refuse("messages_invalid_rule_peer", reason, false))?;
        let instruction = validate_instruction(&rule.instruction)?;
        dedup.insert(
            peer.clone(),
            SmsContactRule {
                peer,
                mode: rule.mode,
                instruction,
            },
        );
    }
    rules.contact_rules = dedup.into_values().collect();
    let needs_agent = rules.default_rule.mode != SmsAutoReplyMode::Off
        || rules
            .contact_rules
            .iter()
            .any(|rule| rule.mode != SmsAutoReplyMode::Off);
    if needs_agent
        && rules.default_agent.as_ref().is_none_or(|agent| {
            agent.agent_id.trim().is_empty() || agent.session_id.trim().is_empty()
        })
    {
        return Err(refuse(
            "messages_agent_required",
            "Choose an agent for incoming texts before enabling replies.",
            false,
        ));
    }
    Ok(rules)
}

fn validate_instruction(raw: &str) -> Result<String, DaemonError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > SMS_RULE_INSTRUCTION_MAX_CHARS {
        return Err(refuse(
            "messages_instruction_too_long",
            format!(
                "Rule instructions can be at most {SMS_RULE_INSTRUCTION_MAX_CHARS} characters."
            ),
            false,
        ));
    }
    Ok(trimmed.to_string())
}

pub fn resolve_rule_for_peer(rules: &MessagesRules, peer: &str) -> SmsRule {
    if let Some(contact) = rules.contact_rules.iter().find(|r| r.peer == peer) {
        return SmsRule {
            mode: contact.mode,
            instruction: contact.instruction.clone(),
        };
    }
    rules.default_rule.clone()
}
