// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 682: what a kernel can tell its owner about the kernels of the owner, itself included.
//!
//! A change about another kernel comes from this kernel's own remote-inventory projection; a
//! change about this kernel (its relay link, a wedge it cannot heal) is reported by this kernel
//! while it still can. Cloud produces none of it.
use serde::Serialize;

mod ledger;

pub use ledger::KernelPresenceLedger;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelPresenceEvent {
    /// Another kernel left the relay's list.
    Offline,
    /// Another kernel is in the relay's list again.
    Online,
    /// Another kernel is in the list as a new process.
    Restarted,
    /// This kernel lost its relay link: it cannot tell anything about the others until it is back.
    RelayLinkLost,
    RelayLinkRestored,
    /// One operation holds this kernel and nothing would start it again.
    Degraded,
    Recovered,
}

impl KernelPresenceEvent {
    fn name(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Online => "online",
            Self::Restarted => "restarted",
            Self::RelayLinkLost => "relay_link_lost",
            Self::RelayLinkRestored => "relay_link_restored",
            Self::Degraded => "degraded",
            Self::Recovered => "recovered",
        }
    }
}

/// One change, as the kernel that saw it tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelPresenceChange {
    pub event: KernelPresenceEvent,
    /// The kernel the change is about.
    pub kernel_id: String,
    pub kernel_name: Option<String>,
    /// When this kernel saw the change.
    pub at_ms: u64,
    /// Since when the reported state holds, as far as this kernel can tell: an offline kernel was
    /// last seen then, a restarted one booted then; otherwise the moment of the change.
    pub since_ms: u64,
}

/// The words of an occurrence: the notification's output message is this, as JSON.
#[derive(Serialize)]
struct KernelPresenceMessage<'a> {
    title: String,
    event: KernelPresenceEvent,
    kernel_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kernel_name: Option<&'a str>,
    at_ms: u64,
    since_ms: u64,
}

impl KernelPresenceChange {
    /// One state of one kernel is one occurrence, however often it is seen.
    pub fn occurrence_id(&self) -> String {
        format!("{}:{}:{}", self.kernel_id, self.event.name(), self.since_ms)
    }

    pub fn title(&self) -> String {
        let kernel = self.kernel_name.as_deref().unwrap_or(&self.kernel_id);
        match self.event {
            KernelPresenceEvent::Offline => format!("{kernel} went offline"),
            KernelPresenceEvent::Online => format!("{kernel} is back online"),
            KernelPresenceEvent::Restarted => format!("{kernel} restarted"),
            KernelPresenceEvent::RelayLinkLost => {
                "This kernel lost its relay link; it cannot see the other kernels".into()
            }
            KernelPresenceEvent::RelayLinkRestored => "This kernel's relay link is back".into(),
            KernelPresenceEvent::Degraded => {
                "This kernel is degraded: one of its operations does not finish".into()
            }
            KernelPresenceEvent::Recovered => "This kernel is no longer degraded".into(),
        }
    }

    pub fn message(&self) -> String {
        serde_json::to_string(&KernelPresenceMessage {
            title: self.title(),
            event: self.event,
            kernel_id: &self.kernel_id,
            kernel_name: self.kernel_name.as_deref(),
            at_ms: self.at_ms,
            since_ms: self.since_ms,
        })
        .expect("a kernel presence message serializes")
    }
}

/// A kernel as a live list of the owner's kernels holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedKernel {
    pub kernel_id: String,
    pub machine_id: String,
    pub name: Option<String>,
    /// The start of its process as the relay tells it; none when the relay does not say.
    pub started_at_ms: Option<u64>,
}

impl From<&chariox_relay::protocol::RelayKernelPresence> for ListedKernel {
    fn from(kernel: &chariox_relay::protocol::RelayKernelPresence) -> Self {
        Self {
            kernel_id: kernel.kernel_id.clone(),
            machine_id: kernel.machine_id.clone(),
            name: kernel
                .relay_alias
                .clone()
                .or_else(|| kernel.kernel_alias.clone()),
            started_at_ms: kernel.kernel_started_at_ms,
        }
    }
}

/// One thing this kernel saw of its owner's kernels or of itself. Whether it is a change is
/// decided against what the presence source last told (`KernelPresenceLedger`), not where it
/// was seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelPresenceSeen {
    /// A live list of the owner's other kernels replaced the one before it.
    List {
        kernels: Vec<ListedKernel>,
        at_ms: u64,
        /// The pass began over this kernel's own relay link, after it came up; otherwise it
        /// asked over a socket of its own (no link yet, or a link that is down).
        over_own_link: bool,
    },
    /// The owner removed this machine: its kernels' absence from the next list is no news.
    MachineRemoved { machine_id: String },
    /// The projection gave up its live list: this kernel's relay link is down, or not up yet.
    /// The lists until the first one over the link once it is back may come before the others
    /// are back (a relay that restarted lists each kernel as it registers again), so they tell
    /// no kernel offline.
    Remembered,
    /// This kernel's relay link is up, or down after it was up.
    RelayLink { connected: bool, at_ms: u64 },
    /// One operation holds this kernel and nothing would start it again, or that ended.
    /// `since_ms` is when the hold began, or when it ended.
    Degraded {
        degraded: bool,
        since_ms: u64,
        at_ms: u64,
    },
}

