// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared phone-number normalization, emergency detection, and home-country qualification
//! used by both cellular calls (row 2464) and cellular texts (row 3135).
//!
//! Rules:
//! - Emergency numbers (built-in and SIM-listed, bare or with a country prefix) and short/service
//!   codes (`< 7` digits, `*`/`#`) are never rewritten, for any kind of input.
//! - International `00...` numbers (7..=15 digits starting `1..=9` after `00`, non-emergency)
//!   convert to `+...`.
//! - A plain national number matching a saved contact without a country code gets the SIM's home
//!   country (`sim_home_mcc`, else an unambiguous `+` calling code in the modem's own numbers;
//!   never the visited foreign network).
//! - A plain national number entered directly (not matching a saved contact without a country code)
//!   keeps its digits untouched.

use crate::person_contacts::{Item, ShownContacts};

/// Numbers that reach emergency services in the regions Chariox phones are used in.
pub const BUILT_IN_EMERGENCY_NUMBERS: [&str; 5] = ["112", "110", "911", "999", "000"];

const MAX_DIAL_CHARS: usize = 32;
pub const MIN_E164_DIGITS: usize = 7;
pub const MAX_E164_DIGITS: usize = 15;

/// Shortest number eligible for home-country qualification.
/// Shorter strings (3-6 digits) are emergency, carrier, or service short codes and stay untouched.
const MIN_NATIONAL_QUALIFY_LEN: usize = 7;

/// The number as digits with an optional leading `+`, and `*`/`#` for service codes.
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
/// returns the short listed form the modem accepts without network registration.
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

/// Whether `number` (normalized or raw, including spaces/dashes or an international country prefix)
/// is an emergency number, built in or listed by the SIM.
pub fn is_emergency_number(number: &str, sim_numbers: &[String]) -> bool {
    emergency_dial_number(number, sim_numbers).is_some()
}

/// Converts a normalized `00`-prefixed international number into canonical `+...` E.164.
/// Never rewrites emergency numbers (built-in or SIM-listed), short numbers (< 7 digits after `00`),
/// or numbers whose country code would start with `0` (such as `000...`).
pub fn normalize_international_00(
    normalized: &str,
    sim_emergency_numbers: &[String],
) -> Option<String> {
    let intl = normalized.strip_prefix("00")?;
    if !(MIN_E164_DIGITS..=MAX_E164_DIGITS).contains(&intl.len()) {
        return None;
    }
    if !intl.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !matches!(intl.as_bytes()[0], b'1'..=b'9') {
        return None;
    }
    if is_emergency_number(normalized, sim_emergency_numbers) {
        return None;
    }
    Some(format!("+{intl}"))
}

