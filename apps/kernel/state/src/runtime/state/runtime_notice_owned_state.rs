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
                self.owned.terminal_stream.record_notice(
                    &session_id,
                    None,
                    None,
                    recipients,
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
        for session_id in sessions {
            let recipients = attachments.list_session_attachment_ids(&session_id);
            if condition != DurableWriterCondition::Stopped {
                self.owned
                    .record_notice(&session_id, None, recipients, condition.notice());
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
                    self.owned.terminal_stream.record_notice(
                        &session_id,
                        None,
                        None,
                        recipients,
                        words,
                    );
                }
            }
        }
    }

    pub fn record_meta_migration_notice(&self, session_id: &str, agent_id: &str) {
        self.owned.record_notice_for_agent(session_id, None, Some(agent_id),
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

    /// Row 2144: the first start with tools or plugins of the person's own takes minutes.
    pub fn tell_opencode_is_being_prepared(&self, run: &crate::provider::RuntimeProviderRun) {
        if crate::provider::opencode_install_pending(run) {
            self.record_notice_for_agent(
                run.session_id(),
                Some(run.id()),
                run.agent_instance_id(),
                self.attachment_store
                    .list_session_attachment_ids(run.session_id()),
                "OpenCode is being prepared: it installs what your own OpenCode tools and plugins need. This happens once and can take a few minutes; then the agent goes on by itself.",
            );
        }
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
        if let Err(error) = self.session_store.get_session(session_id) {
            crate::logging::warn_with_fields(
                "daemon.history",
                "skipping notice history append because session lookup failed",
                serde_json::json!({
                    "session_id": session_id,
                    "error": error.to_string(),
                }),
            );
        } else {
            self.append_operational_history_entry(&entry, turn_prompt_id, None, None);
        }
        self.terminal_stream.record_notice_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            entry
                .notice_kind
                .unwrap_or(crate::history::RuntimeNoticeKind::Status),
            message.clone(),
        );
        self.notify_metaagent_trace_activity(session_id, agent_id);
    }
}
