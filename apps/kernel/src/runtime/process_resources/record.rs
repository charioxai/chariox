//! The one owner of a run's processes. A run's processes are created in one
//! place (`Run`), and every path that ends, waits on or reaps them asks this
//! record: which processes are the run's, which of them an end chose, what
//! kind of end was asked for, and whether the leader may be reaped yet. No
//! path signals or reaps a run's processes on its own.
//!
//! Linux: the run is its cgroup. A whole end freezes it and writes
//! `cgroup.kill`. A selective end (a provider restart) chooses, under a
//! completed freeze, the leader and everything still descending from it, and
//! records each by PID and start, so a retry waits for and signals exactly
//! those, never a tree rebuilt from a leader PID that may be gone.
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

/// What an end of the run ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndKind {
    /// A provider restart: `leader` and what still descends from it, in any
    /// group. Jobs whose parent already left were handed off and stay.
    Selective { leader: u32 },
    /// A Stop: every process of the run.
    Whole,
}

/// What signalling one chosen member found: the one answer every end path
/// acts on (Linux `cgroup::signal_member`, macOS `containment`). Only Gone
/// removes a member; Unknown keeps it chosen and the end pending.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    /// It is still the process chosen, and the signal went to it.
    Signalled,
    /// A read confirmed it exited, or its PID names another process.
    Gone,
    /// It could not be pinned, read or signalled: it may still run.
    Unknown,
}

/// Whether what an end asked for is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndPoll {
    Pending,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    /// No end asked for.
    #[default]
    Running,
    /// A selective end asked for and nothing chosen yet: nothing signalled.
    Selecting,
    /// The members were chosen and signalled; waiting for them to go.
    Signalled,
    Ended,
}

#[derive(Default)]
struct End {
    kind: Option<EndKind>,
    /// The members a selective end chose, by PID and start.
    selection: BTreeSet<(u32, u64)>,
    phase: Phase,
}

pub(crate) struct RunRecord {
    #[cfg(target_os = "linux")]
    pub(super) domain: std::sync::Arc<super::cgroup::Domain>,
    #[cfg(target_os = "macos")]
    pub(super) group: crate::runtime::containment::RunGroup,
    end: Mutex<End>,
}

impl RunRecord {
    #[cfg(target_os = "linux")]
    pub(super) fn new(domain: super::cgroup::Domain) -> Self {
        Self {
            domain: std::sync::Arc::new(domain),
            end: Mutex::default(),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn new() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            group: Default::default(),
            end: Mutex::default(),
        }
    }

    /// The record of a run the previous program handed over (hot reload).
    #[cfg(target_os = "macos")]
    pub(super) fn adopted(group: crate::runtime::containment::RunGroup) -> Self {
        Self {
            group,
            end: Mutex::default(),
        }
    }

    fn end(&self) -> std::sync::MutexGuard<'_, End> {
        self.end.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for an end; never blocks and signals nothing (`poll_end` does).
    /// A whole end overrides a selective one; a selective end never narrows
    /// a whole one.
    pub(crate) fn request_end(&self, kind: EndKind) {
        let mut end = self.end();
        match (end.kind, kind) {
            (Some(EndKind::Whole), _) => {}
            (Some(current), asked) if current == asked => {}
            _ => {
                *end = End {
                    kind: Some(kind),
                    selection: BTreeSet::new(),
                    phase: Phase::Selecting,
                };
            }
        }
    }

    /// Takes the end one bounded step further: no sleep longer than 10 ms,
    /// so a caller retries on its own tick. With no end asked there is
    /// nothing to wait for.
    pub(crate) fn poll_end(&self) -> EndPoll {
        let mut end = self.end();
        match (end.kind, end.phase) {
            (None, _) | (_, Phase::Ended) => EndPoll::Ended,
            (Some(kind), _) => {
                let ended = self.step(&mut end, kind);
                if ended {
                    end.phase = Phase::Ended;
                    end.selection.clear();
                    EndPoll::Ended
                } else {
                    EndPoll::Pending
                }
            }
        }
    }

    /// How many of the run's processes are still alive besides `leader`: what ending the run now
    /// would end. Linux reads the run's cgroup; elsewhere none are counted.
    pub(crate) fn others_alive(&self, leader: u32) -> usize {
        #[cfg(target_os = "linux")]
        return self
            .domain
            .pids()
            .map(|pids| pids.into_iter().filter(|pid| *pid != leader).count())
            .unwrap_or(0);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = leader;
            0
        }
    }

    /// Whether the leader's owner may reap it: once the end is over, or
    /// nothing was asked. On Linux a selective end's members are recorded by
    /// identity, so the leader may go once they are chosen. On macOS the
    /// leader's reap frees its group's and session's IDs, so what still runs
    /// there is noted first (`RunGroup::before_reap`).
    pub(crate) fn may_reap(&self) -> bool {
        let end = self.end();
        let chosen =
            matches!(end.kind, Some(EndKind::Selective { .. })) && end.phase == Phase::Signalled;
        let allowed = end.kind.is_none()
            || end.phase == Phase::Ended
            || (chosen && cfg!(target_os = "linux"));
        #[cfg(target_os = "macos")]
        if allowed {
            return self.group.before_reap(end.kind.is_none());
        }
        allowed
    }

    #[cfg(target_os = "linux")]
    fn step(&self, end: &mut End, kind: EndKind) -> bool {
        let domain = &self.domain;
        match kind {
            EndKind::Whole => {
                end.phase = Phase::Signalled;
                domain.freeze(true);
                domain.terminate();
                !super::cgroup::populated(domain.path())
            }
            EndKind::Selective { leader } => {
                if end.phase == Phase::Selecting {
                    let Some(selection) = domain.select_tree_of(leader) else {
                        // Unfrozen, a member read may exit and its PID go to
                        // another process: nothing is chosen or signalled.
                        return false;
                    };
                    end.selection = selection;
                    end.phase = Phase::Signalled;
                    return end.selection.is_empty();
                }
                // Each one still there with the start it was chosen with is
                // the same process, signalled again (a kill already reached
                // it unless it sleeps where no signal is taken); one that
                // could not be read stays chosen.
                end.selection = domain.still_present(&end.selection);
                end.selection.is_empty()
            }
        }
    }

    /// macOS: as on Linux, with the run's session for its cgroup. The
    /// members are chosen while the leader is held (`RunGroup`), so the
    /// leader may be reaped only once they are gone.
    #[cfg(target_os = "macos")]
    fn step(&self, end: &mut End, kind: EndKind) -> bool {
        match kind {
            EndKind::Whole => {
                end.phase = Phase::Signalled;
                self.group.end()
            }
            EndKind::Selective { leader } => {
                if end.phase == Phase::Selecting {
                    let Some(selection) = self.group.select_tree_of(leader) else {
                        // The table could not be read: nothing chosen or
                        // signalled, and the next tick chooses again.
                        return false;
                    };
                    end.selection = selection;
                    end.phase = Phase::Signalled;
                }
                end.selection = crate::runtime::containment::still_present(&end.selection);
                end.selection.is_empty()
            }
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn step(&self, end: &mut End, _kind: EndKind) -> bool {
        end.phase = Phase::Signalled;
        true
    }
}
