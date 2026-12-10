//! Row 682: what this kernel can tell about the presence of its owner's kernels from its own
//! relay link and the lists that link brings.
use crate::runtime::kernel_presence::{KernelPresenceChange, KernelPresenceEvent};

#[derive(Debug, Clone, Default)]
pub(super) struct KernelPresenceLedger {
    /// Whether this kernel's relay link was ever up: a kernel that never connected lost nothing.
    link_was_up: bool,
    /// Since when the link is down, while it is.
    link_lost_at_ms: Option<u64>,
}

impl KernelPresenceLedger {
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