/// What this kernel saw that its presence source has not compared yet. Reporting never waits: the
/// wedge watchdog reports from its own thread while the runtime may be what stopped.
#[derive(Clone, Default)]
pub struct KernelPresenceFeed {
    pending: std::sync::Arc<std::sync::Mutex<Vec<(u64, KernelPresenceSeen)>>>,
    generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    reported: std::sync::Arc<tokio::sync::Notify>,
}

/// What is kept while nothing reads the feed (a stopped runtime, a kernel that serves no
/// clients); the oldest go first.
pub const MAX_PENDING: usize = 256;

impl KernelPresenceFeed {
    /// Adds what was seen, in order, and wakes the reader.
    pub fn report(&self, seen: impl IntoIterator<Item = KernelPresenceSeen>) {
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let generation = self.generation.load(std::sync::atomic::Ordering::Acquire);
            pending.extend(seen.into_iter().map(|item| (generation, item)));
            let over = pending.len().saturating_sub(MAX_PENDING);
            pending.drain(..over);
        }
        self.reported.notify_one();
    }

    /// Retires any queued machine-list presence from a signed-out Cloud directory, keeping only
    /// local kernel health (`Degraded`), advances the generation fence so an entry already taken
    /// by the follower cannot repopulate the cleared ledger, and wakes the reader.
    pub fn retire_cloud_directory(&self) -> u64 {
        let next_generation = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = self
                .generation
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                + 1;
            pending.retain_mut(|(generation, item)| {
                if matches!(item, KernelPresenceSeen::Degraded { .. }) {
                    *generation = next;
                    true
                } else {
                    false
                }
            });
            next
        };
        self.reported.notify_one();
        next_generation
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn generation_counter(&self) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
        self.generation.clone()
    }

    pub fn take(&self) -> Vec<KernelPresenceSeen> {
        self.take_tagged()
            .into_iter()
            .map(|(_, seen)| seen)
            .collect()
    }

    pub fn take_tagged(&self) -> Vec<(u64, KernelPresenceSeen)> {
        std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Returns once something was reported since the last return.
    pub async fn reported(&self) {
        self.reported.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_occurrence_is_one_state_of_one_kernel_and_its_message_names_it() {
        let change = KernelPresenceChange {
            event: KernelPresenceEvent::Offline,
            kernel_id: "kernel-b".into(),
            kernel_name: Some("studio".into()),
            at_ms: 20,
            since_ms: 10,
        };
        assert_eq!(change.occurrence_id(), "kernel-b:offline:10");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&change.message()).unwrap(),
            serde_json::json!({
                "title": "studio went offline",
                "event": "offline",
                "kernel_id": "kernel-b",
                "kernel_name": "studio",
                "at_ms": 20,
                "since_ms": 10,
            })
        );
        // The line an agent's prompt quotes starts with the title.
        assert!(change
            .message()
            .starts_with(r#"{"title":"studio went offline","event":"offline""#));
        let own = KernelPresenceChange {
            event: KernelPresenceEvent::RelayLinkLost,
            kernel_id: "kernel-a".into(),
            kernel_name: None,
            at_ms: 5,
            since_ms: 5,
        };
        assert_eq!(own.occurrence_id(), "kernel-a:relay_link_lost:5");
        assert!(!own.message().contains("kernel_name"));
    }

    #[tokio::test]
    async fn the_feed_keeps_the_order_wakes_its_reader_and_drops_the_oldest_when_unread() {
        let feed = KernelPresenceFeed::default();
        let seen = |at_ms: u64| KernelPresenceSeen::Degraded {
            degraded: true,
            since_ms: at_ms,
            at_ms,
        };
        // Reported from a thread that never waits; the reader is woken though it was not waiting yet.
        let reporter = feed.clone();
        std::thread::spawn(move || reporter.report([seen(1), seen(2)]))
            .join()
            .unwrap();
        feed.reported().await;
        assert_eq!(feed.take(), [seen(1), seen(2)]);
        assert!(feed.take().is_empty());
        feed.report((0..MAX_PENDING as u64 + 3).map(seen));
        let kept = feed.take();
        assert_eq!(kept.len(), MAX_PENDING);
        assert_eq!(kept[0], seen(3));
    }

    #[test]
    fn row_2078_retire_cloud_directory_drops_machine_lists_keeps_degraded_and_advances_generation()
    {
        let feed = KernelPresenceFeed::default();
        assert_eq!(feed.generation(), 0);
        let degraded = KernelPresenceSeen::Degraded {
            degraded: true,
            since_ms: 10,
            at_ms: 10,
        };
        feed.report([
            KernelPresenceSeen::List {
                kernels: vec![ListedKernel {
                    kernel_id: "kernel-b".into(),
                    machine_id: "machine-b".into(),
                    name: Some("Alice Work Mac".into()),
                    started_at_ms: None,
                }],
                at_ms: 5,
                over_own_link: true,
            },
            KernelPresenceSeen::Remembered,
            degraded.clone(),
            KernelPresenceSeen::MachineRemoved {
                machine_id: "machine-b".into(),
            },
        ]);
        let next_gen = feed.retire_cloud_directory();
        assert_eq!(next_gen, 1);
        assert_eq!(feed.generation(), 1);
        assert_eq!(feed.take_tagged(), vec![(1, degraded)]);
    }
}
