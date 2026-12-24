//! Incoming SMS notifications in the person's Inbox (row 1039): one kernel notice per thread
//! (`incoming_sms_notice_origin_kernel`) carrying `PersonInboxNoticeAction::OpenMessages`,
//! cleared once the thread has no unread texts left.
use super::*;
use crate::durable_state::{sms_card_id, SMS_NOTICE_TEXT_ID};
use crate::local::PersonInboxNoticeAction;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

pub(super) const CARD_TYPE: &str = "incoming_sms_notice_origin_kernel";
const ORIGIN: &str = "sms:";
const TARGET: &str = "chariox://open-messages/";

pub(super) fn is_sms_notice(notice: &StoredNotice) -> bool {
    notice.session_id.is_empty() && notice.agent_id.starts_with(ORIGIN)
}

pub(super) fn action(notice: &StoredNotice) -> Option<PersonInboxNoticeAction> {
    if !is_sms_notice(notice) {
        return None;
    }
    let target = notice.link.as_deref()?.strip_prefix(TARGET)?;
    let encoded = target.split(SMS_NOTICE_TEXT_ID).next()?;
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    match serde_json::from_slice::<PersonInboxNoticeAction>(&bytes).ok()? {
        action @ PersonInboxNoticeAction::OpenMessages { .. } => Some(action),
        _ => None,
    }
}

/// The same link for a thread that got a new id. The text it names keeps its own.
pub(crate) fn text_link_for_thread(link: &str, thread: &str) -> Option<String> {
    let target = link.strip_prefix(TARGET)?;
    let (encoded, text) = target.split_at(target.find(SMS_NOTICE_TEXT_ID).unwrap_or(target.len()));
    let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let mut action = serde_json::from_slice::<PersonInboxNoticeAction>(&bytes).ok()?;
    let PersonInboxNoticeAction::OpenMessages { thread_id, .. } = &mut action else {
        return None;
    };
    *thread_id = thread.to_owned();
    let encoded = serde_json::to_vec(&action).ok()?;
    Some(format!("{TARGET}{}{text}", URL_SAFE_NO_PAD.encode(encoded)))
}

impl KernelRuntimeState {
    pub(crate) async fn notify_incoming_sms(
        &self,
        owner_user_id: &str,
        thread_id: &str,
        message_id: &str,
        sender_label: &str,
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
        let link = format!(
            "{TARGET}{}{SMS_NOTICE_TEXT_ID}{message_id}",
            URL_SAFE_NO_PAD.encode(encoded)
        );
        let now = unix_epoch_ms();
        let id = sms_card_id(owner_user_id, thread_id);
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
            // The Inbox reads the preview from the text the link names; a copy would outlive it.
            body: None,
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

    /// After one message of a thread was deleted: its notice goes with the last unread one. A notice about this text
    /// that stays shows no words now, and the open windows must hear of it.
    pub(crate) fn forget_message_in_sms_notice(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<(), DaemonError> {
        self.clear_thread_sms_notice(owner_user_id, thread_id)?;
        self.record_person_inbox_change();
        Ok(())
    }

    pub(crate) fn clear_thread_sms_notice(
        &self,
        owner_user_id: &str,
        thread_id: &str,
    ) -> Result<(), DaemonError> {
        let id = sms_card_id(owner_user_id, thread_id);
        let service = self.messages_service();
        let _guard = service.lock_notices();
        let store = self.durable_state_store();
        if store
            .find_sms_thread(owner_user_id, thread_id)?
            .is_some_and(|thread| thread.unread_count > 0)
        {
            return Ok(());
        }
        // Also one the person dismissed: it is not shown any more, but who wrote is still in the file.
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
