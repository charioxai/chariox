//! Row 682: what the kernel's presence source told and has not ended (another kernel of the owner
//! offline, this kernel's relay link lost, this kernel degraded) stands as an Inbox notice written
//! by the kernel, so the person sees it in every client without following the source. A notice is
//! raised when the source tells the change and goes when it tells its end. The sentence is the
//! registered copy of the card type these notices carry (`docs/runtime-card-types.json`).
use super::*;
use crate::durable_state::{KERNEL_PRESENCE_NOTICE_PREFIX, RETENTION_MS};
use crate::runtime::kernel_presence::{
    KernelPresenceChange, KernelPresenceEvent, KernelPresenceLedger,
};

/// What one comparison of the presence source changes in the Inbox.
#[derive(Debug, PartialEq)]
pub(crate) struct KernelPresencePlan {
    pub(crate) raise: Vec<StoredNotice>,
    pub(crate) clear: Vec<String>,
}

/// The registered title and body for `change`, its kernel's name in place of `{name}`; none for
/// a change that ends a state, which raises no notice.
fn sentence(change: &KernelPresenceChange) -> Option<(String, String)> {
    let key = match change.event {
        KernelPresenceEvent::Offline => "kernel_offline",
        KernelPresenceEvent::RelayLinkLost => "kernel_relay_link_lost",
        KernelPresenceEvent::Degraded => "kernel_degraded",
        KernelPresenceEvent::Online
        | KernelPresenceEvent::Restarted
        | KernelPresenceEvent::RelayLinkRestored
        | KernelPresenceEvent::Recovered => return None,
    };
    let name =
        super::cloud_machine::one_line(change.kernel_name.as_deref().unwrap_or(&change.kernel_id));
    let worded = |part: &str| {
        crate::session::runtime_card_copy(super::cloud_machine::CARD_TYPE, &format!("{key}_{part}"))
            .map(|copy| copy.replace("{name}", &name))
    };
    let (Some(title), Some(body)) = (worded("title"), worded("body")) else {
        tracing::error!(
            card_type = super::cloud_machine::CARD_TYPE,
            key,
            "card refused: unregistered wording"
        );
        return None;
    };
    Some((title, body))
}

/// What to raise and clear for `standing`, given the kernel presence cards already in the Inbox.
/// One card per change that told the state, so a state that ends and comes again is a new card;
/// a card that stays in the Inbox is never raised again, whether it was read or not. New cards
/// are raised only when `raise_new`: while somebody follows the source.
pub(crate) fn plan(
    owner_user_id: &str,
    standing: &[KernelPresenceChange],
    existing_card_ids: &BTreeSet<String>,
    now_ms: u64,
    raise_new: bool,
) -> KernelPresencePlan {
    let mut wanted = BTreeSet::new();
    let mut raise = Vec::new();
    for change in standing
        .iter()
        .filter(|change| now_ms.saturating_sub(change.since_ms) <= RETENTION_MS)
    {
        let id = format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{}", change.occurrence_id());
        wanted.insert(id.clone());
        if existing_card_ids.contains(&id) || !raise_new {
            continue;
        }
        let Some((title, body)) = sentence(change) else {
            continue;
        };
        raise.push(StoredNotice {
            card_id: id,
            owner_user_id: owner_user_id.to_owned(),
            session_id: String::new(),
            agent_id: format!("{KERNEL_PRESENCE_NOTICE_PREFIX}{}", change.kernel_id),
            title,
            body: Some(body),
            link: None,
            priority: PersonInboxPriority::High,
            created_at_ms: change.since_ms,
            read: false,
            seen_at_ms: None,
            folded: 0,
        });
    }
    let clear = existing_card_ids
        .iter()
        .filter(|id| !wanted.contains(*id))
        .cloned()
        .collect();
    KernelPresencePlan { raise, clear }
}

