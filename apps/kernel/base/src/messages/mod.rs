// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Kernel SMS messaging service (row 1039): threads per contact, durable storage in
//! `DurableKernelStateStore`, ModemManager D-Bus backend with post-commit SIM cleanup,
//! and incoming-text rules (`off` / `ask_me` / `auto_reply`).
pub mod normalize;
pub mod paid;
pub mod sms_backend;

#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod sms_delivery_tests;
#[cfg(all(test, target_os = "linux", not(chariox_device_unsupported)))]
mod sms_time_tests;
#[cfg(test)]
mod tests;

use crate::durable_state::{DurableKernelStateStore, PendingOutboundSms, StoredSmsRecord};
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
use sms_backend::{
    LateSmsOutcome, ModemOutboundSms, ModemOutboundSmsState, ModemSmsItem, ModemSmsStatus,
    OnSmsHandover, SmsBackend, SmsSendHandover, SmsSignal,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

pub const UNCERTAIN_SMS_CODE: &str = "messages_send_uncertain";
pub const UNCERTAIN_SMS_MESSAGE: &str = "Not confirmed yet. It may still arrive.";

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
    in_flight_sends: Arc<Mutex<BTreeSet<String>>>,
    approved_sends: Mutex<VecDeque<(String, Arc<ApprovedSend>)>>,
    /// The /sudo window each text sent through another kernel left under, by its command.
    forwarded_windows: Mutex<VecDeque<(String, String)>>,
    modem_answer: watch::Sender<ModemAnswer>,
    modem_reads: AtomicU64,
    revision_tx: watch::Sender<u64>,
    incoming_tx: broadcast::Sender<IncomingSmsEvent>,
}

struct InFlightSendGuard {
    in_flight: Arc<Mutex<BTreeSet<String>>>,
    message_id: String,
}

