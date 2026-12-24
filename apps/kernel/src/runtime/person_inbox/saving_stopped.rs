//! Row 2135: a kernel whose durable writer stopped cannot save anything more, in any Room. That is
//! one state of the whole machine, so it stands as one Inbox notice, next to the other machine
//! notices, for as long as this process lives; a restart that helps is what ends it. The card lives
//! in memory only: a kernel that cannot save cannot store its own notice either, and what the
//! person does with the card (read, snooze, dismiss) is kept the same way.
use super::*;
use crate::durable_state::storage_full::DurableWriterCondition;
use crate::durable_state::KERNEL_PRESENCE_NOTICE_PREFIX;
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Clone, Copy)]
struct Raised {
    since_ms: u64,
    read: bool,
    seen_at_ms: Option<u64>,
    snoozed_until_ms: Option<u64>,
    dismissed: bool,
}

/// The one card of this process, once its writer stopped.
#[derive(Debug, Default)]
pub(crate) struct SavingStoppedCard(Mutex<Option<Raised>>);

fn card_id(kernel_id: &str, since_ms: u64) -> String {
    format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{kernel_id}:saving_stopped:{since_ms}")
}

fn worded(part: &str) -> Option<String> {
    crate::session::runtime_card_copy(
        cloud_machine::CARD_TYPE,
        &format!("kernel_saving_stopped_{part}"),
    )
    .map(str::to_owned)
}

impl SavingStoppedCard {
    /// Raises the card the first time the writer is seen stopped. True when it was raised now.
    fn raise(&self, now_ms: u64) -> bool {
        let mut raised = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if raised.is_some() {
            return false;
        }
        *raised = Some(Raised {
            since_ms: now_ms,
            read: false,
            seen_at_ms: None,
            snoozed_until_ms: None,
            dismissed: false,
        });
        true
    }

    /// The card as the Inbox lists it, with the end of its snooze.
    fn notice(&self, kernel_id: &str, owner_user_id: &str) -> Option<(StoredNotice, Option<u64>)> {
        let raised = (*self.0.lock().unwrap_or_else(PoisonError::into_inner))?;
        if raised.dismissed {
            return None;
        }
        let (Some(title), Some(body)) = (worded("title"), worded("body")) else {
            tracing::error!(
                card_type = cloud_machine::CARD_TYPE,
                "card refused: unregistered wording"
            );
            return None;
        };
        let notice = StoredNotice {
            card_id: card_id(kernel_id, raised.since_ms),
            owner_user_id: owner_user_id.to_owned(),
            session_id: String::new(),
            agent_id: format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{kernel_id}"),
            title,
            body: Some(body),
            link: None,
            priority: PersonInboxPriority::High,
            created_at_ms: raised.since_ms,
            read: raised.read,
            seen_at_ms: raised.seen_at_ms,
            folded: 0,
        };
        Some((notice, raised.snoozed_until_ms))
    }

    /// What the person did with the card. False when `card` is another card.
    fn change(&self, kernel_id: &str, card: &str, change: &InboxCardChange, now_ms: u64) -> bool {
        let mut raised = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(raised) = raised
            .as_mut()
            .filter(|raised| card_id(kernel_id, raised.since_ms) == card)
        else {
            return false;
        };
        match change {
            InboxCardChange::Read { read } => raised.read = *read,
            InboxCardChange::Seen {} => {
                raised.seen_at_ms.get_or_insert(now_ms);
            }
            InboxCardChange::Snooze { until_ms } => raised.snoozed_until_ms = *until_ms,
            InboxCardChange::Dismiss {} => raised.dismissed = true,
        }
        true
    }
}

impl KernelRuntimeState {
    /// Raises this machine's card once its writer stopped, and tells every open Inbox.
    pub(crate) fn observe_saving_stopped(&self) {
        if self.durable_state_store().writer_condition() == DurableWriterCondition::Stopped
            && self.saving_stopped_card().raise(unix_epoch_ms())
        {
            self.record_person_inbox_change();
        }
    }

    /// The card, for the person who owns this kernel and nobody else.
    pub(super) fn saving_stopped_notice(
        &self,
        account_owner: &str,
        now_ms: u64,
    ) -> Option<(StoredNotice, Option<u64>)> {
        self.observe_saving_stopped();
        if self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id())
            != account_owner
        {
            return None;
        }
        let (notice, snoozed) = self
            .saving_stopped_card()
            .notice(&self.provider_login_kernel_id(), account_owner)?;
        Some((notice, snoozed.filter(|until| *until > now_ms)))
    }

    pub(super) fn change_saving_stopped_card(
        &self,
        card: &str,
        change: &InboxCardChange,
        now_ms: u64,
    ) -> bool {
        self.saving_stopped_card()
            .change(&self.provider_login_kernel_id(), card, change, now_ms)
    }
}
