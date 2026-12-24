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

    /// Runs a change that can take a thread's last unread text away, and takes the thread's card
    /// away with it. The lock screen reads the count and the card under the same lock, so it never
    /// shows one without the other.
    pub(crate) fn change_texts_with_their_card<T>(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        change: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        let service = self.messages_service();
        let _guard = service.lock_notices();
        let changed = change()?;
        let _ = self.clear_thread_sms_notice(owner_user_id, thread_id);
        Ok(changed)
    }

    /// The caller holds `lock_notices`.
    pub(crate) fn clear_thread_sms_notice(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<(), DaemonError> {
        let id = card_id(owner_user_id, thread_id);
        let store = self.durable_state_store();
        if store
            .find_sms_thread(owner_user_id, thread_id)?
            .is_some_and(|thread| thread.unread_count > 0)
        {
            return Ok(());
        }
        if store
            .person_inbox_state(owner_user_id, unix_epoch_ms())?
            .notices
            .iter()
            .any(|notice| notice.card_id == id)
        {
            store.remove_person_notice(owner_user_id, &id)?;
            self.record_person_inbox_change();
        }
        Ok(())
    }
}
