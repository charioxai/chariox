// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! When a Room-list subscription owes its subscriber another list: one rule for the local and the
//! relay transport.

use crate::runtime::router::CommandRouter;

/// The change sequences a Room list is built after.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RoomListSequences {
    pub(crate) room_list: u64,
    pub(crate) session_projection: u64,
}

impl RoomListSequences {
    pub(crate) fn read(router: &CommandRouter) -> Self {
        Self {
            room_list: router.room_list_change_sequence(),
            session_projection: router.session_projection_change_sequence(),
        }
    }
}

pub(crate) struct RoomListDue {
    /// What the last list sent was built after. A list is owed while this is not what the loop reads.
    sent: Option<RoomListSequences>,
}

impl RoomListDue {
    /// A new subscription: its first list is still to be sent.
    pub(crate) fn fresh() -> Self {
        Self { sent: None }
    }

    /// A resumed subscription sends no list of its own: the next change after `now` brings one.
    pub(crate) fn resumed(now: RoomListSequences) -> Self {
        Self { sent: Some(now) }
    }

    /// Whether a list is owed to a loop that has just read `now`. It does not matter what ended
    /// the last wait: a change stays owed until a list built after it was sent.
    pub(crate) fn read_due(&self, now: RoomListSequences) -> bool {
        self.sent != Some(now)
    }

    /// A list built after `at` was sent.
    pub(crate) fn sent(&mut self, at: RoomListSequences) {
        self.sent = Some(at);
    }

    /// The wait ended. Returns whether to gather further changes before the next list.
    pub(crate) fn wait_ended(&mut self, list_change_won: bool, now: RoomListSequences) -> bool {
        list_change_won || self.read_due(now)
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::{RoomListDue, RoomListSequences};

    #[tokio::test]
    async fn a_list_change_is_read_whichever_ready_branch_ends_the_wait() {
        let mut now = RoomListSequences::default();
        let mut due = RoomListDue::fresh();
        assert!(due.read_due(now), "a new subscription owes its first list");
        due.sent(now);

        let mut other_won = 0;
        for round in 0..200 {
            // The start of a turn on a busy kernel: the list and the catalog have both changed
            // before the waiting task runs, so select may take either branch.
            if round % 2 == 0 {
                now.room_list += 1;
            } else {
                now.session_projection += 1;
            }
            let list_change_won = tokio::select! {
                _ = std::future::ready(()) => true,
                _ = std::future::ready(()) => false,
            };
            other_won += usize::from(!list_change_won);
            let gather = due.wait_ended(list_change_won, now);
            assert!(
                due.read_due(now),
                "round {round}: the change was never read"
            );
            assert!(
                gather,
                "round {round}: changes are gathered before the read"
            );
            due.sent(now);
            assert!(!due.read_due(now), "round {round}: the list is up to date");
        }
        assert!(other_won > 0, "the other branch must have won some rounds");
    }

    #[test]
    fn a_resumed_subscription_reads_for_the_first_change_after_it() {
        let at_start = RoomListSequences {
            room_list: 7,
            session_projection: 9,
        };
        let mut due = RoomListDue::resumed(at_start);
        assert!(!due.read_due(at_start));
        assert!(
            !due.wait_ended(false, at_start),
            "nothing changed, nothing to gather"
        );
        let changed = RoomListSequences {
            room_list: 8,
            ..at_start
        };
        due.wait_ended(false, changed);
        assert!(due.read_due(changed), "a change that did not win the wait");
    }
}