impl KernelRuntimeState {
    /// Raise and clear the owner's kernel presence cards for what the presence source of this
    /// kernel, `kernel_id`, tells now. A card is raised only while the source is `followed`; one
    /// raised before is kept until what it tells ends.
    pub(crate) fn reconcile_kernel_presence_notices(
        &self,
        kernel_id: &str,
        followed: bool,
    ) -> Result<(), DaemonError> {
        let enrolled = self.kernel_owner_user_id();
        let owner = self.provider_account_authority_owner_user_id(&enrolled);
        let store = self.durable_state_store();
        let told = KernelPresenceLedger::from_stored(
            store.kernel_presence_ledger()?.as_deref(),
            &enrolled,
        );
        let standing = told.standing(kernel_id);
        let now = unix_epoch_ms();
        let existing = store
            .person_inbox_state(&owner, now)?
            .notices
            .into_iter()
            .filter(StoredNotice::is_kernel_presence)
            .map(|notice| notice.card_id)
            .collect::<BTreeSet<_>>();
        let plan = plan(&owner, &standing, &existing, now, followed);
        if plan.raise.is_empty() && plan.clear.is_empty() {
            return Ok(());
        }
        for card_id in &plan.clear {
            store.remove_person_notice(&owner, card_id)?;
        }
        for notice in plan.raise {
            store.replace_person_notice(notice)?;
        }
        self.record_person_inbox_change();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn change(event: KernelPresenceEvent, since_ms: u64) -> KernelPresenceChange {
        KernelPresenceChange {
            event,
            kernel_id: "kernel-b".into(),
            kernel_name: Some("Studio\n".into()),
            at_ms: since_ms,
            since_ms,
        }
    }

    #[test]
    fn each_standing_state_is_one_card_in_registered_words_until_it_ends() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../docs/runtime-card-types.json"))
                .unwrap();
        let copy = registry
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["type"] == super::super::cloud_machine::CARD_TYPE)
            .map(|entry| &entry["copy"])
            .expect("the card type is registered");
        let worded = |key: &str, name: &str| {
            copy[key]
                .as_str()
                .unwrap_or_else(|| panic!("{key} is registered copy"))
                .replace("{name}", name)
        };
        let standing = [
            change(KernelPresenceEvent::Offline, NOW - 10),
            KernelPresenceChange {
                kernel_id: "kernel-a".into(),
                kernel_name: None,
                ..change(KernelPresenceEvent::RelayLinkLost, NOW - 5)
            },
            KernelPresenceChange {
                kernel_id: "kernel-a".into(),
                kernel_name: None,
                ..change(KernelPresenceEvent::Degraded, NOW - 3)
            },
        ];
        // Nobody follows the source: no card is raised.
        assert_eq!(
            plan("owner", &standing, &BTreeSet::new(), NOW, false),
            KernelPresencePlan {
                raise: Vec::new(),
                clear: Vec::new()
            }
        );
        let raised = plan("owner", &standing, &BTreeSet::new(), NOW, true);
        assert!(raised.clear.is_empty());
        let cards = raised
            .raise
            .iter()
            .map(|notice| {
                assert!(notice.is_kernel_presence());
                assert_eq!(notice.owner_user_id, "owner");
                (
                    notice.card_id.as_str(),
                    notice.title.clone(),
                    notice.body.clone().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            cards,
            [
                (
                    "kernel-presence:kernel-b:offline:1799999999990",
                    worded("kernel_offline_title", "Studio"),
                    worded("kernel_offline_body", "Studio"),
                ),
                (
                    "kernel-presence:kernel-a:relay_link_lost:1799999999995",
                    worded("kernel_relay_link_lost_title", "kernel-a"),
                    worded("kernel_relay_link_lost_body", "kernel-a"),
                ),
                (
                    "kernel-presence:kernel-a:degraded:1799999999997",
                    worded("kernel_degraded_title", "kernel-a"),
                    worded("kernel_degraded_body", "kernel-a"),
                ),
            ]
        );
        for (_, title, body) in &cards {
            let lower = format!("{title} {body}").to_ascii_lowercase();
            assert!(
                !lower.contains("kernel") && !lower.contains("relay"),
                "presence notice wording must stay in plain words: title={title:?} body={body:?}"
            );
        }

        // A card in the Inbox is not raised again; one whose state ended, or is past the
        // retention, goes.
        let existing = raised
            .raise
            .iter()
            .map(|notice| notice.card_id.clone())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            plan("owner", &standing, &existing, NOW, true),
            KernelPresencePlan {
                raise: Vec::new(),
                clear: Vec::new()
            }
        );
        // A card raised before is kept current with nobody following.
        let kept = plan("owner", &standing[..1], &existing, NOW, false);
        assert!(kept.raise.is_empty());
        assert_eq!(
            kept.clear,
            [
                "kernel-presence:kernel-a:degraded:1799999999997",
                "kernel-presence:kernel-a:relay_link_lost:1799999999995",
            ]
        );
        let aged = plan("owner", &standing[..1], &existing, NOW + RETENTION_MS, true);
        assert_eq!(aged.clear.len(), 3);
    }
}
