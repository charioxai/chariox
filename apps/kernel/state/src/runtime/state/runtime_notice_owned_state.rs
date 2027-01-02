// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Runtime notice fan-out to terminal streams and history projections.

use super::*;
use crate::durable_state::storage_full::DurableWriterCondition;

impl KernelRuntimeState {
    pub fn announce_relay_registration_refusal(&self, message: &str) -> bool {
        let mut notified = false;
        let attachments = &self.owned.attachment_store;
        for session_id in attachments.list_attached_session_ids() {
            let mut recipients = attachments.list_session_attachment_ids(&session_id);
            recipients.retain(|id| {
                attachments
                    .get_attachment(id)
                    .is_ok_and(|attachment| self.acts_for_kernel_owner(attachment.owner_user_id()))
            });
            if !recipients.is_empty() {
                // Keep a kernel-private notice out of the Room's shared history.
                self.owned.terminal_stream.record_notice_with_kind(
                    &session_id,
                    None,
                    None,
                    recipients,
                    crate::history::RuntimeNoticeKind::Error,
                    message,
                );
                notified = true;
            }
        }
        notified
    }

    /// Tell every attached session once when kernel storage fills, has space
    /// again, or stops saving, so the owner sees why changes are refused. With
    /// no session attached the change waits for one.
    pub fn announce_durable_writer_condition(&self) {
        let attachments = &self.owned.attachment_store;
        let sessions = attachments.list_attached_session_ids();
        if sessions.is_empty() {
            return;
        }
        let Some(condition) = self.durable_state_store().take_writer_condition_change() else {
            return;
        };
        if condition == DurableWriterCondition::StorageFull {
            self.observe_storage_space(crate::runtime::person_inbox::low_space::StorageSpace::Full);
        }
        for session_id in sessions {
            let recipients = attachments.list_session_attachment_ids(&session_id);
            if condition != DurableWriterCondition::Stopped {
                let notice_kind = if condition == DurableWriterCondition::StorageFull {
                    crate::history::RuntimeNoticeKind::Error
                } else {
                    crate::history::RuntimeNoticeKind::Internal
                };
                self.owned.record_notice_with_kind(
                    &session_id,
                    None,
                    recipients,
                    notice_kind,
                    condition.notice(),
                );
                continue;
            }
            // Only the owner has the notice this points to. The two sentences go to their readers
            // alone, not into the Room's shared history, where a guest would read the owner's.
            let (owners, guests): (Vec<_>, Vec<_>) = recipients.into_iter().partition(|id| {
                attachments
                    .get_attachment(id)
                    .is_ok_and(|attachment| self.acts_for_kernel_owner(attachment.owner_user_id()))
            });
            let guest_words = crate::session::runtime_card_copy(
                "notify_person_notice_origin_agent",
                "kernel_saving_stopped_guest_refusal",
            );
            for (recipients, words) in [(owners, Some(condition.notice())), (guests, guest_words)] {
                // A record without recipients would go to everyone.
                if let (false, Some(words)) = (recipients.is_empty(), words) {
                    self.owned.terminal_stream.record_notice_with_kind(
                        &session_id,
                        None,
                        None,
                        recipients,
                        crate::history::RuntimeNoticeKind::Error,
                        words,
                    );
                }
            }
        }
    }

    pub fn record_meta_migration_notice(&self, session_id: &str, agent_id: &str) {
        self.owned.record_internal_notice_for_agent(session_id, None, Some(agent_id),
            self.owned.attachment_store.list_session_attachment_ids(session_id),
            "/sudo <prompt> replaces /meta. /meta remains delegation-only for one release and needs no passkey. /sudo requires a fresh passkey in the kernel popup and grants a finite window for the same owner-authorized work (one hour by default). Agents cannot answer owner approvals.");
    }
}

