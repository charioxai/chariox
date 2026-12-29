// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What a client's device panels follow: each area of the machine, and the list of areas
//! itself. A follower runs for an area only while a client watches it, and says no more than
//! "this changed": whoever watches reads the area again and sees what did. Plain machinery, on
//! every system; what is followed for each area is the device services' own knowledge.
use crate::local::DeviceArea;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

/// An area says it changed at most once in this long: the first change at once, the ones that
/// follow within it together at its end.
const COALESCE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Followed {
    /// Which areas this machine has.
    Areas,
    Area(DeviceArea),
    /// The phone's own address book.
    AddressBook,
}

impl Followed {
    const COUNT: usize = DeviceArea::ALL.len() + 2;

    fn index(self) -> usize {
        match self {
            Self::Areas => 0,
            Self::Area(area) => {
                1 + DeviceArea::ALL
                    .iter()
                    .position(|known| *known == area)
                    .expect("every area is listed")
            }
            Self::AddressBook => 1 + DeviceArea::ALL.len(),
        }
    }
}

/// How a follower says that what it follows changed. Changes said in a burst count as one.
#[derive(Clone)]
pub struct Tell(mpsc::Sender<()>);

impl Tell {
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn from_sender(sender: mpsc::Sender<()>) -> Self {
        Self(sender)
    }

    pub fn changed(&self) {
        // A full queue already holds a change that is not yet passed on.
        let _ = self.0.try_send(());
    }
}

/// A running follower; it stops when the last watch of it is dropped.
struct Following {
    tell: Tell,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Following {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Slot {
    /// Counts the changes said for this slot.
    changes: watch::Sender<u64>,
    following: Mutex<Weak<Following>>,
}

pub struct Panels {
    /// When this kernel started: with a slot's count it marks a state no other run shares.
    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    started_at_ms: u64,
    slots: [Slot; Followed::COUNT],
}

impl Panels {
    pub fn new() -> Self {
        Self {
            #[cfg(all(
                any(test, feature = "test-support"),
                target_os = "linux",
                not(chariox_device_unsupported)
            ))]
            started_at_ms: crate::session::unix_epoch_ms(),
            slots: std::array::from_fn(|_| Slot {
                changes: watch::channel(0).0,
                following: Mutex::new(Weak::new()),
            }),
        }
    }

    /// Follows `followed` for as long as the returned watch lives. The first watch starts
    /// `source`, which says each change it sees; a later one shares the follower that runs.
    pub fn follow<S, F>(&self, followed: Followed, source: S) -> PanelWatch
    where
        S: FnOnce(Tell) -> F,
        F: Future<Output = ()> + Send + 'static,
    {
        let slot = &self.slots[followed.index()];
        let mut running = slot
            .following
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let following = running.upgrade().unwrap_or_else(|| {
            // Nobody followed until now, so anything may have changed since: the count moves
            // before this watch reads it, and a mark taken earlier is no longer the mark.
            slot.changes.send_modify(|count| *count += 1);
            let (said, mut heard) = mpsc::channel(1);
            let tell = Tell(said);
            let source = source(tell.clone());
            let changes = slot.changes.clone();
            let task = tokio::spawn(async move {
                let pass_on = async {
                    let mut last: Option<Instant> = None;
                    while heard.recv().await.is_some() {
                        if let Some(last) = last {
                            tokio::time::sleep_until(last + COALESCE).await;
                        }
                        // What was said while waiting is part of this one.
                        let _ = heard.try_recv();
                        changes.send_modify(|count| *count += 1);
                        last = Some(Instant::now());
                    }
                };
                // A source that ended (no bus, no backlight) leaves the changes made through
                // the kernel to be passed on.
                tokio::join!(source, pass_on);
            });
            let following = Arc::new(Following { tell, task });
            *running = Arc::downgrade(&following);
            following
        });
        PanelWatch {
            changes: slot.changes.subscribe(),
            _following: following,
        }
    }

    /// A change of `followed` made through the kernel itself, which its follower may not see.
    pub fn tell(&self, followed: Followed) {
        let running = self.slots[followed.index()]
            .following
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        if let Some(following) = running {
            following.tell.changed();
        }
    }

    /// As `tell`, for what a person watches while they act, such as the level of their own voice: every change is
    /// passed on when it is said. Whoever says them sets how often.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    pub fn tell_at_once(&self, followed: Followed) {
        let slot = &self.slots[followed.index()];
        let watched = slot
            .following
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .strong_count()
            > 0;
        if watched {
            slot.changes.send_modify(|count| *count += 1);
        }
    }

    /// A mark of `followed` that moves with every change said for it and is never the mark of
    /// another run of the kernel.
    #[cfg(all(
        any(test, feature = "test-support"),
        target_os = "linux",
        not(chariox_device_unsupported)
    ))]
    pub fn mark(&self, followed: Followed) -> String {
        let count = *self.slots[followed.index()].changes.borrow();
        format!("{}-{count}", self.started_at_ms)
    }
}

/// One client's watch of a followed area.
pub struct PanelWatch {
    changes: watch::Receiver<u64>,
    _following: Arc<Following>,
}

impl PanelWatch {
    /// Waits for the next change said since this watch was made or last waited.
    pub async fn changed(&mut self) {
        if self.changes.changed().await.is_err() {
            // The device services are gone with the kernel; nothing changes any more.
            std::future::pending::<()>().await;
        }
    }
}
