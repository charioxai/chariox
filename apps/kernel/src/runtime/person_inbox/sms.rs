//! Incoming SMS notifications in the person's Inbox (row 1039): one kernel notice per thread
//! (`incoming_sms_notice_origin_kernel`) carrying `PersonInboxNoticeAction::OpenMessages`,
//! cleared once the thread has no unread texts left.
use super::*;
use crate::local::PersonInboxNoticeAction;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

pub(super) const CARD_TYPE: &str = "incoming_sms_notice_origin_kernel";
const ORIGIN: &str = "sms:";
const TARGET: &str = "chariox://open-messages/";

fn card_id(owner_user_id: &str, thread_id: &str) -> String {
    format!("{ORIGIN}{owner_user_id}:{thread_id}")
}

pub(super) fn is_sms_notice(notice: &StoredNotice) -> bool {
    notice.session_id.is_empty() && notice.agent_id.starts_with(ORIGIN)
}

pub(super) fn action(notice: &StoredNotice) -> Option<PersonInboxNoticeAction> {
    if !is_sms_notice(notice) {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(notice.link.as_deref()?.strip_prefix(TARGET)?)
        .ok()?;
    match serde_json::from_slice::<PersonInboxNoticeAction>(&bytes).ok()? {
        action @ PersonInboxNoticeAction::OpenMessages { .. } => Some(action),
        _ => None,
    }
}

impl KernelRuntimeState {
    pub(crate) async fn notify_incoming_sms(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        message_id: &str,
        sender_label: &str,
        preview: &str,
    ) -> Result<(), DaemonError> {
        if self
            .effective_app_notification_rule(owner_user_id, crate::local::BUILTIN_MESSAGES_APP_ID)
            == crate::local::AppNotificationRule::Off
        {
            return Ok(());
        }
        let config = self.config_snapshot().await;
        let action = PersonInboxNoticeAction::OpenMessages {
            kernel_id: config.daemon_id.clone(),
            thread_id: thread_id.to_string(),
            label: format!("Open message from {sender_label}"),
        };
        let encoded = serde_json::to_vec(&action)
            .map_err(|_| refused("Could not encode incoming SMS notification action."))?;
        let link = format!("{TARGET}{}", URL_SAFE_NO_PAD.encode(encoded));
        let now = unix_epoch_ms();
        let id = card_id(owner_user_id, thread_id);
        let service = self.messages_service();
        let _guard = service.lock_notices();
        let store = self.durable_state_store();
        // Another client can read the message while we look up its sender.
        if store
            .get_sms_message(owner_user_id, message_id)?
            .is_none_or(|message| message.read_at_ms.is_some())
        {
            return Ok(());
        }
        store.replace_person_notice(StoredNotice {
            card_id: id,
            owner_user_id: owner_user_id.to_string(),
            session_id: String::new(),
            agent_id: format!("{ORIGIN}{thread_id}"),
            title: format!("Message from {sender_label}"),
            body: Some(preview.to_string()),
            link: Some(link),
            priority: PersonInboxPriority::High,
            created_at_ms: now,
            read: false,
            seen_at_ms: None,
            folded: 0,
        })?;
        self.record_person_inbox_change();
        Ok(())
    }

    /// After one message of a thread was deleted: its notice goes with the last unread one, and otherwise shows what
    /// is still there, never the deleted words.
    pub(crate) fn forget_message_in_sms_notice(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<(), DaemonError> {
        self.clear_thread_sms_notice(owner_user_id, thread_id)?;
        let id = card_id(owner_user_id, thread_id);
        let service = self.messages_service();
        let _guard = service.lock_notices();
        let store = self.durable_state_store();
        let Some(thread) = store.find_sms_thread(owner_user_id, thread_id)? else {
            return Ok(());
        };
        let notice = store
            .person_inbox_state(owner_user_id, unix_epoch_ms())?
            .notices
            .into_iter()
            .find(|notice| notice.card_id == id);
        if let Some(mut notice) = notice {
            if notice.body.as_deref() != Some(thread.last_message_preview.as_str()) {
                notice.body = Some(thread.last_message_preview);
                store.replace_person_notice(notice)?;
                self.record_person_inbox_change();
            }
        } else {
            // A dismissed one stays away; to show the next text it would have to come back.
            store.remove_person_notice(owner_user_id, &id)?;
        }
        Ok(())
    }

    pub(crate) fn clear_thread_sms_notice(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<(), DaemonError> {
        let id = card_id(owner_user_id, thread_id);
        let service = self.messages_service();
        let _guard = service.lock_notices();
        let store = self.durable_state_store();
        if store
            .find_sms_thread(owner_user_id, thread_id)?
            .is_some_and(|thread| thread.unread_count > 0)
        {
            return Ok(());
        }
        // Also one the person dismissed: it is not shown any more, but its words are still in the file.
        if store
            .person_inbox_all_notices(owner_user_id, unix_epoch_ms())?
            .iter()
            .any(|notice| notice.card_id == id)
        {
            store.remove_person_notice(owner_user_id, &id)?;
            self.record_person_inbox_change();
        }
        Ok(())
    }
}
