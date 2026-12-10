//! Row 682: what this kernel can tell about the presence of its owner's kernels from its own
//! relay link and the lists that link brings. The ledger outlives the list it is fed from: the
//! projection drops its live kernels while this kernel's relay link is down, the ledger keeps
//! what it last saw, so the first list after the link is back is compared with the last one
//! before it went.
use std::collections::BTreeMap;

use chariox_relay::protocol::RelayKernelPresence;

use crate::runtime::kernel_presence::{KernelPresenceChange, KernelPresenceEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
struct SeenKernel {
    machine_id: String,
    name: Option<String>,
    /// The start of its process as the relay last told it; none when the relay did not say.
    started_at_ms: Option<u64>,
    /// The last list that held it.
    last_seen_ms: u64,
    /// False once a list came without it: it was reported offline, and is reported online when
    /// a list holds it again.
    online: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct KernelPresenceLedger {
    /// Every kernel a list held since this kernel started. The first list finds it empty, so
    /// that list is the baseline: it reports nothing.
    kernels: BTreeMap<String, SeenKernel>,
    /// Whether this kernel's relay link was ever up: a kernel that never connected lost nothing.
    link_was_up: bool,
    /// Since when the link is down, while it is. Until it is back this kernel cannot tell
    /// anything about the others, so no list is compared.
    link_lost_at_ms: Option<u64>,
}

fn name_of(kernel: &RelayKernelPresence) -> Option<String> {
    kernel
        .relay_alias
        .clone()
        .or_else(|| kernel.kernel_alias.clone())
}

impl KernelPresenceLedger {
    /// A live list replaced the projection's: what it changed since the list before it.
    pub(super) fn observe(
        &mut self,
        listed: &[RelayKernelPresence],
        now_ms: u64,
    ) -> Vec<KernelPresenceChange> {
        if self.link_lost_at_ms.is_some() {
            return Vec::new();
        }
        let mut changes = Vec::new();
        for (kernel_id, seen) in self.kernels.iter_mut() {
            if seen.online && !listed.iter().any(|kernel| &kernel.kernel_id == kernel_id) {
                seen.online = false;
                changes.push(KernelPresenceChange {
                    event: KernelPresenceEvent::Offline,
                    kernel_id: kernel_id.clone(),
                    kernel_name: seen.name.clone(),
                    at_ms: now_ms,
                    since_ms: seen.last_seen_ms,
                });
            }
        }
        for kernel in listed {
            let name = name_of(kernel);
            // A kernel no list held before is new to this kernel, not back: it joins silently.
            let before = self.kernels.get(&kernel.kernel_id);
            // Still listed, as another process: one restart, never an offline and an online.
            let restarted = before
                .filter(|seen| seen.online)
                .and_then(|seen| seen.started_at_ms.zip(kernel.kernel_started_at_ms))
                .filter(|(was, now)| was != now)
                .map(|(_, started)| (KernelPresenceEvent::Restarted, started));
            let returned = before
                .filter(|seen| !seen.online)
                .map(|_| (KernelPresenceEvent::Online, now_ms));
            if let Some((event, since_ms)) = restarted.or(returned) {
                changes.push(KernelPresenceChange {
                    event,
                    kernel_id: kernel.kernel_id.clone(),
                    kernel_name: name.clone(),
                    at_ms: now_ms,
                    since_ms,
                });
            }
            // A list of a relay that does not tell the start keeps the start already known.
            let started_at_ms = kernel
                .kernel_started_at_ms
                .or(before.and_then(|seen| seen.started_at_ms));
            self.kernels.insert(
                kernel.kernel_id.clone(),
                SeenKernel {
                    machine_id: kernel.machine_id.clone(),
                    name,
                    started_at_ms,
                    last_seen_ms: now_ms,
                    online: true,
                },
            );
        }
        changes
    }

    /// The owner removed this machine: its kernels' absence from the next list is no news.
    pub(super) fn forget_machine(&mut self, machine_id: &str) {
        self.kernels.retain(|_, seen| seen.machine_id != machine_id);
    }

    /// This kernel's relay link went up or down. One loss is told once, and its end once.
    pub(super) fn link_changed(
        &mut self,
        kernel_id: &str,
        connected: bool,
        now_ms: u64,
    ) -> Option<KernelPresenceChange> {
        let event = if connected {
            self.link_was_up = true;
            self.link_lost_at_ms.take()?;
            KernelPresenceEvent::RelayLinkRestored
        } else if self.link_was_up && self.link_lost_at_ms.is_none() {
            self.link_lost_at_ms = Some(now_ms);
            KernelPresenceEvent::RelayLinkLost
        } else {
            return None;
        };
        Some(KernelPresenceChange {
            event,
            kernel_id: kernel_id.into(),
            kernel_name: None,
            at_ms: now_ms,
            since_ms: now_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(id: &str, name: &str) -> RelayKernelPresence {
        RelayKernelPresence {
            kernel_id: id.into(),
            machine_id: format!("machine-{id}"),
            machine_alias: None,
            relay_alias: Some(name.into()),
            kernel_alias: None,
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "key".into(),
            local_protocol: None,
            kernel_started_at_ms: None,
        }
    }

    fn told(changes: Vec<KernelPresenceChange>) -> Vec<(KernelPresenceEvent, String, u64, u64)> {
        changes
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

    #[test]
    fn a_kernel_that_leaves_the_list_is_offline_once_and_online_once_when_it_returns() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        // The first list is the baseline, and a kernel no list held before joins silently.
        assert!(ledger.observe(&[b.clone()], 10).is_empty());
        assert!(ledger.observe(&[b.clone(), c.clone()], 20).is_empty());
        // Gone: offline since the last list that held it, told once however long it stays away.
        assert_eq!(
            told(ledger.observe(&[c.clone()], 30)),
            [(KernelPresenceEvent::Offline, "studio".to_string(), 30, 20)]
        );
        assert!(ledger.observe(&[c.clone()], 40).is_empty());
        assert_eq!(
            told(ledger.observe(&[b.clone(), c.clone()], 50)),
            [(KernelPresenceEvent::Online, "studio".to_string(), 50, 50)]
        );
        assert!(ledger.observe(&[b, c], 60).is_empty());
    }

    fn started(mut kernel: RelayKernelPresence, at_ms: u64) -> RelayKernelPresence {
        kernel.kernel_started_at_ms = Some(at_ms);
        kernel
    }

    #[test]
    fn a_kernel_listed_as_a_new_process_restarted_once() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        ledger.observe(&[started(b.clone(), 100), c.clone()], 10);
        // Between two lists the kernel went away and came back as a new process: one restart,
        // since its new start, and neither an offline nor an online.
        assert_eq!(
            told(ledger.observe(&[started(b.clone(), 200), c.clone()], 20)),
            [(KernelPresenceEvent::Restarted, "studio".to_string(), 20, 200)]
        );
        assert!(ledger
            .observe(&[started(b.clone(), 200), c.clone()], 30)
            .is_empty());
        // A relay that does not tell the start says nothing about restarts, and forgets none.
        assert!(ledger.observe(&[b.clone(), c.clone()], 40).is_empty());
        assert!(ledger
            .observe(&[started(b.clone(), 200), c.clone()], 50)
            .is_empty());
        assert_eq!(
            told(ledger.observe(&[started(b.clone(), 300), c.clone()], 60)),
            [(KernelPresenceEvent::Restarted, "studio".to_string(), 60, 300)]
        );
        // A kernel seen offline that returns as a new process is online: its absence was told.
        ledger.observe(&[c.clone()], 70);
        assert_eq!(
            told(ledger.observe(&[started(b, 400), c], 80)),
            [(KernelPresenceEvent::Online, "studio".to_string(), 80, 80)]
        );
    }

    #[test]
    fn no_list_is_compared_while_this_kernels_own_link_is_down() {
        let mut ledger = KernelPresenceLedger::default();
        let (b, c) = (kernel("b", "studio"), kernel("c", "laptop"));
        ledger.link_changed("a", true, 1);
        ledger.observe(&[b.clone(), c.clone()], 10);
        ledger.link_changed("a", false, 20);
        // A list read while the link is down says nothing: this kernel cannot tell.
        assert!(ledger.observe(&[], 30).is_empty());
        assert!(ledger.observe(&[b.clone()], 35).is_empty());
        ledger.link_changed("a", true, 40);
        // The first list after it is compared with the last one before the loss: the kernel that
        // really went away meanwhile is told once, the one still there is not told at all.
        assert_eq!(
            told(ledger.observe(&[b.clone()], 50)),
            [(KernelPresenceEvent::Offline, "laptop".to_string(), 50, 10)]
        );
        assert!(ledger.observe(&[b], 60).is_empty());
    }

    #[test]
    fn a_removed_machines_kernels_are_forgotten_not_offline() {
        let mut ledger = KernelPresenceLedger::default();
        ledger.observe(&[kernel("b", "studio")], 10);
        ledger.forget_machine("machine-b");
        assert!(ledger.observe(&[], 20).is_empty());
    }

    fn events(ledger: &mut KernelPresenceLedger, links: &[bool]) -> Vec<KernelPresenceEvent> {
        links
            .iter()
            .enumerate()
            .filter_map(|(at, connected)| ledger.link_changed("kernel-a", *connected, at as u64))
            .map(|change| change.event)
            .collect()
    }

    #[test]
    fn a_link_loss_is_told_once_and_its_end_once() {
        let mut ledger = KernelPresenceLedger::default();
        // Before the first connection nothing is lost, and the first connection restores nothing.
        assert!(events(&mut ledger, &[false, false, true, true]).is_empty());
        assert_eq!(
            events(&mut ledger, &[false, false, true, true, false]),
            [
                KernelPresenceEvent::RelayLinkLost,
                KernelPresenceEvent::RelayLinkRestored,
                KernelPresenceEvent::RelayLinkLost,
            ]
        );
        let mut ledger = KernelPresenceLedger::default();
        ledger.link_changed("kernel-a", true, 1);
        let lost = ledger.link_changed("kernel-a", false, 7).unwrap();
        assert_eq!(lost.occurrence_id(), "kernel-a:relay_link_lost:7");
        assert_eq!((lost.at_ms, lost.since_ms), (7, 7));
    }
}