impl Drop for InFlightSendGuard {
    fn drop(&mut self) {
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.message_id);
    }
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
            in_flight_sends: Arc::new(Mutex::new(BTreeSet::new())),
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

    /// Whether an outbound SMS handover is currently waiting on the modem.
    pub fn has_active_sms_send(&self) -> bool {
        !self
            .in_flight_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn is_in_flight(&self, message_id: &str) -> bool {
        self.in_flight_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(message_id)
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
    /// cellular modem, records the durable sent, uncertain, or failed message, and updates the
    /// feed revision.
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

        self.in_flight_sends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(message_id.clone());
        let in_flight_guard = InFlightSendGuard {
            in_flight: Arc::clone(&self.in_flight_sends),
            message_id: message_id.clone(),
        };

        let handed_over = Arc::new(AtomicBool::new(false));
        let handover_cb: OnSmsHandover = {
            let store = Arc::clone(&self.store);
            let revision_tx = self.revision_tx.clone();
            let handed_over = Arc::clone(&handed_over);
            let message_id = message_id.clone();
            let thread_id = thread_id.clone();
            let owner = owner_user_id.to_string();
            let peer = peer.clone();
            let body = body.clone();
            let agent_id = agent_id.clone();
            let session_id = session_id.clone();
            Box::new(move |modem_sms_path: String| {
                // Persist `Sending` with `modem_sms_path` before `Sms.Send()` starts so even a
                // crash mid-send can look the message up on the modem after restart.
                if store
                    .record_sms_message(StoredSmsRecord {
                        message_id,
                        thread_id,
                        owner_user_id: owner,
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
                        error_code: None,
                        error_message: None,
                    })
                    .is_ok()
                {
                    handed_over.store(true, Ordering::Release);
                    bump_revision_tx(&revision_tx);
                }
            })
        };

        let send_outcome = self.backend.send_sms(&peer, &body, Some(handover_cb)).await;
        drop(in_flight_guard);

        match send_outcome {
            Ok(SmsSendHandover::Sent { modem_sms_path }) => {
                let mut message = if handed_over.load(Ordering::Acquire) {
                    let updated = self.store.update_sms_delivery(
                        owner_user_id,
                        &message_id,
                        SmsDeliveryState::Sent,
                        Some(modem_sms_path),
                        None,
                        None,
                    )?;
                    match updated {
                        Some(msg) => msg,
                        None => self
                            .store
                            .get_sms_message(owner_user_id, &message_id)?
                            .ok_or_else(|| {
                                refuse(
                                    "messages_state_error",
                                    "Failed to read message after sending.",
                                    false,
                                )
                            })?,
                    }
                } else {
                    self.store.record_sms_message(StoredSmsRecord {
                        message_id: message_id.clone(),
                        thread_id: thread_id.clone(),
                        owner_user_id: owner_user_id.to_string(),
                        peer,
                        can_reply: true,
                        direction: SmsDirection::Outbound,
                        state: SmsDeliveryState::Sent,
                        body: body.clone(),
                        timestamp_ms: now_ms,
                        read_at_ms: Some(now_ms),
                        sent_by,
                        agent_id,
                        session_id,
                        modem_sms_path: Some(modem_sms_path),
                        error_code: None,
                        error_message: None,
                    })?
                };
                message.body = body;
                message.text_locked = None;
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
            Ok(SmsSendHandover::Uncertain {
                modem_sms_path,
                follow_up,
            }) => {
                let mut message = if handed_over.load(Ordering::Acquire) {
                    let updated = self.store.update_sms_delivery(
                        owner_user_id,
                        &message_id,
                        SmsDeliveryState::Uncertain,
                        modem_sms_path.clone(),
                        Some(UNCERTAIN_SMS_CODE.to_string()),
                        Some(UNCERTAIN_SMS_MESSAGE.to_string()),
                    )?;
                    match updated {
                        Some(msg) => msg,
                        None => self
                            .store
                            .get_sms_message(owner_user_id, &message_id)?
                            .ok_or_else(|| {
                                refuse(
                                    "messages_state_error",
                                    "Failed to read message after handover.",
                                    false,
                                )
                            })?,
                    }
                } else {
                    self.store.record_sms_message(StoredSmsRecord {
                        message_id: message_id.clone(),
                        thread_id: thread_id.clone(),
                        owner_user_id: owner_user_id.to_string(),
                        peer,
                        can_reply: true,
                        direction: SmsDirection::Outbound,
                        state: SmsDeliveryState::Uncertain,
                        body: body.clone(),
                        timestamp_ms: now_ms,
                        read_at_ms: Some(now_ms),
                        sent_by,
                        agent_id,
                        session_id,
                        modem_sms_path: modem_sms_path.clone(),
                        error_code: Some(UNCERTAIN_SMS_CODE.to_string()),
                        error_message: Some(UNCERTAIN_SMS_MESSAGE.to_string()),
                    })?
                };
                message.body = body;
                message.text_locked = None;
                self.bump_revision();

                if let Some(rx) = follow_up {
                    let store = Arc::clone(&self.store);
                    let backend = Arc::clone(&self.backend);
                    let revision_tx = self.revision_tx.clone();
                    let owner = owner_user_id.to_string();
                    let tracked_id = message_id.clone();
                    tokio::spawn(async move {
                        let Ok(outcome) = rx.await else {
                            return;
                        };
                        match outcome {
                            LateSmsOutcome::Sent => {
                                let _ = settle_outbound_delivery(
                                    &store,
                                    &backend,
                                    &revision_tx,
                                    &owner,
                                    &tracked_id,
                                    SmsDeliveryState::Sent,
                                    modem_sms_path.as_deref(),
                                    None,
                                    None,
                                )
                                .await;
                            }
                            LateSmsOutcome::Failed { code, message } => {
                                let _ = settle_outbound_delivery(
                                    &store,
                                    &backend,
                                    &revision_tx,
                                    &owner,
                                    &tracked_id,
                                    SmsDeliveryState::Failed,
                                    modem_sms_path.as_deref(),
                                    Some(code),
                                    Some(message),
                                )
                                .await;
                            }
                            LateSmsOutcome::StillUncertain => {}
                        }
                    });
                }

                let thread = self
                    .store
                    .find_sms_thread(owner_user_id, &thread_id)?
                    .ok_or_else(|| {
                        refuse(
                            "messages_state_error",
                            "Failed to read message thread after handover.",
                            false,
                        )
                    })?;
                Ok((message, thread))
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
                if handed_over.load(Ordering::Acquire) {
                    let _ = self.store.update_sms_delivery(
                        owner_user_id,
                        &message_id,
                        SmsDeliveryState::Failed,
                        None,
                        Some(code),
                        Some(msg),
                    )?;
                } else {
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
                }
                self.bump_revision();
                Err(error)
            }
        }
    }

    /// Applies an outbound SMS state signal reported by ModemManager (`PropertiesChanged`).
    /// Returns `Ok(true)` when a durable unconfirmed message transitioned to a new state.
    pub async fn apply_outbound_modem_state(
        &self,
        owner_user_id: &str,
        item: ModemOutboundSms,
    ) -> Result<bool, DaemonError> {
        let pending = self.store.list_unconfirmed_outbound_sms(owner_user_id)?;
        let Some(matched) = pending.into_iter().rev().find(|entry| {
            entry.modem_sms_path.as_deref() == Some(item.dbus_path.as_str())
                && matches_outbound_record(entry, &item)
        }) else {
            return Ok(false);
        };
        match item.state {
            ModemOutboundSmsState::Sent => {
                settle_outbound_delivery(
                    &self.store,
                    &self.backend,
                    &self.revision_tx,
                    owner_user_id,
                    &matched.message.message_id,
                    SmsDeliveryState::Sent,
                    Some(&item.dbus_path),
                    None,
                    None,
                )
                .await
            }
            ModemOutboundSmsState::NotSent => {
                // Only settle as Failed from a state signal once the initial send handover has
                // returned; while still in-flight, `Sms.Send()` owns its direct refusal.
                if self.is_in_flight(&matched.message.message_id) {
                    return Ok(false);
                }
                settle_outbound_delivery(
                    &self.store,
                    &self.backend,
                    &self.revision_tx,
                    owner_user_id,
                    &matched.message.message_id,
                    SmsDeliveryState::Failed,
                    Some(&item.dbus_path),
                    Some("messages_send_failed".to_string()),
                    Some("The cellular network rejected or could not send the SMS.".to_string()),
                )
                .await
            }
            ModemOutboundSmsState::Sending => Ok(false),
        }
    }

    /// Looks up every unconfirmed outbound SMS (`sending` / `uncertain`) on the modem after a
    /// kernel start or modem restart/state change. If the object is gone from the modem (or reused
    /// by another text), the message stays `Uncertain` and is never resent by itself.
    pub async fn reconcile_unconfirmed_outbound(
        &self,
        owner_user_id: &str,
    ) -> Result<usize, DaemonError> {
        let pending = self.store.list_unconfirmed_outbound_sms(owner_user_id)?;
        let mut updated = 0usize;
        for entry in pending {
            if self.is_in_flight(&entry.message.message_id) {
                continue;
            }
            let modem_state = match entry.modem_sms_path.as_deref() {
                Some(path) => self
                    .backend
                    .inspect_outbound_sms(path)
                    .await?
                    .filter(|item| matches_outbound_record(&entry, item)),
                None => None,
            };
            match modem_state {
                Some(item) if item.state == ModemOutboundSmsState::Sent => {
                    if settle_outbound_delivery(
                        &self.store,
                        &self.backend,
                        &self.revision_tx,
                        owner_user_id,
                        &entry.message.message_id,
                        SmsDeliveryState::Sent,
                        Some(&item.dbus_path),
                        None,
                        None,
                    )
                    .await?
                    {
                        updated += 1;
                    }
                }
                Some(item) if item.state == ModemOutboundSmsState::NotSent => {
                    if settle_outbound_delivery(
                        &self.store,
                        &self.backend,
                        &self.revision_tx,
                        owner_user_id,
                        &entry.message.message_id,
                        SmsDeliveryState::Failed,
                        Some(&item.dbus_path),
                        Some("messages_send_failed".to_string()),
                        Some(
                            "The cellular network rejected or could not send the SMS.".to_string(),
                        ),
                    )
                    .await?
                    {
                        updated += 1;
                    }
                }
                // Still sending on the modem, or no longer present after restart: keep Uncertain.
                Some(_) | None => {
                    if entry.message.state == SmsDeliveryState::Sending
                        && self
                            .store
                            .update_sms_delivery(
                                owner_user_id,
                                &entry.message.message_id,
                                SmsDeliveryState::Uncertain,
                                None,
                                Some(UNCERTAIN_SMS_CODE.to_string()),
                                Some(UNCERTAIN_SMS_MESSAGE.to_string()),
                            )?
                            .is_some()
                    {
                        self.bump_revision();
                        updated += 1;
                    }
                }
            }
        }
        Ok(updated)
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

    /// Returns the canonical peer address of `thread_id` if it matches an existing durable SMS
    /// thread for `owner_user_id`.
    pub fn thread_peer(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        Ok(self
            .store
            .find_sms_thread(owner_user_id, thread_id)?
            .map(|thread| thread.peer))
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

fn bump_revision_tx(revision_tx: &watch::Sender<u64>) -> u64 {
    let mut next = 0u64;
    revision_tx.send_modify(|rev| {
        *rev = rev.saturating_add(1);
        next = *rev;
    });
    next
}

fn matches_outbound_record(entry: &PendingOutboundSms, item: &ModemOutboundSms) -> bool {
    let normalized_peer =
        normalize_e164(&item.number).unwrap_or_else(|_| item.number.trim().to_string());
    if normalized_peer != entry.message.peer {
        return false;
    }
    if entry.message.text_locked.is_none() && item.text.trim() != entry.message.body {
        return false;
    }
    true
}

#[allow(clippy::too_many_arguments)]
async fn settle_outbound_delivery(
    store: &DurableKernelStateStore,
    backend: &Arc<dyn SmsBackend>,
    revision_tx: &watch::Sender<u64>,
    owner_user_id: &str,
    message_id: &str,
    state: SmsDeliveryState,
    modem_sms_path: Option<&str>,
    error_code: Option<String>,
    error_message: Option<String>,
) -> Result<bool, DaemonError> {
    let changed = store
        .update_sms_delivery(
            owner_user_id,
            message_id,
            state,
            modem_sms_path.map(str::to_string),
            error_code,
            error_message,
        )?
        .is_some();
    if changed {
        if let Some(path) = modem_sms_path {
            let _ = backend.delete_sms(path).await;
        }
        bump_revision_tx(revision_tx);
    }
    Ok(changed)
}
