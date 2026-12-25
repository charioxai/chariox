//! Row 569: what a `/sudo` prompt grants about the account's machine limits.
//!
//! The owner types `/sudo raise limits to 4 machines`; the kernel reads those words once, when
//! the prompt is submitted, into this structured grant and keeps the structure on the sudo
//! window. Authority never re-reads text. The grammar is strict: the whole prompt is the grant,
//! so a look-alike or a longer sentence grants nothing; the owner must submit the exact named prompt.
//!
//! The parsed grant lives on the window (`KernelSudoTurn.limit_grant`, kernel memory only), and
//! `machine_acquisition::limits` reads it when an agent raises a limit.

pub use chariox_kernel_base::boundary_types::{LimitGrant, RequestedRaise};

#[cfg(any(test, feature = "test-support"))]
use crate::local::LimitScope;

#[cfg(test)]
mod tests {
    use super::*;

    fn machines(n: u32) -> LimitGrant {
        LimitGrant {
            scope: LimitScope::Account,
            machines_at_once: Some(n),
            spend_per_day: None,
        }
    }

    #[test]
    fn the_named_machines_are_the_grant() {
        assert_eq!(
            LimitGrant::parse("raise limits to 4 machines"),
            Some(machines(4))
        );
        assert_eq!(
            LimitGrant::parse("  Raise limits to 4 Machines. "),
            Some(machines(4))
        );
        assert_eq!(
            LimitGrant::parse("raise limits to 1 machine"),
            Some(machines(1))
        );
    }

    #[test]
    fn spend_and_both_in_either_order() {
        let spend = |micros, cur: &str| Some((micros, cur.to_owned()));
        assert_eq!(
            LimitGrant::parse("raise limits to 15 eur a day"),
            Some(LimitGrant {
                scope: LimitScope::Account,
                machines_at_once: None,
                spend_per_day: spend(15_000_000, "EUR")
            })
        );
        assert_eq!(
            LimitGrant::parse("raise limits to 10.5 USD per day"),
            Some(LimitGrant {
                scope: LimitScope::Account,
                machines_at_once: None,
                spend_per_day: spend(10_500_000, "USD")
            })
        );
        let both = LimitGrant {
            scope: LimitScope::Account,
            machines_at_once: Some(4),
            spend_per_day: spend(15_000_000, "EUR"),
        };
        assert_eq!(
            LimitGrant::parse("raise limits to 4 machines and 15 EUR a day"),
            Some(both.clone())
        );
        assert_eq!(
            LimitGrant::parse("raise limits to 15 EUR a day and 4 machines"),
            Some(both)
        );
    }

    #[test]
    fn look_alikes_and_longer_sentences_grant_nothing() {
        for prompt in [
            "",
            "raise limits",
            "lower limits to 4 machines",
            "raise limits to four machines",
            "raise limits to 0 machines",
            "raise limits to 101 machines",
            "raise limits to -4 machines",
            "raise limits to 4 machines please",
            "raise limits to 4 machines then run the build",
            "run the build and raise limits to 4 machines",
            "raise limits to 4 machines and 5 machines",
            "raise limits to 4 machines and",
            "raise limits to 10.555 EUR a day",
            "raise limits to 1,5 EUR a day",
            "raise limits to 10 EU a day",
            "raise limits to 10 EURO a day",
            "raise limits to 10 EUR",
            "raise limits to 10 EUR a week",
            "raise limits to 15 EUR a day and 20 EUR a day",
            "raise limits to 4 machines, 15 EUR a day",
        ] {
            assert_eq!(LimitGrant::parse(prompt), None, "{prompt:?}");
        }
    }

