// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 682: what this kernel's presence source last told. It is kept durably beside the records
//! and written with them, so a change is whatever differs from it: across a restart of this
//! kernel, and after a write that failed.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{KernelPresenceChange, KernelPresenceEvent, KernelPresenceSeen, ListedKernel};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ToldKernel {
    machine_id: String,
    name: Option<String>,
    /// The start of its process as the relay last told it; none when the relay did not say.
    started_at_ms: Option<u64>,
    /// The last list that held it.
    last_seen_ms: u64,
    /// False once a list came without it: it was told offline, and is told online when a list
    /// holds it again.
    online: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelPresenceLedger {
    /// The owner this kernel was enrolled for when it was told: the kernels of its lists are
    /// that owner's, so another owner starts from nothing.
    owner: String,
    /// Every kernel a list held. A kernel no list held before joins silently, so the first list
    /// this kernel ever compares tells nothing.
    kernels: BTreeMap<String, ToldKernel>,
    /// Since when this kernel's relay link is down, once that was told. Lists may still come
    /// meanwhile, asked over a socket of their own; `settling` keeps them from telling absences.
    link_lost_at_ms: Option<u64>,
    /// Since when this kernel is degraded, once that was told.
    degraded_since_ms: Option<u64>,
    /// The projection gave up its live list, and no list over this kernel's link came since: a
    /// list tells no absence.
    settling: bool,
}

impl KernelPresenceLedger {
    /// The ledger as it was stored for `owner`, the owner this kernel is enrolled for now. None
    /// was stored before the source told anything; one stored for another owner tells nothing
    /// about this one's kernels. A stored ledger this kernel cannot read is replaced: what it
    /// told is unknown. In each case the kernels of the next list join silently.
    pub fn from_stored(stored: Option<&str>, owner: &str) -> Self {
        let fresh = || Self {
            owner: owner.to_owned(),
            ..Self::default()
        };
        let Some(stored) = stored else {
            return fresh();
        };
        match serde_json::from_str::<Self>(stored) {
            Ok(ledger) if ledger.owner == owner => ledger,
            Ok(_) => fresh(),
            Err(error) => {
                tracing::warn!(%error, "what kernel presence last told cannot be read; it starts again from the next list");
                fresh()
            }
        }
    }

    pub fn stored(&self) -> String {
        serde_json::to_string(self).expect("a kernel presence ledger serializes")
    }

    /// The owner recorded in a stored ledger JSON string, or `None` if it cannot be parsed.
    pub fn stored_owner(stored: &str) -> Option<String> {
        serde_json::from_str::<Self>(stored)
            .ok()
            .map(|ledger| ledger.owner)
    }

    /// What `seen` changes against what was told last; the ledger then holds what is told now.
    /// `kernel_id` is this kernel.
    pub fn apply(
        &mut self,
        kernel_id: &str,
        seen: &KernelPresenceSeen,
    ) -> Vec<KernelPresenceChange> {
        let own = |event, at_ms, since_ms| KernelPresenceChange {
            event,
            kernel_id: kernel_id.into(),
            kernel_name: None,
            at_ms,
            since_ms,
        };
        match *seen {
            KernelPresenceSeen::List {
                ref kernels,
                at_ms,
                over_own_link,
            } => self.listed(kernels, at_ms, over_own_link),
            KernelPresenceSeen::Remembered => {
                self.settling = true;
                Vec::new()
            }
            KernelPresenceSeen::MachineRemoved { ref machine_id } => {
                self.kernels
                    .retain(|_, told| &told.machine_id != machine_id);
                Vec::new()
            }
            // One loss is told once, and its end once.
            KernelPresenceSeen::RelayLink {
                connected: true,
                at_ms,
            } => self
                .link_lost_at_ms
                .take()
                .map(|_| own(KernelPresenceEvent::RelayLinkRestored, at_ms, at_ms))
                .into_iter()
                .collect(),
            KernelPresenceSeen::RelayLink {
                connected: false,
                at_ms,
            } => {
                if self.link_lost_at_ms.is_some() {
                    return Vec::new();
                }
                self.link_lost_at_ms = Some(at_ms);
                vec![own(KernelPresenceEvent::RelayLinkLost, at_ms, at_ms)]
            }
            KernelPresenceSeen::Degraded {
                degraded,
                since_ms,
                at_ms,
            } => {
                if self.degraded_since_ms.is_some() == degraded {
                    return Vec::new();
                }
                self.degraded_since_ms = degraded.then_some(since_ms);
                let event = if degraded {
                    KernelPresenceEvent::Degraded
                } else {
                    KernelPresenceEvent::Recovered
                };
                vec![own(event, at_ms, since_ms)]
            }
        }
    }

