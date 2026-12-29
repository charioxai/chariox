// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Emergency numbers and the numbers a person may dial.
//!
//! An agent never dials an emergency number; the person's own call to one is never blocked. The SIM of the
//! OnePlus 6 lists no emergency numbers (design 1029, B0 A6), so the kernel keeps its own list and adds the SIM's.

/// Numbers that reach emergency services in the regions Chariox phones are used in.
pub const BUILT_IN_EMERGENCY_NUMBERS: [&str; 5] = ["112", "110", "911", "999", "000"];

const MAX_DIAL_CHARS: usize = 32;

/// The number to dial as the modem gets it: digits with an optional leading `+`, and `*`/`#` for service codes.
/// Spaces, dashes, dots and parentheses are dropped.
pub fn normalize_dial_number(raw: &str) -> Result<String, String> {
    let mut dial = String::with_capacity(raw.len());
    for (index, ch) in raw.trim().chars().enumerate() {
        match ch {
            ' ' | '-' | '.' | '(' | ')' => {}
            '+' if index == 0 => dial.push(ch),
            '0'..='9' | '*' | '#' => dial.push(ch),
            _ => return Err("a number may only contain digits, a leading +, * and #".to_string()),
        }
    }
    let digits = dial.chars().filter(char::is_ascii_digit).count();
    if digits == 0 {
        return Err("a number needs at least one digit".to_string());
    }
    if dial.len() > MAX_DIAL_CHARS {
        return Err(format!("a number has at most {MAX_DIAL_CHARS} characters"));
    }
    Ok(dial)
}

fn listed_match(candidate: &str, sim_numbers: &[String]) -> Option<String> {
    if let Some(&built_in) = BUILT_IN_EMERGENCY_NUMBERS
        .iter()
        .find(|&&listed| listed == candidate)
    {
        return Some(built_in.to_string());
    }
    sim_numbers.iter().find_map(|listed| {
        let normalized = normalize_dial_number(listed)
            .map(|n| n.trim_start_matches('+').to_string())
            .unwrap_or_else(|_| listed.trim().trim_start_matches('+').to_string());
        (normalized == candidate).then_some(normalized)
    })
}

/// Returns the single ITU-T E.164 country calling code length (1, 2, or 3 digits) for `body`
/// (digits after `+` or `00`). Splitting at exactly one length prevents a 2-digit country code
/// such as `+49` from being split as `+4` + `911` or `+495` + `110`.
fn itu_country_calling_code_len(body: &str) -> Option<usize> {
    let bytes = body.as_bytes();
    let first = *bytes.first()?;
    if !matches!(first, b'1'..=b'9') {
        return None;
    }
    if matches!(first, b'1' | b'7') {
        return Some(1);
    }
    let second = *bytes.get(1)?;
    if !second.is_ascii_digit() {
        return None;
    }
    let cc2 = (first - b'0') * 10 + (second - b'0');
    let is_two_digit = matches!(
        cc2,
        20 | 27
            | 30..=34
            | 36
            | 39
            | 40
            | 41
            | 43..=49
            | 51..=58
            | 60..=66
            | 81
            | 82
            | 84
            | 86
            | 90..=95
            | 98
    );
    if is_two_digit {
        return Some(2);
    }
    let third = *bytes.get(2)?;
    third.is_ascii_digit().then_some(3)
}

/// If `number` (normalized or raw, including spaces/dashes or an international country prefix
/// like `+358112` or `00358112`) is an emergency number (built in or listed by the SIM),
/// returns the short listed form the modem accepts without network registration
/// (e.g. `"112"` for `"+358 112"`, `"5550198"` for `"00358 555-0198"`).
pub fn emergency_dial_number(number: &str, sim_numbers: &[String]) -> Option<String> {
    let normalized = normalize_dial_number(number).unwrap_or_else(|_| number.trim().to_string());
    let plain = normalized.trim_start_matches('+');
    if let Some(listed) = listed_match(plain, sim_numbers) {
        return Some(listed);
    }
    let body = normalized
        .strip_prefix('+')
        .or_else(|| normalized.strip_prefix("00"))?;
    let cc_len = itu_country_calling_code_len(body)?;
    let rest = body.get(cc_len..)?;
    if rest.is_empty() {
        return None;
    }
    listed_match(rest, sim_numbers)
}

/// Whether `number` (normalized or raw, including spaces/dashes or an international country prefix
/// like `+358112` or `00358112`) is an emergency number, built in or listed by the SIM.
pub fn is_emergency_number(number: &str, sim_numbers: &[String]) -> bool {
    emergency_dial_number(number, sim_numbers).is_some()
}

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