    #[test]
    fn the_grant_covers_exactly_what_it_names() {
        let grant = machines(4);
        let raise = |machines, spend| RequestedRaise {
            machines_at_once: machines,
            spend_per_day_micros: spend,
        };
        assert!(
            grant.covers(&raise(Some(4), None), "EUR"),
            "the named value"
        );
        assert!(
            grant.covers(&raise(Some(3), None), "EUR"),
            "below the named value"
        );
        assert!(
            !grant.covers(&raise(Some(5), None), "EUR"),
            "beyond the named value"
        );
        assert!(
            !grant.covers(&raise(None, Some(1)), "EUR"),
            "a field the prompt does not name"
        );
        assert!(
            !grant.covers(&raise(Some(4), Some(1)), "EUR"),
            "one uncovered field refuses the whole raise"
        );
        assert!(
            grant.covers(&raise(None, None), "EUR"),
            "nothing raised needs no cover"
        );
        let spend = LimitGrant::parse("raise limits to 15 EUR a day").unwrap();
        assert!(spend.covers(&raise(None, Some(15_000_000)), "EUR"));
        assert!(spend.covers(&raise(None, Some(15_000_000)), "eur"));
        assert!(!spend.covers(&raise(None, Some(15_000_001)), "EUR"));
        assert!(
            !spend.covers(&raise(None, Some(1)), "USD"),
            "another currency is not the named one"
        );
        assert!(
            !spend.covers(&raise(Some(2), Some(1)), "EUR"),
            "machines are not named"
        );
    }
}

#[cfg(test)]
mod scoped_authority_tests {
    use super::*;

    #[test]
    fn numeric_bounds_do_not_cross_the_named_scope_or_currency() {
        let grant = LimitGrant::parse("raise no-ask limits to 15 EUR a day").unwrap();
        let wanted = RequestedRaise {
            machines_at_once: None,
            spend_per_day_micros: Some(14_000_000),
        };
        assert!(grant.covers_change(LimitScope::NoAsk, &wanted, "EUR"));
        assert!(!grant.covers_change(LimitScope::Account, &wanted, "EUR"));
        assert!(!grant.covers_change(LimitScope::NoAsk, &wanted, "USD"));
        assert!(!grant.covers_change(
            LimitScope::NoAsk,
            &RequestedRaise {
                spend_per_day_micros: Some(15_000_001),
                ..wanted
            },
            "EUR",
        ));
        assert_eq!(
            LimitGrant::parse("raise limits to 4 machines")
                .unwrap()
                .scope,
            LimitScope::Account
        );
    }

    // Row 981: acquiring without asking is bounded by its daily budget alone, so its grant names
    // neither a machine count nor classes.
    #[test]
    fn a_no_ask_grant_names_only_the_daily_budget() {
        for prompt in [
            "raise no-ask limits to 4 machines",
            "raise no-ask limits to 4 machines and 15 EUR a day",
            r#"raise no-ask limits to classes ["small"]"#,
            r#"raise no-ask limits to 15 EUR a day and classes ["small"]"#,
        ] {
            assert!(LimitGrant::parse(prompt).is_none(), "{prompt}");
        }
        assert!(LimitGrant::parse("raise account limits to 4 machines").is_some());
    }

    #[test]
    fn the_owner_step_round_trips_all_named_fields_and_does_not_round_spend() {
        let budget = RequestedRaise {
            machines_at_once: None,
            spend_per_day_micros: Some(15_000_000),
        };
        let prompt = LimitGrant::prompt_for(LimitScope::NoAsk, &budget, "EUR").unwrap();
        assert_eq!(prompt, "raise no-ask limits to 15.00 EUR a day");
        assert!(LimitGrant::parse(&prompt).unwrap().covers_change(
            LimitScope::NoAsk,
            &budget,
            "EUR"
        ));
        let account = RequestedRaise {
            machines_at_once: Some(4),
            ..budget.clone()
        };
        assert_eq!(
            LimitGrant::prompt_for(LimitScope::Account, &account, "EUR").unwrap(),
            "raise account limits to 4 machines and 15.00 EUR a day"
        );
        assert!(
            LimitGrant::prompt_for(LimitScope::NoAsk, &account, "EUR").is_none(),
            "no prompt names a machine count for acquiring without asking"
        );
        assert!(LimitGrant::prompt_for(
            LimitScope::Account,
            &RequestedRaise {
                spend_per_day_micros: Some(15_000_001),
                ..account
            },
            "EUR",
        )
        .is_none());
    }
}
