// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Disk pressure can prevent the very write that would warn the owner.
//! Keep one notice in memory until a scan confirms recovery.
use super::*;
use crate::durable_state::KERNEL_PRESENCE_NOTICE_PREFIX;
use std::sync::{Mutex, PoisonError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageSpace {
    Available,
    Low,
    Full,
}

#[derive(Debug)]
struct Warning {
    space: StorageSpace,
    notice: StoredNotice,
    dismissed: bool,
    snoozed_until_ms: Option<u64>,
}

#[derive(Debug, Default)]
pub struct LowSpaceCard(Mutex<Option<Warning>>);

impl KernelRuntimeState {
    pub(crate) fn observe_storage_space(&self, space: StorageSpace) {
        let mut current = self
            .owned
            .low_space_card
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if space == StorageSpace::Available {
            if current.take().is_none() {
                return;
            }
        } else {
            let owner = self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id());
            if current.as_ref().is_some_and(|warning| {
                warning.notice.owner_user_id == owner && warning.space == space
            }) {
                return;
            }
            let copy = |key| crate::session::runtime_card_copy(cloud_machine::CARD_TYPE, key);
            let (title, body) = if space == StorageSpace::Full {
                (
                    copy("kernel_storage_full_title"),
                    copy("kernel_storage_full_body"),
                )
            } else {
                (
                    copy("kernel_storage_low_title"),
                    copy("kernel_storage_low_body"),
                )
            };
            let (Some(title), Some(body)) = (title, body) else {
                tracing::error!("missing wording for the low disk space notice");
                return;
            };
            let now = unix_epoch_ms();
            let agent_id = format!(
                "{KERNEL_PRESENCE_NOTICE_PREFIX}{}",
                self.provider_login_kernel_id()
            );
            *current = Some(Warning {
                space,
                notice: StoredNotice {
                    card_id: format!("{agent_id}:storage_low:{now}"),
                    owner_user_id: owner,
                    session_id: String::new(),
                    agent_id,
                    title: title.to_owned(),
                    body: Some(body.to_owned()),
                    link: None,
                    priority: PersonInboxPriority::High,
                    created_at_ms: now,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                },
                dismissed: false,
                snoozed_until_ms: None,
            });
        }
        drop(current);
        self.record_person_inbox_change();
    }
}

impl LowSpaceCard {
    pub(super) fn include(&self, owner: &str, inbox: &mut PersonInboxState, now_ms: u64) {
        let current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(warning) = current
            .as_ref()
            .filter(|w| !w.dismissed && w.notice.owner_user_id == owner)
        else {
            return;
        };
        if let Some(until) = warning.snoozed_until_ms.filter(|until| *until > now_ms) {
            inbox.snoozes.insert(warning.notice.card_id.clone(), until);
        }
        inbox.notices.push(warning.notice.clone());
    }

    pub(super) fn change(&self, id: &str, change: &InboxCardChange, now_ms: u64) -> bool {
        let mut current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(warning) = current.as_mut().filter(|w| w.notice.card_id == id) else {
            return false;
        };
        match change {
            InboxCardChange::Read { read } => warning.notice.read = *read,
            InboxCardChange::Seen {} => {
                warning.notice.seen_at_ms.get_or_insert(now_ms);
            }
            InboxCardChange::Snooze { until_ms } => warning.snoozed_until_ms = *until_ms,
            InboxCardChange::Dismiss {} => warning.dismissed = true,
            InboxCardChange::SignOut {} => return false,
        }
        true
    }
}