impl KernelRuntimeOwnedState {
    pub fn record_notice(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) {
        self.record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Status,
            message,
        );
    }

    pub fn record_internal_notice(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) {
        self.record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Internal,
            message,
        );
    }

    pub fn record_error_notice(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) {
        self.record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Error,
            message,
        );
    }

    pub fn record_notice_with_kind(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        notice_kind: crate::history::RuntimeNoticeKind,
        message: impl Into<String>,
    ) {
        let agent_id = provider_run_id.and_then(|run_id| {
            self.provider_store
                .get_run(run_id)
                .ok()
                .and_then(|run| run.agent_instance_id().map(str::to_string))
        });
        self.record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
            notice_kind,
            message,
        );
    }

    pub fn record_notice_for_agent(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) {
        self.record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Status,
            message,
        );
    }

    pub fn record_internal_notice_for_agent(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) {
        self.record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Internal,
            message,
        );
    }

    pub fn record_error_notice_for_agent(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) {
        self.record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Error,
            message,
        );
    }

    pub fn record_notice_for_agent_with_kind(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        notice_kind: crate::history::RuntimeNoticeKind,
        message: impl Into<String>,
    ) {
        self.record_notice_entry(
            SessionHistoryEntry::notice(session_id, provider_run_id, agent_id, message)
                .with_notice_kind(notice_kind),
            recipient_attachment_ids,
        );
    }

    pub fn record_notice_entry(
        &self,
        entry: SessionHistoryEntry,
        recipient_attachment_ids: Vec<String>,
    ) {
        self.record_notice_entry_in_turn(entry, recipient_attachment_ids, None);
    }

    /// `turn_prompt_id` keeps the notice in that turn when the turn may already be over.
    pub fn record_notice_entry_in_turn(
        &self,
        entry: SessionHistoryEntry,
        recipient_attachment_ids: Vec<String>,
        turn_prompt_id: Option<&str>,
    ) {
        let session_id = entry.session_id.as_str();
        let provider_run_id = entry.provider_run_id.as_deref();
        let agent_id = entry.agent_id.as_deref();
        let message = &entry.text;
        if self.config_projection.snapshot().room_agent_tools
            && crate::terminal::is_internal_dispatch_diagnostic(message)
        {
            crate::logging::debug_with_fields(
                "daemon.prompt_delivery",
                "internal dispatch notice",
                serde_json::json!({"session_id": session_id, "provider_run_id": provider_run_id,
                    "agent_id": agent_id, "diagnostic": crate::provider::sanitize_provider_diagnostic(message)}),
            );
            return;
        }
        let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
            session_id,
            agent_id,
            recipient_attachment_ids,
        );
        let recipient_attachment_ids =
            self.with_metaagent_trace_recipient_ids(session_id, agent_id, recipient_attachment_ids);
        let history_sequence = if let Err(error) = self.session_store.get_session(session_id) {
            crate::logging::warn_with_fields(
                "daemon.history",
                "skipping notice history append because session lookup failed",
                serde_json::json!({
                    "session_id": session_id,
                    "error": error.to_string(),
                }),
            );
            None
        } else {
            self.append_operational_history_entry_sequence(&entry, turn_prompt_id, None, None)
        };
        self.terminal_stream.record_notice_with_kind_and_sequence(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            entry
                .notice_kind
                .unwrap_or(crate::history::RuntimeNoticeKind::Status),
            history_sequence,
            message.clone(),
        );
        self.notify_metaagent_trace_activity(session_id, agent_id);
    }

    /// Emits a notice immediately on the live terminal stream without waiting on operational
    /// history storage, returning `true` when the caller should also persist `entry` in the
    /// background.
    pub fn emit_live_notice_entry_without_history(
        &self,
        entry: &SessionHistoryEntry,
        recipient_attachment_ids: Vec<String>,
    ) -> bool {
        let session_id = entry.session_id.as_str();
        let provider_run_id = entry.provider_run_id.as_deref();
        let agent_id = entry.agent_id.as_deref();
        let message = &entry.text;
        if self.config_projection.snapshot().room_agent_tools
            && crate::terminal::is_internal_dispatch_diagnostic(message)
        {
            return false;
        }
        let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
            session_id,
            agent_id,
            recipient_attachment_ids,
        );
        let recipient_attachment_ids =
            self.with_metaagent_trace_recipient_ids(session_id, agent_id, recipient_attachment_ids);
        self.terminal_stream.record_notice_with_kind_and_sequence(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            entry
                .notice_kind
                .unwrap_or(crate::history::RuntimeNoticeKind::Status),
            None,
            message.clone(),
        );
        self.notify_metaagent_trace_activity(session_id, agent_id);
        self.session_store.get_session(session_id).is_ok()
    }

    /// Emits a notice on the live stream immediately and persists it to operational history on a
    /// blocking task so a stalled history disk never holds up the caller.
    pub fn record_notice_for_agent_nonblocking_history(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let entry = SessionHistoryEntry::notice(session_id, provider_run_id, agent_id, message)
            .with_notice_kind(crate::history::RuntimeNoticeKind::Status);
        if !self.emit_live_notice_entry_without_history(&entry, recipient_attachment_ids) {
            return None;
        }
        let owned = self.clone();
        Some(tokio::task::spawn_blocking(move || {
            let _ = owned.append_operational_history_entry_sequence(&entry, None, None, None);
        }))
    }
}