    /// What was told and has not ended: each kernel told offline, this kernel's lost link, this
    /// kernel degraded; each as the change that told it. `kernel_id` is this kernel.
    pub fn standing(&self, kernel_id: &str) -> Vec<KernelPresenceChange> {
        let own = |event, since_ms| KernelPresenceChange {
            event,
            kernel_id: kernel_id.into(),
            kernel_name: None,
            at_ms: since_ms,
            since_ms,
        };
        self.kernels
            .iter()
            .filter(|(_, told)| !told.online)
            .map(|(id, told)| KernelPresenceChange {
                event: KernelPresenceEvent::Offline,
                kernel_id: id.clone(),
                kernel_name: told.name.clone(),
                at_ms: told.last_seen_ms,
                since_ms: told.last_seen_ms,
            })
            .chain(
                self.link_lost_at_ms
                    .map(|since| own(KernelPresenceEvent::RelayLinkLost, since)),
            )
            .chain(
                self.degraded_since_ms
                    .map(|since| own(KernelPresenceEvent::Degraded, since)),
            )
            .collect()
    }

    fn listed(
        &mut self,
        listed: &[ListedKernel],
        now_ms: u64,
        over_own_link: bool,
    ) -> Vec<KernelPresenceChange> {
        let mut changes = Vec::new();
        // After the live list was given up, the lists asked over a socket of this kernel's own
        // and the first one over its link once it is back tell returns and restarts only: a
        // kernel they lack may not have registered again yet. The next list over the link tells
        // it offline, since the last list that held it.
        let settling = self.settling;
        self.settling &= !over_own_link;
        for (kernel_id, told) in self.kernels.iter_mut().filter(|_| !settling) {
            if told.online && !listed.iter().any(|kernel| &kernel.kernel_id == kernel_id) {
                told.online = false;
                changes.push(KernelPresenceChange {
                    event: KernelPresenceEvent::Offline,
                    kernel_id: kernel_id.clone(),
                    kernel_name: told.name.clone(),
                    at_ms: now_ms,
                    since_ms: told.last_seen_ms,
                });
            }
        }
        for kernel in listed {
            // A kernel no list held before is new to this kernel, not back: it joins silently.
            let before = self.kernels.get(&kernel.kernel_id);
            // Still listed, as another process: one restart, never an offline and an online.
            let restarted = before
                .filter(|told| told.online)
                .and_then(|told| told.started_at_ms.zip(kernel.started_at_ms))
                .filter(|(was, now)| was != now)
                .map(|(_, started)| (KernelPresenceEvent::Restarted, started));
            let returned = before
                .filter(|told| !told.online)
                .map(|_| (KernelPresenceEvent::Online, now_ms));
            if let Some((event, since_ms)) = restarted.or(returned) {
                changes.push(KernelPresenceChange {
                    event,
                    kernel_id: kernel.kernel_id.clone(),
                    kernel_name: kernel.name.clone(),
                    at_ms: now_ms,
                    since_ms,
                });
            }
            // A list of a relay that does not tell the start keeps the start already known.
            let started_at_ms = kernel
                .started_at_ms
                .or(before.and_then(|told| told.started_at_ms));
            self.kernels.insert(
                kernel.kernel_id.clone(),
                ToldKernel {
                    machine_id: kernel.machine_id.clone(),
                    name: kernel.name.clone(),
                    started_at_ms,
                    last_seen_ms: now_ms,
                    online: true,
                },
            );
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: &str = "kernel-a";

    fn kernel(id: &str, name: &str) -> ListedKernel {
        ListedKernel {
            kernel_id: id.into(),
            machine_id: format!("machine-{id}"),
            name: Some(name.into()),
            started_at_ms: None,
        }
    }

    /// A list over this kernel's own relay link.
    fn list(
        ledger: &mut KernelPresenceLedger,
        kernels: &[ListedKernel],
        at_ms: u64,
    ) -> Vec<(KernelPresenceEvent, String, u64, u64)> {
        list_over(ledger, kernels, at_ms, true)
    }

    fn list_over(
        ledger: &mut KernelPresenceLedger,
        kernels: &[ListedKernel],
        at_ms: u64,
        over_own_link: bool,
    ) -> Vec<(KernelPresenceEvent, String, u64, u64)> {
        ledger
            .apply(
                OWN,
                &KernelPresenceSeen::List {
                    kernels: kernels.to_vec(),
                    at_ms,
                    over_own_link,
                },
            )
            .into_iter()
            .map(|change| {
                (
                    change.event,
                    change.kernel_name.unwrap(),
                    change.at_ms,
                    change.since_ms,
                )
            })
            .collect()
    }

    fn link(
        ledger: &mut KernelPresenceLedger,
        connected: bool,
        at_ms: u64,
    ) -> Vec<KernelPresenceChange> {
        ledger.apply(OWN, &KernelPresenceSeen::RelayLink { connected, at_ms })
    }

    #[test]
    fn a_kernel_that_leaves_the_list_is_offline_once_and_online_once_when_it_returns() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        // Nothing was told yet, and a kernel no list held before joins silently.
        assert!(list(&mut ledger, std::slice::from_ref(&b), 10).is_empty());
        assert!(list(&mut ledger, &[b.clone(), c.clone()], 20).is_empty());
        // Gone: offline since the last list that held it, told once however long it stays away.
        assert_eq!(
            list(&mut ledger, std::slice::from_ref(&c), 30),
            [(KernelPresenceEvent::Offline, "studio".to_string(), 30, 20)]
        );
        assert!(list(&mut ledger, std::slice::from_ref(&c), 40).is_empty());
        assert_eq!(
            list(&mut ledger, &[b.clone(), c.clone()], 50),
            [(KernelPresenceEvent::Online, "studio".to_string(), 50, 50)]
        );
        assert!(list(&mut ledger, &[b, c], 60).is_empty());
    }

    fn started(mut kernel: ListedKernel, at_ms: u64) -> ListedKernel {
        kernel.started_at_ms = Some(at_ms);
        kernel
    }

    #[test]
    fn a_kernel_listed_as_a_new_process_restarted_once() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        list(&mut ledger, &[started(b.clone(), 100), c.clone()], 10);
        // Between two lists the kernel went away and came back as a new process: one restart,
        // since its new start, and neither an offline nor an online.
        assert_eq!(
            list(&mut ledger, &[started(b.clone(), 200), c.clone()], 20),
            [(
                KernelPresenceEvent::Restarted,
                "studio".to_string(),
                20,
                200
            )]
        );
        assert!(list(&mut ledger, &[started(b.clone(), 200), c.clone()], 30).is_empty());
        // A relay that does not tell the start says nothing about restarts, and forgets none.
        assert!(list(&mut ledger, &[b.clone(), c.clone()], 40).is_empty());
        assert!(list(&mut ledger, &[started(b.clone(), 200), c.clone()], 50).is_empty());
        assert_eq!(
            list(&mut ledger, &[started(b.clone(), 300), c.clone()], 60),
            [(
                KernelPresenceEvent::Restarted,
                "studio".to_string(),
                60,
                300
            )]
        );
        // A kernel told offline that returns as a new process is online: its absence was told.
        list(&mut ledger, std::slice::from_ref(&c), 70);
        assert_eq!(
            list(&mut ledger, &[started(b, 400), c], 80),
            [(KernelPresenceEvent::Online, "studio".to_string(), 80, 80)]
        );
    }

