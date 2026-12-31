// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Emergency numbers and the numbers a person may dial.
//!
//! An agent never dials an emergency number; the person's own call to one is never blocked. The SIM of the
//! OnePlus 6 lists no emergency numbers (design 1029, B0 A6), so the kernel keeps its own list and adds the SIM's.
//! The implementation lives in [`crate::phone_number`] so calls and texts share one rule.

pub use crate::phone_number::{
    emergency_dial_number, is_emergency_number, normalize_dial_number, BUILT_IN_EMERGENCY_NUMBERS,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dial_numbers_keep_short_codes_and_drop_separators() {
        assert_eq!(normalize_dial_number(" 112 ").unwrap(), "112");
        assert_eq!(
            normalize_dial_number("+49 (170) 123-4567").unwrap(),
            "+491701234567"
        );
        assert_eq!(normalize_dial_number("*100#").unwrap(), "*100#");
        assert_eq!(
            normalize_dial_number("0170.1234567").unwrap(),
            "01701234567"
        );
        for bad in ["", "+", "1+2", "12a", "--x", "1;2", "1\n2", &"1".repeat(33)] {
            assert!(
                normalize_dial_number(bad).is_err(),
                "`{bad}` must be refused"
            );
        }
    }

    #[test]
    fn emergency_numbers_are_the_built_in_list_and_the_sims() {
        for number in BUILT_IN_EMERGENCY_NUMBERS {
            assert!(is_emergency_number(number, &[]), "{number}");
        }
        assert!(is_emergency_number("+112", &[]));
        assert!(!is_emergency_number("1121", &[]));
        assert!(!is_emergency_number("+491701234567", &[]));
        assert!(is_emergency_number("19222", &["19222".to_string()]));
    }

    #[test]
    fn row_2636_emergency_numbers_match_with_separators_sim_and_country_prefix() {
        assert_eq!(
            emergency_dial_number(" 1-1-2 ", &[]).as_deref(),
            Some("112")
        );
        assert_eq!(emergency_dial_number("+112", &[]).as_deref(), Some("112"));
        assert_eq!(
            emergency_dial_number("+358112", &[]).as_deref(),
            Some("112")
        );
        assert_eq!(
            emergency_dial_number("+358 112", &[]).as_deref(),
            Some("112")
        );
        assert_eq!(
            emergency_dial_number("00358 112", &[]).as_deref(),
            Some("112")
        );
        assert_eq!(
            emergency_dial_number("00358112", &[]).as_deref(),
            Some("112")
        );
        assert_eq!(
            emergency_dial_number("+49-112", &[]).as_deref(),
            Some("112")
        );
        assert_eq!(emergency_dial_number("+1 911", &[]).as_deref(), Some("911"));
        let sim = vec!["5550198".to_string()];
        assert_eq!(
            emergency_dial_number("5550198", &sim).as_deref(),
            Some("5550198")
        );
        assert_eq!(
            emergency_dial_number(" 555-0198 ", &sim).as_deref(),
            Some("5550198")
        );
        assert_eq!(
            emergency_dial_number("+358 555-0198", &sim).as_deref(),
            Some("5550198")
        );
        assert_eq!(
            emergency_dial_number("00358 555-0198", &sim).as_deref(),
            Some("5550198")
        );
        assert!(is_emergency_number("+358 555-0198", &sim));
        assert!(is_emergency_number("00358 555-0198", &sim));
        // Real subscriber numbers ending in 112 or containing extra digits stay ordinary.
        assert_eq!(emergency_dial_number("+491701234567", &[]), None);
        assert_eq!(emergency_dial_number("+491701234112", &[]), None);
        assert_eq!(emergency_dial_number("0049 170 1234112", &[]), None);
        assert_eq!(emergency_dial_number("+358401234112", &[]), None);
        assert_eq!(emergency_dial_number("+358405550101", &[]), None);
        assert_eq!(emergency_dial_number("1121", &[]), None);
        assert_eq!(emergency_dial_number("5550100", &sim), None);
        // ITU-T E.164 single-split regressions: short international numbers and foreign numbers
        // whose digits happen to contain 112/110/911/999 must never be misclassified or rewritten.
        for ordinary in [
            "+49 11",
            "+49 5110",
            "+49 5112",
            "0049 5110",
            "+44 7999",
            "+1 23 911",
            "+31 12",
            "+39 99",
            "+41 10",
            "+49 112 34567",
            "+358 112 9999",
            "+1 911 555 0100",
        ] {
            assert_eq!(
                emergency_dial_number(ordinary, &sim),
                None,
                "ordinary `{ordinary}` must never be classified as emergency"
            );
        }
    }
}
