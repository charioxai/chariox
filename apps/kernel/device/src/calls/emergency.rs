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

fn matches_listed(candidate: &str, sim_numbers: &[String]) -> bool {
    BUILT_IN_EMERGENCY_NUMBERS.contains(&candidate)
        || sim_numbers.iter().any(|listed| {
            normalize_dial_number(listed)
                .map(|n| n.trim_start_matches('+').to_string())
                .unwrap_or_else(|_| listed.trim().trim_start_matches('+').to_string())
                == candidate
        })
}

/// Whether `number` (normalized or raw, including spaces/dashes or an international country prefix
/// like `+358112` or `00358112`) is an emergency number, built in or listed by the SIM.
pub fn is_emergency_number(number: &str, sim_numbers: &[String]) -> bool {
    let normalized = normalize_dial_number(number).unwrap_or_else(|_| number.trim().to_string());
    let plain = normalized.trim_start_matches('+');
    if matches_listed(plain, sim_numbers) {
        return true;
    }
    let intl = normalized
        .strip_prefix('+')
        .or_else(|| normalized.strip_prefix("00"));
    if let Some(body) = intl {
        // An explicit international prefix (+ or 00) followed by a 1-3 digit country calling code
        // (never starting with 0) and an exact emergency number, e.g. +358112, +1911, 0049112.
        if body
            .as_bytes()
            .first()
            .is_some_and(|b| matches!(b, b'1'..=b'9'))
        {
            for cc_len in 1..=3 {
                if let Some(rest) = body.get(cc_len..) {
                    if !rest.is_empty()
                        && body[..cc_len].bytes().all(|b| b.is_ascii_digit())
                        && matches_listed(rest, sim_numbers)
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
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
        assert!(is_emergency_number(" 1-1-2 ", &[]));
        assert!(is_emergency_number("+358112", &[]));
        assert!(is_emergency_number("+358 112", &[]));
        assert!(is_emergency_number("00358 112", &[]));
        assert!(is_emergency_number("00358112", &[]));
        assert!(is_emergency_number("+49-112", &[]));
        assert!(is_emergency_number("+1 911", &[]));
        assert!(is_emergency_number(
            "+358 555-0198",
            &["5550198".to_string()]
        ));
        assert!(is_emergency_number(
            "00358 555-0198",
            &["5550198".to_string()]
        ));
        // Real subscriber numbers ending in 112 or containing extra digits stay ordinary.
        assert!(!is_emergency_number("+491701234567", &[]));
        assert!(!is_emergency_number("+491701234112", &[]));
        assert!(!is_emergency_number("0049 170 1234112", &[]));
        assert!(!is_emergency_number("+358401234112", &[]));
        assert!(!is_emergency_number("1121", &[]));
        assert!(!is_emergency_number("5550100", &["5550198".to_string()]));
    }
}
