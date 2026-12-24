//! How fast the agents of one account go on once its usage is back.
//!
//! The first goes alone: an account can still be used up, and then only its turn is spent on finding
//! out. Once it has run for `FIRST_ALONE_MS` without a new limit the others follow, `NEXT_AFTER_MS`
//! apart, since each start launches a provider process. A new limit on the account starts over.

/// How long the first agent of an account runs before a second one goes on.
pub(crate) const FIRST_ALONE_MS: u64 = 20_000;
/// Between two agents of one account after that.
pub(crate) const NEXT_AFTER_MS: u64 = 5_000;

/// By owner, provider family and profile id.
pub(super) type AccountPaces = std::collections::HashMap<(String, String, String), ResumePace>;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ResumePace {
    last_ms: u64,
    /// When the first agent went on, once its turn was admitted and until the next limit.
    went_on_ms: Option<u64>,
    /// Bumped on every new limit so a delayed admission from before the limit cannot re-enable fast pacing.
    limit_gen: u64,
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

    pub(super) fn claimed(&mut self, now: u64) -> u64 {
        self.last_ms = now;
        self.limit_gen
    }

    pub(super) fn went_on(&mut self, admitted_ms: u64, claimed_gen: Option<u64>) {
        if claimed_gen.is_none_or(|gen| gen == self.limit_gen) {
            self.went_on_ms.get_or_insert(admitted_ms);
        }
    }

    pub(super) fn limited_again(&mut self) {
        self.went_on_ms = None;
        self.limit_gen = self.limit_gen.wrapping_add(1);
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
        let _ = pace.claimed(start);
        // It could not be sent, such as with a locked Vault: nothing is known about the account.
        assert!(!pace.lets_next_go(start + FIRST_ALONE_MS - 1));
        let first = start + FIRST_ALONE_MS;
        assert!(pace.lets_next_go(first));
        let gen1 = pace.claimed(first);
        pace.went_on(first, Some(gen1));
        assert!(!pace.lets_next_go(first + NEXT_AFTER_MS));
        let second = first + FIRST_ALONE_MS;
        assert!(pace.lets_next_go(second));
        let gen2 = pace.claimed(second);
        pace.went_on(second, Some(gen2));
        assert!(!pace.lets_next_go(second + NEXT_AFTER_MS - 1));
        assert!(pace.lets_next_go(second + NEXT_AFTER_MS));
        pace.limited_again();
        assert!(!pace.lets_next_go(second + NEXT_AFTER_MS));
        assert!(pace.lets_next_go(second + FIRST_ALONE_MS));
    }

    #[test]
    fn admission_delay_counts_from_admission_and_a_stale_admission_cannot_override_a_newer_limit() {
        let mut pace = ResumePace::default();
        let claimed_at = 2_000_000;
        let gen = pace.claimed(claimed_at);
        // Provider cold start or locked Vault delayed admission by 15 seconds.
        let admitted_at = claimed_at + 15_000;
        pace.went_on(admitted_at, Some(gen));
        // 20s after claim is only 5s after admission: too early for a second agent.
        assert!(!pace.lets_next_go(claimed_at + FIRST_ALONE_MS));
        assert!(!pace.lets_next_go(admitted_at + FIRST_ALONE_MS - 1));
        assert!(pace.lets_next_go(admitted_at + FIRST_ALONE_MS));

        // Claim another resume, hit a new limit before its admission completes, then complete the stale admission.
        let next_claim = admitted_at + FIRST_ALONE_MS;
        let stale_gen = pace.claimed(next_claim);
        pace.limited_again();
        pace.went_on(next_claim + 2_000, Some(stale_gen));
        assert!(
            !pace.lets_next_go(next_claim + NEXT_AFTER_MS),
            "stale admission after limited_again must not re-enable fast pacing"
        );
        assert!(pace.lets_next_go(next_claim + FIRST_ALONE_MS));
    }
}
