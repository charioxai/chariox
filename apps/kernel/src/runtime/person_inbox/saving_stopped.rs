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
    /// The kernel knows that a restart clears the stop: only then the card offers one.
    restart_clears: bool,
    seen_at_ms: Option<u64>,
}

/// The one card of this process, once its writer stopped.
#[derive(Debug, Default)]
pub(crate) struct SavingStoppedCard(Mutex<Option<Raised>>);

/// The clients tell the two cards apart by the id alone: the one of a stop that a restart clears
/// gets the button for it.
fn card_id(kernel_id: &str, raised: &Raised) -> String {
    let state = if raised.restart_clears {
        "saving_stopped_restart"
    } else {
        "saving_stopped"
    };
    format!(
        "{KERNEL_PRESENCE_NOTICE_PREFIX}{kernel_id}:{state}:{}",
        raised.since_ms
    )
}

/// Whether `card` is the notice of a kernel that can no longer save.
pub(super) fn is_card(card: &str) -> bool {
    card.starts_with(KERNEL_PRESENCE_NOTICE_PREFIX)
        && (card.contains(":saving_stopped:") || card.contains(":saving_stopped_restart:"))
}

fn worded(part: &str) -> Option<String> {
    crate::session::runtime_card_copy(
        cloud_machine::CARD_TYPE,
        &format!("kernel_saving_stopped_{part}"),
    )
    .map(str::to_owned)
}

impl SavingStoppedCard {
    /// Raises the card the first time the writer is seen stopped, and words it anew when what is
    /// known about a restart changes. True when an open Inbox has something new to show.
    fn raise(&self, now_ms: u64, restart_clears: bool) -> bool {
        let mut raised = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match raised.as_mut() {
            Some(raised) if raised.restart_clears == restart_clears => false,
            Some(raised) => {
                raised.restart_clears = restart_clears;
                true
            }
            None => {
                *raised = Some(Raised {
                    since_ms: now_ms,
                    restart_clears,
                    seen_at_ms: None,
                });
                true
            }
        }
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
        let body = if raised.restart_clears {
            "restart_body"
        } else {
            "body"
        };
        let (Some(title), Some(body)) = (worded("title"), worded(body)) else {
            tracing::error!(
                card_type = cloud_machine::CARD_TYPE,
                "card refused: unregistered wording"
            );
            return None;
        };
        Some(StoredNotice {
            card_id: card_id(kernel_id, &raised),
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
            .filter(|raised| card_id(kernel_id, raised) == card)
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
        let (card, store) = (self.saving_stopped_card(), self.durable_state_store());
        let changed = match store.writer_condition() {
            DurableWriterCondition::Stopped => {
                card.raise(unix_epoch_ms(), store.restart_clears_stop())
            }
            _ => card.clear(),
        };
        if changed {
            self.record_person_inbox_change();
        }
    }

    /// The card, for the person who owns this kernel and nobody else.
    pub(super) fn saving_stopped_notice(&self, account_owner: &str) -> Option<StoredNotice> {
        self.observe_saving_stopped();
        if self.provider_account_authority_owner_user_id(&self.kernel_owner_user_id())
            != account_owner
        {
            return None;
        }
        self.saving_stopped_card()
            .notice(&self.provider_login_kernel_id(), account_owner)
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
    fn only_a_stop_that_a_restart_clears_offers_a_restart() {
        let card = SavingStoppedCard::default();
        assert!(card.raise(5, false));
        assert!(!card.raise(6, false), "raised once");
        let plain = card.notice("k1", "me").unwrap();
        assert_eq!(plain.card_id, "kernel-presence:k1:saving_stopped:5");
        assert_eq!(plain.body, worded("body"));
        assert!(!plain.body.unwrap().contains("Restart"), "no promise");

        assert!(card.raise(7, true), "an open Inbox is told");
        let cleared = card.notice("k1", "me").unwrap();
        assert_eq!(
            cleared.card_id,
            "kernel-presence:k1:saving_stopped_restart:5"
        );
        assert_eq!(cleared.body, worded("restart_body"));
        assert!(is_card(&plain.card_id) && is_card(&cleared.card_id));
        assert!(!is_card("kernel-presence:k1:degraded:5"));

        assert!(card.clear(), "it goes once the kernel saves again");
        assert!(!card.clear() && card.notice("k1", "me").is_none());
    }
}