/// Whether the number belongs to a saved contact without a country code or was entered directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialSource {
    /// Typed on the keypad, tapped on a page, or given directly with no matching saved contact.
    #[default]
    Direct,
    /// Matches a phone number stored on a saved contact without a country code.
    SavedContactWithoutCountryCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrunkRule {
    /// Drop one leading `'0'` when present. When `optional` is false (most of Europe, UK, AU, NZ, JP),
    /// a bare national number must begin with `'0'`, avoiding mangling foreign local numbers without `'0'`.
    DropLeadingZero { optional: bool },
    /// Closed numbering plan with no trunk prefix to strip (e.g. Spain `+34`, Portugal `+351`, Italy `+39`).
    KeepAllDigits { allows_leading_zero: bool },
    /// NANP (`+1`): 10-digit national number (starting `2..=9`) or 11 digits with leading `'1'`.
    OptionalLeadingOne,
    /// Russia / Kazakhstan (`+7`): 10-digit national number or 11 digits with leading `'8'` (or `'7'`).
    OptionalLeadingEight,
    /// Fixed multi-digit domestic trunk prefix (e.g. Hungary `+36` uses `"06"`).
    DropPrefix(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountryDialRule {
    pub calling_code: &'static str,
    pub trunk: TrunkRule,
    /// Valid national significant number (NSN) digit count range after removing any trunk prefix.
    pub min_nsn_len: usize,
    pub max_nsn_len: usize,
}

const DROP_ZERO: TrunkRule = TrunkRule::DropLeadingZero { optional: false };
const DROP_ZERO_OPT: TrunkRule = TrunkRule::DropLeadingZero { optional: true };
const CLOSED_NO_ZERO: TrunkRule = TrunkRule::KeepAllDigits {
    allows_leading_zero: false,
};
const CLOSED_ALLOW_ZERO: TrunkRule = TrunkRule::KeepAllDigits {
    allows_leading_zero: true,
};

const fn rule(
    calling_code: &'static str,
    trunk: TrunkRule,
    min_nsn_len: usize,
    max_nsn_len: usize,
) -> CountryDialRule {
    CountryDialRule {
        calling_code,
        trunk,
        min_nsn_len,
        max_nsn_len,
    }
}

/// Maps a 3-digit ITU E.212 mobile country code (MCC) to its ITU-T E.164 country calling code.
/// Dialling rules live in [`country_for_calling_code`] so MCC and calling-code lookups share one table.
pub fn calling_code_for_mcc(mcc: &str) -> Option<&'static str> {
    match mcc {
        // Europe
        "202" => Some("30"),         // Greece
        "204" => Some("31"),         // Netherlands
        "206" => Some("32"),         // Belgium
        "208" => Some("33"),         // France
        "214" => Some("34"),         // Spain
        "216" => Some("36"),         // Hungary
        "219" => Some("385"),        // Croatia
        "222" => Some("39"),         // Italy
        "226" => Some("40"),         // Romania
        "228" => Some("41"),         // Switzerland
        "230" => Some("420"),        // Czechia
        "231" => Some("421"),        // Slovakia
        "232" => Some("43"),         // Austria
        "234" | "235" => Some("44"), // United Kingdom
        "238" => Some("45"),         // Denmark
        "240" => Some("46"),         // Sweden
        "242" => Some("47"),         // Norway
        "244" => Some("358"),        // Finland
        "246" => Some("370"),        // Lithuania
        "247" => Some("371"),        // Latvia
        "248" => Some("372"),        // Estonia
        "250" => Some("7"),          // Russia
        "255" => Some("380"),        // Ukraine
        "260" => Some("48"),         // Poland
        "262" => Some("49"),         // Germany
        "268" => Some("351"),        // Portugal
        "270" => Some("352"),        // Luxembourg
        "272" => Some("353"),        // Ireland
        "274" => Some("354"),        // Iceland
        "278" => Some("356"),        // Malta
        "280" => Some("357"),        // Cyprus
        "284" => Some("359"),        // Bulgaria
        "286" => Some("90"),         // Turkey
        "293" => Some("386"),        // Slovenia

        // Americas
        "302" | "310" | "311" | "312" | "313" | "314" | "315" | "316" => Some("1"), // Canada / US (NANP)
        "334" => Some("52"),                                                        // Mexico
        "716" => Some("51"),                                                        // Peru
        "722" => Some("54"),                                                        // Argentina
        "724" => Some("55"),                                                        // Brazil
        "730" => Some("56"),                                                        // Chile
        "732" => Some("57"),                                                        // Colombia

        // Asia-Pacific, Middle East, Africa
        "401" => Some("7"),                   // Kazakhstan
        "404" | "405" | "406" => Some("91"),  // India
        "420" => Some("966"),                 // Saudi Arabia
        "424" | "430" | "431" => Some("971"), // UAE
        "425" => Some("972"),                 // Israel
        "440" | "441" => Some("81"),          // Japan
        "450" => Some("82"),                  // South Korea
        "452" => Some("84"),                  // Vietnam
        "454" => Some("852"),                 // Hong Kong
        "460" | "461" => Some("86"),          // China
        "466" => Some("886"),                 // Taiwan
        "502" => Some("60"),                  // Malaysia
        "505" => Some("61"),                  // Australia
        "510" => Some("62"),                  // Indonesia
        "515" => Some("63"),                  // Philippines
        "520" => Some("66"),                  // Thailand
        "525" => Some("65"),                  // Singapore
        "530" => Some("64"),                  // New Zealand
        "655" => Some("27"),                  // South Africa
        _ => None,
    }
}

/// Single authoritative table of country dialling rules keyed by E.164 calling code (without leading `+`).
pub fn country_for_calling_code(code: &str) -> Option<CountryDialRule> {
    match code {
        "1" => Some(rule("1", TrunkRule::OptionalLeadingOne, 10, 10)),
        "7" => Some(rule("7", TrunkRule::OptionalLeadingEight, 10, 10)),
        "27" => Some(rule("27", DROP_ZERO, 9, 9)),
        "30" => Some(rule("30", CLOSED_NO_ZERO, 10, 10)),
        "31" => Some(rule("31", DROP_ZERO, 9, 9)),
        "32" => Some(rule("32", DROP_ZERO, 8, 9)),
        "33" => Some(rule("33", DROP_ZERO, 9, 9)),
        "34" => Some(rule("34", CLOSED_NO_ZERO, 9, 9)),
        "36" => Some(rule("36", TrunkRule::DropPrefix("06"), 8, 9)),
        "39" => Some(rule("39", CLOSED_ALLOW_ZERO, 6, 11)), // Italy keeps leading 0 on landlines
        "40" => Some(rule("40", DROP_ZERO, 9, 9)),
        "41" => Some(rule("41", DROP_ZERO, 9, 9)),
        "43" => Some(rule("43", DROP_ZERO, 7, 13)),
        "44" => Some(rule("44", DROP_ZERO, 9, 10)),
        "45" => Some(rule("45", CLOSED_NO_ZERO, 8, 8)),
        "46" => Some(rule("46", DROP_ZERO, 7, 10)),
        "47" => Some(rule("47", CLOSED_NO_ZERO, 8, 8)),
        "48" => Some(rule("48", CLOSED_NO_ZERO, 9, 9)),
        "49" => Some(rule("49", DROP_ZERO, 7, 12)),
        "51" => Some(rule("51", DROP_ZERO_OPT, 9, 9)),
        "52" => Some(rule("52", CLOSED_NO_ZERO, 10, 10)),
        "54" => Some(rule("54", DROP_ZERO_OPT, 10, 10)),
        "55" => Some(rule("55", DROP_ZERO_OPT, 10, 11)),
        "56" => Some(rule("56", CLOSED_NO_ZERO, 9, 9)),
        "57" => Some(rule("57", CLOSED_NO_ZERO, 10, 10)),
        "60" => Some(rule("60", DROP_ZERO, 8, 10)),
        "61" => Some(rule("61", DROP_ZERO, 9, 9)),
        "62" => Some(rule("62", DROP_ZERO, 8, 12)),
        "63" => Some(rule("63", DROP_ZERO, 9, 10)),
        "64" => Some(rule("64", DROP_ZERO, 8, 10)),
        "65" => Some(rule("65", CLOSED_NO_ZERO, 8, 8)),
        "66" => Some(rule("66", DROP_ZERO, 8, 9)),
        "81" => Some(rule("81", DROP_ZERO, 9, 10)),
        "82" => Some(rule("82", DROP_ZERO, 8, 10)),
        "84" => Some(rule("84", DROP_ZERO, 9, 10)),
        "86" => Some(rule("86", DROP_ZERO_OPT, 10, 11)),
        "90" => Some(rule("90", DROP_ZERO_OPT, 10, 10)),
        "91" => Some(rule("91", DROP_ZERO_OPT, 10, 10)),
        "351" => Some(rule("351", CLOSED_NO_ZERO, 9, 9)),
        "352" => Some(rule("352", CLOSED_NO_ZERO, 6, 11)),
        "353" => Some(rule("353", DROP_ZERO, 7, 10)),
        "354" => Some(rule("354", CLOSED_NO_ZERO, 7, 7)),
        "356" => Some(rule("356", CLOSED_NO_ZERO, 8, 8)),
        "357" => Some(rule("357", CLOSED_NO_ZERO, 8, 8)),
        "358" => Some(rule("358", DROP_ZERO, 6, 11)),
        "359" => Some(rule("359", DROP_ZERO, 8, 9)),
        "370" => Some(rule("370", DROP_ZERO, 8, 8)),
        "371" => Some(rule("371", CLOSED_NO_ZERO, 8, 8)),
        "372" => Some(rule("372", CLOSED_NO_ZERO, 7, 8)),
        "380" => Some(rule("380", DROP_ZERO, 9, 9)),
        "385" => Some(rule("385", DROP_ZERO, 8, 9)),
        "386" => Some(rule("386", DROP_ZERO, 8, 8)),
        "420" => Some(rule("420", CLOSED_NO_ZERO, 9, 9)),
        "421" => Some(rule("421", DROP_ZERO, 9, 9)),
        "852" => Some(rule("852", CLOSED_NO_ZERO, 8, 8)),
        "886" => Some(rule("886", DROP_ZERO, 8, 9)),
        "966" => Some(rule("966", DROP_ZERO, 8, 9)),
        "971" => Some(rule("971", DROP_ZERO, 8, 9)),
        "972" => Some(rule("972", DROP_ZERO, 8, 9)),
        _ => None,
    }
}

/// Looks up a country dialling rule by 3-digit ITU E.212 mobile country code (MCC).
pub fn country_for_mcc(mcc: &str) -> Option<CountryDialRule> {
    calling_code_for_mcc(mcc).and_then(country_for_calling_code)
}

/// Extracts a validated 3-digit MCC from a PLMN operator code (`"24405"`), IMSI (`"24405..."`), or bare MCC (`"244"`).
pub fn extract_mcc(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let prefix = trimmed.as_bytes().get(..3)?;
    if prefix.iter().all(u8::is_ascii_digit) && prefix != b"000" {
        // Safe: verified first 3 bytes are ASCII digits, so byte index 3 is a UTF-8 char boundary.
        Some(&trimmed[..3])
    } else {
        None
    }
}

/// Whether two 3-digit MCCs belong to the same country (accounting for multi-MCC countries such as
/// the US `310..=316`, UK `234`/`235`, Japan `440`/`441`, China `460`/`461`, India `404..=406`, UAE).
pub fn same_mcc_country(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let group = |mcc: &str| match mcc {
        "234" | "235" => Some("GB"),
        "310" | "311" | "312" | "313" | "314" | "315" | "316" => Some("US"),
        "404" | "405" | "406" => Some("IN"),
        "424" | "430" | "431" => Some("AE"),
        "440" | "441" => Some("JP"),
        "460" | "461" => Some("CN"),
        _ => None,
    };
    matches!((group(a), group(b)), (Some(ga), Some(gb)) if ga == gb)
}

/// Extracts an unambiguous home country rule from the modem's `+`-prefixed own numbers.
/// Returns `None` when no own number has a recognized `+CC` prefix or when two own numbers disagree.
pub fn country_from_own_numbers(own_numbers: &[String]) -> Option<CountryDialRule> {
    let mut found: Option<CountryDialRule> = None;
    for raw in own_numbers {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix('+') else {
            continue;
        };
        let digits: String = rest.chars().filter(char::is_ascii_digit).collect();
        if digits.len() < 6 {
            continue;
        }
        // Prefix-free E.164 lookup: check 3-digit, then 2-digit, then 1-digit codes.
        let rule = (1..=3)
            .rev()
            .filter(|&len| digits.len() > len)
            .find_map(|len| country_for_calling_code(&digits[..len]))?;
        match found {
            None => found = Some(rule),
            Some(prev) if prev.calling_code == rule.calling_code => {}
            Some(_) => return None,
        }
    }
    found
}

/// Resolves the phone/SIM's home country strictly from what the SIM knows (`sim_home_mcc`, else
/// an unambiguous `+` calling code in `own_numbers`). Never guesses from a visited network.
pub fn resolve_home_country(
    sim_home_mcc: Option<&str>,
    own_numbers: &[String],
) -> Option<CountryDialRule> {
    match sim_home_mcc.and_then(extract_mcc) {
        // When the SIM reports an explicit home MCC, trust it (and leave numbers untouched if
        // unlisted rather than falling back to a potentially mismatched own-number).
        Some(mcc) => country_for_mcc(mcc),
        None => country_from_own_numbers(own_numbers),
    }
}

/// Whether `normalized_number` is a candidate plain national number eligible for home-country
/// qualification (at least 7 digits, neither `+` nor `00`, digits only, and not an emergency number).
pub fn needs_national_qualification(
    normalized_number: &str,
    sim_emergency_numbers: &[String],
) -> bool {
    if normalized_number.len() < MIN_NATIONAL_QUALIFY_LEN {
        return false;
    }
    if normalized_number.starts_with('+') || normalized_number.starts_with("00") {
        return false;
    }
    if !normalized_number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !is_emergency_number(normalized_number, sim_emergency_numbers)
}

/// Whether `normalized_number` is a candidate national number that might need home-country
/// qualification (using the built-in emergency list).
pub fn needs_abroad_qualification(normalized_number: &str) -> bool {
    needs_national_qualification(normalized_number, &[])
}

/// Whether any saved contact stores this exact national number WITHOUT a country code
/// (neither `+...` nor `00...`).
///
/// Checking exact normalized non-international contact phones (rather than loose suffix matching)
/// ensures a contact saved WITH a foreign country code (e.g. `+49 30 5550188`) never causes a
/// locally typed `030 5550188` to be rewritten with the SIM's home country code.
pub fn has_contact_saved_without_country_code(
    contacts: &ShownContacts,
    normalized_number: &str,
) -> bool {
    if !needs_abroad_qualification(normalized_number) {
        return false;
    }
    contacts.people().iter().any(|person| {
        person.details.items.iter().any(|item| match item {
            Item::Phone(phone) => normalize_dial_number(&phone.number)
                .ok()
                .is_some_and(|saved| {
                    !saved.starts_with('+')
                        && !saved.starts_with("00")
                        && saved == normalized_number
                }),
            _ => false,
        })
    })
}

/// Formats a normalized plain-digit national number into `+<cc><nsn>` for `home`, or returns `None`
/// when the digits do not fit `home`'s numbering plan.
pub fn format_with_home_country(digits: &str, home: CountryDialRule) -> Option<String> {
    let cc = home.calling_code;
    let in_nsn_range = |s: &str| (home.min_nsn_len..=home.max_nsn_len).contains(&s.len());

    match home.trunk {
        TrunkRule::DropLeadingZero { optional } => {
            if let Some(rest) = digits.strip_prefix('0') {
                if !rest.starts_with('0') && in_nsn_range(rest) {
                    return Some(format!("+{cc}{rest}"));
                }
                return None;
            }
            // Already starts with home calling code without `+` (longer than any plain national number).
            if digits.len() > home.max_nsn_len {
                if let Some(rest) = digits.strip_prefix(cc) {
                    if !rest.starts_with('0') && in_nsn_range(rest) {
                        return Some(format!("+{digits}"));
                    }
                }
                return None;
            }
            if optional && in_nsn_range(digits) {
                return Some(format!("+{cc}{digits}"));
            }
            None
        }
        TrunkRule::KeepAllDigits {
            allows_leading_zero,
        } => {
            if digits.len() > home.max_nsn_len {
                if let Some(rest) = digits.strip_prefix(cc) {
                    if (allows_leading_zero || !rest.starts_with('0')) && in_nsn_range(rest) {
                        return Some(format!("+{digits}"));
                    }
                }
                return None;
            }
            if (!allows_leading_zero && digits.starts_with('0')) || !in_nsn_range(digits) {
                return None;
            }
            Some(format!("+{cc}{digits}"))
        }
        TrunkRule::OptionalLeadingOne => {
            // NANP: 10-digit NPA-NXX-XXXX (NPA starts 2..=9) or 11-digit 1-NPA-NXX-XXXX.
            if digits.len() == 11
                && digits.starts_with('1')
                && matches!(digits.as_bytes()[1], b'2'..=b'9')
            {
                return Some(format!("+{digits}"));
            }
            if digits.len() == 10 && matches!(digits.as_bytes()[0], b'2'..=b'9') {
                return Some(format!("+{cc}{digits}"));
            }
            None
        }
        TrunkRule::OptionalLeadingEight => {
            if digits.len() == 11 && digits.starts_with('8') && !digits.as_bytes()[1].eq(&b'0') {
                return Some(format!("+{cc}{}", &digits[1..]));
            }
            if digits.len() == 11 && digits.starts_with('7') && !digits.as_bytes()[1].eq(&b'0') {
                return Some(format!("+{digits}"));
            }
            if digits.len() == 10 && !digits.starts_with('0') {
                return Some(format!("+{cc}{digits}"));
            }
            None
        }
        TrunkRule::DropPrefix(prefix) => {
            if let Some(rest) = digits.strip_prefix(prefix) {
                if !rest.starts_with('0') && in_nsn_range(rest) {
                    return Some(format!("+{cc}{rest}"));
                }
                return None;
            }
            if digits.len() > home.max_nsn_len {
                if let Some(rest) = digits.strip_prefix(cc) {
                    if !rest.starts_with('0') && in_nsn_range(rest) {
                        return Some(format!("+{digits}"));
                    }
                }
            }
            None
        }
    }
}

/// Shared normalization and home-country qualification rule for both calls and texts:
/// - Emergency numbers (built-in or SIM-listed) and short/service codes are never rewritten.
/// - `00...` international numbers convert to `+...` for any input source.
/// - Plain national numbers matching a saved contact without a country code qualify with `home`
///   when `qualify_saved_contact_national` is true (abroad for calls; always for SMS).
/// - Hand-typed plain national numbers (`DialSource::Direct`) are never rewritten.
pub fn qualify_number_with_home_country(
    normalized_number: &str,
    source: DialSource,
    home: Option<CountryDialRule>,
    qualify_saved_contact_national: bool,
    sim_emergency_numbers: &[String],
) -> String {
    if is_emergency_number(normalized_number, sim_emergency_numbers) {
        return normalized_number.to_owned();
    }
    if let Some(e164) = normalize_international_00(normalized_number, sim_emergency_numbers) {
        return e164;
    }
    if !qualify_saved_contact_national
        || source != DialSource::SavedContactWithoutCountryCode
        || !needs_national_qualification(normalized_number, sim_emergency_numbers)
    {
        return normalized_number.to_owned();
    }
    let Some(home) = home else {
        return normalized_number.to_owned();
    };
    format_with_home_country(normalized_number, home)
        .unwrap_or_else(|| normalized_number.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_rule_converts_00_to_plus_and_never_rewrites_emergency_or_short_numbers() {
        let fi = country_for_mcc("244");
        let sim_emergency = vec!["5550198".to_string()];

        // 00 -> + for both saved contacts and direct input, even when national qualification is off.
        assert_eq!(
            qualify_number_with_home_country(
                "0034600555019",
                DialSource::SavedContactWithoutCountryCode,
                fi,
                false,
                &sim_emergency,
            ),
            "+34600555019"
        );
        assert_eq!(
            qualify_number_with_home_country(
                "0049305550188",
                DialSource::Direct,
                None,
                false,
                &sim_emergency,
            ),
            "+49305550188"
        );

        // Saved national contact qualifies when enabled, direct never qualifies.
        assert_eq!(
            qualify_number_with_home_country(
                "0405550101",
                DialSource::SavedContactWithoutCountryCode,
                fi,
                true,
                &sim_emergency,
            ),
            "+358405550101"
        );
        assert_eq!(
            qualify_number_with_home_country(
                "0405550101",
                DialSource::Direct,
                fi,
                true,
                &sim_emergency,
            ),
            "0405550101"
        );

        // Emergency (built-in and SIM-listed, bare or 00-prefixed) and short/service codes never rewrite.
        for untouched in [
            "112",
            "911",
            "000",
            "00358112",
            "5550198",
            "003585550198",
            "0001234567",
            "1004",
            "001004",
            "*100#",
        ] {
            for source in [
                DialSource::Direct,
                DialSource::SavedContactWithoutCountryCode,
            ] {
                assert_eq!(
                    qualify_number_with_home_country(untouched, source, fi, true, &sim_emergency),
                    untouched,
                    "must never rewrite `{untouched}` for {source:?}"
                );
            }
        }
    }
}
