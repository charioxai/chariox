//! Generic installed-App notifications in the person's Inbox (row 1225 / plan section 17.6):
//! Apps such as Mail (`com.chariox.mail`) raise keyed item notifications (`app:<owner>:<app_id>:<item_id>`)
//! and clear them when the item is handled on any machine.
use super::*;
use crate::durable_state::{DurableKernelStateStore, APP_NOTICE_PREFIX};
use crate::local::{AppNotificationRule, PersonInboxNoticeAction};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};

pub(super) const CARD_TYPE: &str = "app_notification_notice_origin_app";
const TARGET: &str = "chariox://open-app/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppNoticePayload {
    pub(super) kernel_id: String,
    pub(super) app_id: String,
    pub(super) display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) item_data: Option<serde_json::Value>,
    pub(super) label: String,
}

fn card_id(owner_user_id: &str, app_id: &str, item_id: &str) -> String {
    format!("{APP_NOTICE_PREFIX}{owner_user_id}:{app_id}:{item_id}")
}

fn app_prefix(owner_user_id: &str, app_id: &str) -> String {
    format!("{APP_NOTICE_PREFIX}{owner_user_id}:{app_id}:")
}

pub(super) fn is_app_notice(notice: &StoredNotice) -> bool {
    notice.is_generic_app_notice()
}

pub(super) fn decode(notice: &StoredNotice) -> Option<AppNoticePayload> {
    if !is_app_notice(notice) {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(notice.link.as_deref()?.strip_prefix(TARGET)?)
        .ok()?;
    serde_json::from_slice::<AppNoticePayload>(&bytes).ok()
}

pub(super) fn action(notice: &StoredNotice) -> Option<PersonInboxNoticeAction> {
    let payload = decode(notice)?;
    Some(PersonInboxNoticeAction::OpenApp {
        kernel_id: payload.kernel_id,
        app_id: payload.app_id,
        item_id: payload.item_id,
        item_data: payload.item_data,
        label: payload.label,
    })
}

pub(crate) struct AppNotificationInput<'a> {
    pub owner_user_id: &'a str,
    pub authority_owner: &'a str,
    pub kernel_id: &'a str,
    pub app_id: &'a str,
    pub display_name: &'a str,
    pub item_id: &'a str,
    pub title: &'a str,
    pub body: Option<String>,
    pub item_data: Option<serde_json::Value>,
}

pub(crate) fn raise_app_notification_in_store(
    store: &DurableKernelStateStore,
    input: AppNotificationInput<'_>,
) -> Result<Option<String>, DaemonError> {
    let AppNotificationInput {
        owner_user_id,
        authority_owner,
        kernel_id,
        app_id,
        display_name,
        item_id,
        title,
        body,
        item_data,
    } = input;
    let item_id = item_id.trim();
    if item_id.is_empty() || item_id.len() > 256 {
        return Err(refused(
            "App notification itemId must be 1..=256 characters.",
        ));
    }
    let title = title.trim();
    if title.is_empty() || title.contains('\n') || title.len() > 256 {
        return Err(refused(
            "App notification title must be a single line (1..=256 characters).",
        ));
    }
    let effective_rule = effective_rule_in_store(store, owner_user_id, authority_owner, app_id)?;
    if effective_rule == AppNotificationRule::Off {
        return Ok(None);
    }
    let display_name = display_name.trim();
    let app_label = if display_name.is_empty() {
        app_id
    } else {
        display_name
    };
    let payload = AppNoticePayload {
        kernel_id: kernel_id.to_owned(),
        app_id: app_id.to_owned(),
        display_name: app_label.to_owned(),
        item_id: Some(item_id.to_owned()),
        item_data,
        label: format!("Open in {app_label}"),
    };
    let encoded = serde_json::to_vec(&payload)
        .map_err(|_| refused("Could not encode App notification payload."))?;
    let link = format!("{TARGET}{}", URL_SAFE_NO_PAD.encode(encoded));
    let id = card_id(owner_user_id, app_id, item_id);
    let now = unix_epoch_ms();
    store.replace_person_notice(StoredNotice {
        card_id: id.clone(),
        owner_user_id: owner_user_id.to_owned(),
        session_id: String::new(),
        agent_id: format!("{APP_NOTICE_PREFIX}{app_id}"),
        title: title.to_owned(),
        body: body
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty()),
        link: Some(link),
        priority: PersonInboxPriority::Normal,
        created_at_ms: now,
        read: false,
        seen_at_ms: None,
        folded: 0,
    })?;
    Ok(Some(id))
}

pub(crate) fn clear_app_notifications_in_store(
    store: &DurableKernelStateStore,
    owner_user_id: &str,
    app_id: &str,
    item_ids: &[String],
) -> Result<usize, DaemonError> {
    if item_ids.is_empty() {
        return store
            .remove_person_notices_by_prefix(owner_user_id, &app_prefix(owner_user_id, app_id))
            .map(usize::from);
    }
    let existing: BTreeSet<String> = store
        .person_inbox_all_notices(owner_user_id, unix_epoch_ms())?
        .into_iter()
        .filter(StoredNotice::is_generic_app_notice)
        .map(|notice| notice.card_id)
        .collect();
    let mut removed = 0;
    for raw_item_id in item_ids {
        let item_id = raw_item_id.trim();
        if item_id.is_empty() {
            continue;
        }
        let id = card_id(owner_user_id, app_id, item_id);
        if existing.contains(&id) {
            store.remove_person_notice(owner_user_id, &id)?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn effective_rule_in_store(
    store: &DurableKernelStateStore,
    owner_user_id: &str,
    authority_owner: &str,
    app_id: &str,
) -> Result<AppNotificationRule, DaemonError> {
    let now = unix_epoch_ms();
    if let Some(rule) = store
        .person_inbox_state(authority_owner, now)?
        .app_rules
        .get(app_id)
        .copied()
    {
        return Ok(rule);
    }
    if authority_owner != owner_user_id {
        if let Some(rule) = store
            .person_inbox_state(owner_user_id, now)?
            .app_rules
            .get(app_id)
            .copied()
        {
            return Ok(rule);
        }
    }
    Ok(AppNotificationRule::default_for_app(app_id))
}

#[cfg(test)]
impl KernelRuntimeState {
    #[allow(
        clippy::too_many_arguments,
        reason = "Test convenience wrapper matching AppNotificationInput fields"
    )]
    pub(crate) async fn raise_app_notification(
        &self,
        owner_user_id: &str,
        app_id: &str,
        display_name: &str,
        item_id: &str,
        title: &str,
        body: Option<String>,
        item_data: Option<serde_json::Value>,
    ) -> Result<Option<String>, DaemonError> {
        let authority_owner = self.provider_account_authority_owner_user_id(owner_user_id);
        let kernel_id = self.config_snapshot().await.daemon_id;
        let raised = raise_app_notification_in_store(
            self.durable_state_store(),
            AppNotificationInput {
                owner_user_id,
                authority_owner: &authority_owner,
                kernel_id: &kernel_id,
                app_id,
                display_name,
                item_id,
                title,
                body,
                item_data,
            },
        )?;
        if raised.is_some() {
            self.record_person_inbox_change();
        }
        Ok(raised)
    }

    pub(crate) fn clear_app_notifications(
        &self,
        owner_user_id: &str,
        app_id: &str,
        item_ids: &[String],
    ) -> Result<usize, DaemonError> {
        let removed = clear_app_notifications_in_store(
            self.durable_state_store(),
            owner_user_id,
            app_id,
            item_ids,
        )?;
        if removed > 0 {
            self.record_person_inbox_change();
        }
        Ok(removed)
    }
}
