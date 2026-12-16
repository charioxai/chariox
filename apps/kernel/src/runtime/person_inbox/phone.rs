//! Missed phone call notifications in the person's Inbox (row 1225 / plan section 17.6):
//! one `app` notice per missed incoming call (`missed_call_notice_origin_app`) carrying
//! `PersonInboxNoticeAction::OpenPhone`, automatically cleared across every machine when the
//! person calls back (`CallCommand::Place`) or opens Recents (`CallCommand::MarkMissedSeen`).
use super::*;
use crate::durable_state::PHONE_NOTICE_PREFIX;
use crate::local::{
    AppNotificationRule, CallSnapshot, PersonInboxNoticeAction, BUILTIN_PHONE_APP_ID,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

pub(super) const CARD_TYPE: &str = "missed_call_notice_origin_app";
const TARGET: &str = "chariox://open-phone/";

fn card_id(owner_user_id: &str, call_id: &str) -> String {
    format!("{PHONE_NOTICE_PREFIX}{owner_user_id}:{call_id}")
}

pub(super) fn is_phone_notice(notice: &StoredNotice) -> bool {
    notice.is_phone_missed_call()
}

pub(super) fn action(notice: &StoredNotice) -> Option<PersonInboxNoticeAction> {
    if !is_phone_notice(notice) {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(notice.link.as_deref()?.strip_prefix(TARGET)?)
        .ok()?;
    match serde_json::from_slice::<PersonInboxNoticeAction>(&bytes).ok()? {
        action @ PersonInboxNoticeAction::OpenPhone { .. } => Some(action),
        _ => None,
    }
}

impl KernelRuntimeState {
    pub(crate) async fn notify_missed_call(&self, call: &CallSnapshot) -> Result<(), DaemonError> {
        let owner_user_id = self.kernel_owner_user_id();
        if self.effective_app_notification_rule(&owner_user_id, BUILTIN_PHONE_APP_ID)
            == AppNotificationRule::Off
        {
            return Ok(());
        }
        let config = self.config_snapshot().await;
        let contact = call
            .contact_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let number = call
            .number
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let caller_label = contact.or(number).unwrap_or("Unknown caller");
        let body = match (contact, number) {
            (Some(_), Some(num)) => Some(num.to_string()),
            _ => None,
        };
        let action = PersonInboxNoticeAction::OpenPhone {
            kernel_id: config.daemon_id.clone(),
            call_id: call.call_id.clone(),
            label: format!("Open missed call from {caller_label}"),
        };
        let encoded = serde_json::to_vec(&action)
            .map_err(|_| refused("Could not encode missed call notification action."))?;
        let link = format!("{TARGET}{}", URL_SAFE_NO_PAD.encode(encoded));
        let now = call.ended_at_ms.unwrap_or_else(unix_epoch_ms);
        let id = card_id(&owner_user_id, &call.call_id);
        self.durable_state_store()
            .replace_person_notice(StoredNotice {
                card_id: id,
                owner_user_id,
                session_id: String::new(),
                agent_id: format!("{PHONE_NOTICE_PREFIX}{}", call.call_id),
                title: format!("Missed call from {caller_label}"),
                body,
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

    pub(crate) fn clear_missed_call_notices(&self) -> Result<(), DaemonError> {
        let owner = self.kernel_owner_user_id();
        let authority_owner = self.provider_account_authority_owner_user_id(&owner);
        let store = self.durable_state_store();
        let mut removed = store.remove_person_notices_by_prefix(&owner, PHONE_NOTICE_PREFIX)?;
        if authority_owner != owner {
            removed |=
                store.remove_person_notices_by_prefix(&authority_owner, PHONE_NOTICE_PREFIX)?;
        }
        if removed {
            self.record_person_inbox_change();
        }
        Ok(())
    }

    pub(crate) fn clear_missed_call_notices_by_ids(
        &self,
        call_ids: &[String],
    ) -> Result<(), DaemonError> {
        if call_ids.is_empty() {
            return Ok(());
        }
        let owner = self.kernel_owner_user_id();
        let authority_owner = self.provider_account_authority_owner_user_id(&owner);
        let store = self.durable_state_store();
        let now = unix_epoch_ms();
        let mut owner_keys = vec![owner];
        if !owner_keys.contains(&authority_owner) {
            owner_keys.push(authority_owner);
        }
        let mut changed = false;
        for owner_key in owner_keys {
            let existing: BTreeSet<String> = store
                .person_inbox_all_notices(&owner_key, now)?
                .into_iter()
                .filter(StoredNotice::is_phone_missed_call)
                .map(|notice| notice.card_id)
                .collect();
            for call_id in call_ids {
                let id = card_id(&owner_key, call_id);
                if existing.contains(&id) {
                    store.remove_person_notice(&owner_key, &id)?;
                    changed = true;
                }
            }
        }
        if changed {
            self.record_person_inbox_change();
        }
        Ok(())
    }
}
