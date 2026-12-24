//! Row 2135: a kernel whose durable writer stopped cannot save anything more, in any Room. That is
//! one state of the whole machine, so it stands as one Inbox notice, next to the other machine
//! notices, for as long as that state lasts: nothing the person does takes it away, and it goes by
//! itself once the kernel saves again. The card lives in memory only, because a kernel that cannot
//! save cannot store its own notice either.
use super::*;
use crate::durable_state::storage_full::DurableWriterCondition;
use crate::durable_state::KERNEL_PRESENCE_NOTICE_PREFIX;
use std::sync::{Mutex, PoisonError};

#[derive(Debug, Clone, Copy)]
struct Raised {
    since_ms: u64,
    seen_at_ms: Option<u64>,
}

/// The one card of this process, once its writer stopped.
#[derive(Debug, Default)]
pub(crate) struct SavingStoppedCard(Mutex<Option<Raised>>);

/// The clients know the card by this id: it stands first and cannot be read away or dismissed.
fn card_id(kernel_id: &str, since_ms: u64) -> String {
    format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{kernel_id}:saving_stopped:{since_ms}")
}

/// Whether `card` is the notice of a kernel that can no longer save.
pub(super) fn is_card(card: &str) -> bool {
    card.starts_with(KERNEL_PRESENCE_NOTICE_PREFIX) && card.contains(":saving_stopped:")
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
            seen_at_ms: None,
        });
        true
    }

    /// Takes the card away once the writer saves again. True when it stood until now.
    fn clear(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some()
    }

    /// The card as the Inbox lists it.
    fn notice(&self, kernel_id: &str, owner_user_id: &str) -> Option<StoredNotice> {
        let raised = (*self.0.lock().unwrap_or_else(PoisonError::into_inner))?;
        let (Some(title), Some(body)) = (worded("title"), worded("body")) else {
            tracing::error!(
                card_type = cloud_machine::CARD_TYPE,
                "card refused: unregistered wording"
            );
            return None;
        };
        Some(StoredNotice {
            card_id: card_id(kernel_id, raised.since_ms),
            owner_user_id: owner_user_id.to_owned(),
            session_id: String::new(),
            agent_id: format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{kernel_id}"),
            title,
            body: Some(body),
            link: None,
            priority: PersonInboxPriority::High,
            created_at_ms: raised.since_ms,
            read: false,
            seen_at_ms: raised.seen_at_ms,
            folded: 0,
        })
    }

    /// Whether `card` is this card. It keeps when it was seen; reading, snoozing or dismissing it
    /// changes nothing while the state lasts.
    fn change(&self, kernel_id: &str, card: &str, change: &InboxCardChange, now_ms: u64) -> bool {
        let mut raised = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(raised) = raised
            .as_mut()
            .filter(|raised| card_id(kernel_id, raised.since_ms) == card)
        else {
            return false;
        };
        if matches!(change, InboxCardChange::Seen {}) {
            raised.seen_at_ms.get_or_insert(now_ms);
        }
        true
    }
}

impl KernelRuntimeState {
    /// Raises this machine's card once its writer stopped, takes it away once it saves again, and
    /// tells every open Inbox of either.
    pub(crate) fn observe_saving_stopped(&self) {
        let card = self.saving_stopped_card();
        let changed = match self.durable_state_store().writer_condition() {
            DurableWriterCondition::Stopped => card.raise(unix_epoch_ms()),
            _ => card.clear(),
        };
        if changed {
            self.record_person_inbox_change();
        }
    }

    /// The card, for the person who owns this kernel and nobody else.
    pub(super) fn saving_stopped_notice(&self, account_owner: &str) -> Option<StoredNotice> {
        self.observe_saving_stopped();
        if !self.has_saving_stopped_notice(account_owner) {
            return None;
        }
        self.saving_stopped_card()
            .notice(&self.provider_login_kernel_id(), account_owner)
    }

    fn has_saving_stopped_notice(&self, account_owner: &str) -> bool {
        self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id()) == account_owner
    }

    /// The refusal of a stopped writer points to the owner's notice. Whoever else asked, such as
    /// a guest in one of this kernel's Rooms, has no such notice and is told so.
    pub(crate) fn saving_stopped_refusal_for(
        &self,
        caller: &KernelCaller,
        error: DaemonError,
    ) -> DaemonError {
        match error {
            DaemonError::LocalTransport {
                operation: "durable_state.fenced",
                message,
            } if !self.has_saving_stopped_notice(
                &self.provider_account_authority_owner_user_id(&caller_user_id(caller)),
            ) =>
            {
                DaemonError::LocalTransport {
                    operation: "durable_state.fenced_for_guest",
                    message,
                }
            }
            error => error,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_stands_once_and_goes_when_the_kernel_saves_again() {
        let card = SavingStoppedCard::default();
        assert!(card.raise(5));
        assert!(!card.raise(6), "raised once");
        let shown = card.notice("k1", "me").unwrap();
        assert_eq!(shown.card_id, "kernel-presence:k1:saving_stopped:5");
        assert!(is_card(&shown.card_id) && !is_card("kernel-presence:k1:degraded:5"));
        let body = shown.body.unwrap().to_lowercase();
        assert!(!body.contains("restart"), "no promise: {body}");

        assert!(card.clear(), "it goes once the kernel saves again");
        assert!(!card.clear() && card.notice("k1", "me").is_none());
    }
}