    #[test]
    fn the_first_list_after_a_link_loss_is_compared_with_the_last_one_before_it() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        list(&mut ledger, &[b.clone(), c.clone()], 10);
        link(&mut ledger, false, 20);
        link(&mut ledger, true, 40);
        // The kernel that really went away meanwhile is told once, the one still there is not
        // told at all.
        assert_eq!(
            list(&mut ledger, std::slice::from_ref(&b), 50),
            [(KernelPresenceEvent::Offline, "laptop".to_string(), 50, 10)]
        );
        assert!(list(&mut ledger, &[b], 60).is_empty());
    }

    #[test]
    fn the_first_list_after_the_live_list_was_given_up_tells_no_absence() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        list(&mut ledger, &[b.clone(), c.clone()], 10);
        ledger.apply(OWN, &KernelPresenceSeen::Remembered);
        ledger.apply(OWN, &KernelPresenceSeen::Remembered);
        // Lists asked over a socket of this kernel's own while its link is down end nothing.
        assert!(list_over(&mut ledger, &[], 15, false).is_empty());
        assert!(list_over(&mut ledger, std::slice::from_ref(&b), 17, false).is_empty());
        assert!(list(&mut ledger, std::slice::from_ref(&b), 20).is_empty());
        // Still away at the next list: offline since the last list that held it.
        assert_eq!(
            list(&mut ledger, std::slice::from_ref(&b), 30),
            [(KernelPresenceEvent::Offline, "laptop".to_string(), 30, 10)]
        );
        // A return is told by the first list all the same.
        ledger.apply(OWN, &KernelPresenceSeen::Remembered);
        assert_eq!(
            list(&mut ledger, &[b, c], 40),
            [(KernelPresenceEvent::Online, "laptop".to_string(), 40, 40)]
        );
    }

    #[test]
    fn a_removed_machines_kernels_are_forgotten_not_offline() {
        let mut ledger = KernelPresenceLedger::default();
        list(&mut ledger, &[kernel("b", "studio")], 10);
        ledger.apply(
            OWN,
            &KernelPresenceSeen::MachineRemoved {
                machine_id: "machine-b".into(),
            },
        );
        assert!(list(&mut ledger, &[], 20).is_empty());
    }

    #[test]
    fn a_link_loss_is_told_once_and_its_end_once() {
        let mut ledger = KernelPresenceLedger::default();
        let mut events = |links: &[bool]| {
            links
                .iter()
                .enumerate()
                .flat_map(|(at, connected)| link(&mut ledger, *connected, at as u64))
                .map(|change| change.event)
                .collect::<Vec<_>>()
        };
        // A link that is up restores nothing.
        assert!(events(&[true, true]).is_empty());
        assert_eq!(
            events(&[false, false, true, true, false]),
            [
                KernelPresenceEvent::RelayLinkLost,
                KernelPresenceEvent::RelayLinkRestored,
                KernelPresenceEvent::RelayLinkLost,
            ]
        );
        let mut ledger = KernelPresenceLedger::default();
        let lost = link(&mut ledger, false, 7).remove(0);
        assert_eq!(lost.occurrence_id(), "kernel-a:relay_link_lost:7");
        assert_eq!((lost.at_ms, lost.since_ms), (7, 7));
    }

    #[test]
    fn what_stands_is_what_was_told_and_has_not_ended() {
        let mut ledger = KernelPresenceLedger::default();
        let degraded = |degraded, since_ms| KernelPresenceSeen::Degraded {
            degraded,
            since_ms,
            at_ms: since_ms,
        };
        let standing = |ledger: &KernelPresenceLedger| {
            ledger
                .standing(OWN)
                .iter()
                .map(KernelPresenceChange::occurrence_id)
                .collect::<Vec<_>>()
        };
        list(&mut ledger, &[kernel("b", "studio")], 10);
        list(&mut ledger, &[], 20);
        link(&mut ledger, false, 30);
        ledger.apply(OWN, &degraded(true, 5));
        // Each as the occurrence that told it.
        assert_eq!(
            standing(&ledger),
            [
                "b:offline:10",
                "kernel-a:relay_link_lost:30",
                "kernel-a:degraded:5"
            ]
        );
        list(&mut ledger, &[kernel("b", "studio")], 40);
        link(&mut ledger, true, 50);
        ledger.apply(OWN, &degraded(false, 60));
        assert!(standing(&ledger).is_empty());
    }

    #[test]
    fn what_was_told_is_read_back_as_it_was_stored() {
        let mut ledger = KernelPresenceLedger::default();
        list(&mut ledger, &[started(kernel("b", "studio"), 100)], 10);
        list(&mut ledger, &[], 20);
        link(&mut ledger, false, 30);
        ledger.apply(
            OWN,
            &KernelPresenceSeen::Degraded {
                degraded: true,
                since_ms: 5,
                at_ms: 40,
            },
        );
        assert_eq!(
            KernelPresenceLedger::from_stored(Some(&ledger.stored()), ""),
            ledger
        );
        // Nothing stored, something this kernel cannot read, or what was told another owner:
        // nothing was told this one.
        let fresh = KernelPresenceLedger::from_stored(None, "owner-b");
        assert_eq!(fresh.owner, "owner-b");
        assert_eq!(
            fresh,
            KernelPresenceLedger::from_stored(Some("{"), "owner-b")
        );
        assert_eq!(
            fresh,
            KernelPresenceLedger::from_stored(Some(&ledger.stored()), "owner-b")
        );
    }
}
