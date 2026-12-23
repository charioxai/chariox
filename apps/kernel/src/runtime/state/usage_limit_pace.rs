//! How fast the agents of one account go on once its usage is back.
//!
//! The first goes alone: an account can still be used up, and then only its turn is spent on finding
//! out. Once it has run for `FIRST_ALONE_MS` without a new limit the others follow, `NEXT_AFTER_MS`
//! apart, since each start launches a provider process. A new limit on the account starts over.

/// How long the first agent of an account runs before a second one goes on.
pub(crate) const FIRST_ALONE_MS: u64 = 20_000;
/// Between two agents of one account after that.
pub(crate) const NEXT_AFTER_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ResumePace {
    last_ms: u64,
    /// When the first agent went on, once its turn was admitted and until the next limit.
    went_on_ms: Option<u64>,
}

impl ResumePace {
    pub(super) fn lets_next_go(&self, now: u64) -> bool {
        match self.went_on_ms {
            None => now >= self.last_ms.saturating_add(FIRST_ALONE_MS),
            Some(first) => {
                now >= first.saturating_add(FIRST_ALONE_MS)
                    && now >= self.last_ms.saturating_add(NEXT_AFTER_MS)
            }
        }
    }

    pub(super) fn claimed(&mut self, now: u64) {
        self.last_ms = now;
    }

    pub(super) fn went_on(&mut self, claimed_ms: u64) {
        self.went_on_ms.get_or_insert(claimed_ms);
    }

    pub(super) fn limited_again(&mut self) {
        self.went_on_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_agent_goes_alone_and_the_others_follow_faster_until_a_new_limit() {
        let mut pace = ResumePace::default();
        let start = 1_000_000;
        assert!(pace.lets_next_go(start));
        pace.claimed(start);
        // It could not be sent, such as with a locked Vault: nothing is known about the account.
        assert!(!pace.lets_next_go(start + FIRST_ALONE_MS - 1));
        let first = start + FIRST_ALONE_MS;
        assert!(pace.lets_next_go(first));
        pace.claimed(first);
        pace.went_on(first);
        assert!(!pace.lets_next_go(first + NEXT_AFTER_MS));
        let second = first + FIRST_ALONE_MS;
        assert!(pace.lets_next_go(second));
        pace.claimed(second);
        pace.went_on(second);
        assert!(!pace.lets_next_go(second + NEXT_AFTER_MS - 1));
        assert!(pace.lets_next_go(second + NEXT_AFTER_MS));
        pace.limited_again();
        assert!(!pace.lets_next_go(second + NEXT_AFTER_MS));
        assert!(pace.lets_next_go(second + FIRST_ALONE_MS));
    }
}
