// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Home-country qualification for saved contacts without a country code when dialling abroad.
//!
//! When a contact is saved without a country code (for example `040 555 0101` on a Finnish SIM
//! or `600 555 019` on a Spanish SIM), dialling it verbatim works on the home network but fails
//! abroad. On a foreign network, this module resolves the home country strictly from what the
//! phone/SIM itself knows (SIM home MCC from `operator-code`/`imsi`, else an unambiguous `+`
//! calling code in the modem's own numbers) and never from the visited foreign network.
//!
//! Only numbers matching a contact saved without a country code are qualified (`DialSource::SavedContactWithoutCountryCode`).
//! Numbers typed on the keypad, tapped on a page, or handed directly to the agent without a matching
//! saved contact (`DialSource::Direct`) are always dialled as given, so a traveller dialling a local
//! restaurant abroad reaches it directly. When nothing reliable identifies the home country, the
//! number is also dialled as saved.

use crate::person_contacts::{Item, ShownContacts};

use super::emergency::{is_emergency_number, normalize_dial_number};
use super::modem::ModemInfo;

/// Shortest number eligible for home-country qualification.
/// Shorter strings (3–6 digits) are emergency, carrier, or service short codes and stay untouched.
const MIN_NATIONAL_QUALIFY_LEN: usize = 7;

/// Whether the dialled number belongs to a saved contact without a country code or was entered directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DialSource {
    /// Typed on the keypad, tapped on a page, or given directly with no matching saved contact — dial verbatim.
    #[default]
    Direct,
    /// Matches a phone number stored on a saved contact without a country code — qualify abroad using the SIM's home country.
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
fn same_mcc_country(a: &str, b: &str) -> bool {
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

/// Whether `normalized_number` is a candidate national number that might need home-country
/// qualification when dialling a saved contact on a foreign network.
pub fn needs_abroad_qualification(normalized_number: &str) -> bool {
    if normalized_number.len() < MIN_NATIONAL_QUALIFY_LEN {
        return false;
    }
    if normalized_number.starts_with('+') || normalized_number.starts_with("00") {
        return false;
    }
    if !normalized_number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !is_emergency_number(normalized_number, &[])
}

/// Whether any saved contact stores this exact national number WITHOUT a country code
/// (neither `+...` nor `00...`).
///
/// Checking exact normalized non-international contact phones (rather than loose suffix matching)
/// ensures a contact saved WITH a foreign country code (e.g. `+49 30 5550188`) never causes a
/// locally typed `030 5550188` in Berlin to be rewritten with the SIM's home country code.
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
/// when the digits do not fit `home`'s numbering plan (so the caller dials the number as saved).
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

/// Qualifies `normalized_number` with the phone/SIM's home country code when:
/// - `source` is [`DialSource::SavedContactWithoutCountryCode`], AND
/// - the modem is on a foreign network (roaming or registered on a network whose MCC differs from the home country).
///
/// Returns `normalized_number` unchanged when:
/// - `source` is [`DialSource::Direct`] (typed on keypad, tapped on a page, or handed directly with no saved contact);
/// - the number is already international (`+...` or `00...`), an emergency number, a service code
///   (`*`/`#`), or a short code (< 7 digits);
/// - the phone is on its home network (not roaming and visited network matches home country);
/// - nothing reliable from the phone/SIM identifies the home country (never guesses from the
///   visited foreign network); or
/// - the digits do not fit the home country's numbering plan.
pub fn qualify_for_dial(
    normalized_number: &str,
    source: DialSource,
    modem: &ModemInfo,
    sim_home_mcc: Option<&str>,
) -> String {
    if source != DialSource::SavedContactWithoutCountryCode
        || !needs_abroad_qualification(normalized_number)
    {
        return normalized_number.to_owned();
    }

    let resolved_home_mcc = sim_home_mcc
        .or(modem.sim_home_mcc.as_deref())
        .and_then(extract_mcc);
    // When the SIM reports an explicit home MCC, trust it (and dial as saved if unlisted rather
    // than falling back to a potentially mismatched own-number). Fall back to own_numbers only
    // when no SIM home MCC is available.
    let home = match resolved_home_mcc {
        Some(mcc) => country_for_mcc(mcc),
        None => country_from_own_numbers(&modem.own_numbers),
    };
    let Some(home) = home else {
        return normalized_number.to_owned();
    };

    let visited_mcc = modem.network_operator_code.as_deref().and_then(extract_mcc);
    let visited_country = visited_mcc.and_then(country_for_mcc);
    let on_foreign_network = modem.is_roaming()
        || visited_country.is_some_and(|visited| visited.calling_code != home.calling_code)
        || matches!((resolved_home_mcc, visited_mcc), (Some(h), Some(v)) if !same_mcc_country(h, v));

    if !on_foreign_network {
        return normalized_number.to_owned();
    }

    format_with_home_country(normalized_number, home)
        .unwrap_or_else(|| normalized_number.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{ContactDetails, ContactPhone, ContactPhoneLabel};

    const SAVED: DialSource = DialSource::SavedContactWithoutCountryCode;
    const DIRECT: DialSource = DialSource::Direct;

    fn modem_with(
        own_numbers: &[&str],
        sim_home_mcc: Option<&str>,
        network_operator_code: Option<&str>,
        registration_state: Option<&str>,
    ) -> ModemInfo {
        ModemInfo {
            id: "0".into(),
            dbus_path: "/org/freedesktop/ModemManager1/Modem/0".into(),
            manufacturer: None,
            model: None,
            state: "registered".into(),
            own_numbers: own_numbers.iter().map(|s| (*s).to_owned()).collect(),
            emergency_numbers: Vec::new(),
            voice_capable: true,
            sim_id: Some("0".into()),
            sim_home_mcc: sim_home_mcc.map(str::to_owned),
            network_operator_code: network_operator_code.map(str::to_owned),
            registration_state: registration_state.map(str::to_owned),
        }
    }

    #[test]
    fn direct_numbers_typed_abroad_are_never_rewritten() {
        // Finnish SIM in Berlin typing a local restaurant number: stays 0305550123, never +358305550123.
        let fi_in_de = modem_with(&[], Some("24405"), Some("26201"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("0305550123", DIRECT, &fi_in_de, None),
            "0305550123"
        );

        // German SIM in Helsinki typing a local Finnish number: stays 0405550199, never +49405550199.
        let de_in_fi = modem_with(
            &["+491705550100"],
            Some("26201"),
            Some("24405"),
            Some("roaming"),
        );
        assert_eq!(
            qualify_for_dial("0405550199", DIRECT, &de_in_fi, None),
            "0405550199"
        );
    }

    #[test]
    fn contact_lookup_matches_only_numbers_saved_without_country_code() {
        let contacts = ShownContacts::of_test_contacts(vec![
            (
                "1",
                ContactDetails {
                    name: "Aino Niemi".into(),
                    phones: vec![ContactPhone {
                        number: "040 555 0101".into(),
                        label: Some(ContactPhoneLabel::Mobile),
                    }],
                    ..Default::default()
                },
            ),
            (
                "2",
                ContactDetails {
                    name: "Berlin Friend".into(),
                    phones: vec![ContactPhone {
                        number: "+49 30 5550188".into(),
                        label: Some(ContactPhoneLabel::Mobile),
                    }],
                    ..Default::default()
                },
            ),
        ]);
        assert!(has_contact_saved_without_country_code(
            &contacts,
            "0405550101"
        ));
        assert!(!has_contact_saved_without_country_code(
            &contacts,
            "0305550123"
        ));
        // Contact saved WITH +49 must not make a typed local 0305550188 qualify with the SIM's home country.
        assert!(!has_contact_saved_without_country_code(
            &contacts,
            "0305550188"
        ));
    }

    #[test]
    fn finnish_sim_roaming_in_germany_drops_trunk_zero_and_adds_358() {
        let modem = modem_with(&[], Some("24405"), Some("26201"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("0405550101", SAVED, &modem, None),
            "+358405550101"
        );
        assert_eq!(
            qualify_for_dial("09555010", SAVED, &modem, None),
            "+3589555010"
        );
        // Already international, 00-prefixed, service code, short code, and emergency stay untouched.
        assert_eq!(
            qualify_for_dial("+491705550102", SAVED, &modem, None),
            "+491705550102"
        );
        assert_eq!(
            qualify_for_dial("0034600555019", SAVED, &modem, None),
            "0034600555019"
        );
        assert_eq!(qualify_for_dial("*100#", SAVED, &modem, None), "*100#");
        assert_eq!(qualify_for_dial("1004", SAVED, &modem, None), "1004");
        assert_eq!(qualify_for_dial("112", SAVED, &modem, None), "112");
        // Foreign local number without leading 0 is not mangled into +358.
        assert_eq!(
            qualify_for_dial("600555019", SAVED, &modem, None),
            "600555019"
        );
    }

    #[test]
    fn spanish_own_number_roaming_in_uk_uses_home_34_and_never_foreign_44() {
        let modem = modem_with(&["+34600555010"], None, Some("23410"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("600555019", SAVED, &modem, None),
            "+34600555019"
        );
        // Leading 0 is not a Spanish national number (for example a foreign local number): left as saved.
        assert_eq!(
            qualify_for_dial("07700900123", SAVED, &modem, None),
            "07700900123"
        );
        // Already prefixed with 34 without `+`: adds `+`, never `+3434...`.
        assert_eq!(
            qualify_for_dial("34600555019", SAVED, &modem, None),
            "+34600555019"
        );
    }

    #[test]
    fn italian_sim_roaming_in_france_keeps_leading_zero_on_landlines() {
        let modem = modem_with(&[], Some("222"), Some("20801"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("0255501234", SAVED, &modem, None),
            "+390255501234"
        );
        assert_eq!(
            qualify_for_dial("3335550123", SAVED, &modem, None),
            "+393335550123"
        );
    }

    #[test]
    fn nanp_sim_roaming_abroad_handles_10_and_11_digit_numbers_and_skips_7_digit() {
        let modem = modem_with(
            &["+14155550100"],
            Some("310"),
            Some("26201"),
            Some("roaming"),
        );
        assert_eq!(
            qualify_for_dial("4155550199", SAVED, &modem, None),
            "+14155550199"
        );
        assert_eq!(
            qualify_for_dial("14155550199", SAVED, &modem, None),
            "+14155550199"
        );
        // 7-digit local number has no area code -> cannot form valid E.164 -> dial as saved.
        assert_eq!(qualify_for_dial("5550199", SAVED, &modem, None), "5550199");
        // Leading 0 is not valid NANP -> dial as saved.
        assert_eq!(
            qualify_for_dial("0600100009", SAVED, &modem, None),
            "0600100009"
        );
    }

    #[test]
    fn unknown_or_conflicting_home_country_while_roaming_dials_as_saved() {
        let unknown = modem_with(&[], None, Some("26201"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("600555019", SAVED, &unknown, None),
            "600555019"
        );

        let conflicting = modem_with(
            &["+34600555010", "+447700900123"],
            None,
            Some("26201"),
            Some("roaming"),
        );
        assert_eq!(
            qualify_for_dial("600555019", SAVED, &conflicting, None),
            "600555019"
        );
    }

    #[test]
    fn home_network_dials_national_number_as_saved() {
        let home_es = modem_with(&["+34600555010"], Some("214"), Some("21407"), Some("home"));
        assert_eq!(
            qualify_for_dial("600555019", SAVED, &home_es, None),
            "600555019"
        );

        // Multi-MCC same country (UK 234 vs 235, US 310 vs 311) on home registration is not abroad.
        let home_uk = modem_with(&["+447700900123"], Some("234"), Some("23501"), Some("home"));
        assert_eq!(
            qualify_for_dial("07700900456", SAVED, &home_uk, None),
            "07700900456"
        );

        let home_us = modem_with(&["+14155550100"], Some("310"), Some("311480"), Some("home"));
        assert_eq!(
            qualify_for_dial("4155550199", SAVED, &home_us, None),
            "4155550199"
        );
    }

    #[test]
    fn foreign_operator_code_detects_abroad_even_without_roaming_flag() {
        let modem = modem_with(&[], Some("244"), Some("26201"), None);
        assert_eq!(
            qualify_for_dial("0405550101", SAVED, &modem, None),
            "+358405550101"
        );

        // Unlisted foreign MCC (e.g. 999) still differs from home MCC 244.
        let unlisted = modem_with(&[], Some("244"), Some("99901"), None);
        assert_eq!(
            qualify_for_dial("0405550101", SAVED, &unlisted, None),
            "+358405550101"
        );
    }

    #[test]
    fn unlisted_sim_mcc_dials_as_saved_even_if_own_numbers_has_another_country() {
        let modem = modem_with(
            &["+34600555010"],
            Some("54201"),
            Some("26201"),
            Some("roaming"),
        );
        assert_eq!(
            qualify_for_dial("600555019", SAVED, &modem, None),
            "600555019"
        );
    }

    #[test]
    fn hungary_strips_06_trunk_prefix_and_extract_mcc_handles_multibyte_utf8() {
        let hu_sim = modem_with(&[], Some("21630"), Some("26201"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("0612345678", SAVED, &hu_sim, None),
            "+3612345678"
        );
        assert_eq!(
            qualify_for_dial("06301234567", SAVED, &hu_sim, None),
            "+36301234567"
        );
        // Single leading 0 without 06 is not a Hungarian trunk number -> dial as saved.
        assert_eq!(
            qualify_for_dial("012345678", SAVED, &hu_sim, None),
            "012345678"
        );

        let hu_own = modem_with(&["+36301234567"], None, Some("26201"), Some("roaming"));
        assert_eq!(
            qualify_for_dial("0612345678", SAVED, &hu_own, None),
            "+3612345678"
        );

        // Multi-byte UTF-8 string crossing byte index 3 must never panic.
        assert_eq!(extract_mcc("äöü"), None);
        assert_eq!(extract_mcc("€1234"), None);
        assert_eq!(extract_mcc("24405"), Some("244"));
    }

    #[test]
    fn every_known_mcc_resolves_through_the_single_calling_code_table() {
        for mcc in [
            "202", "204", "206", "208", "214", "216", "219", "222", "226", "228", "230", "231",
            "232", "234", "235", "238", "240", "242", "244", "246", "247", "248", "250", "255",
            "260", "262", "268", "270", "272", "274", "278", "280", "284", "286", "293", "302",
            "310", "334", "401", "404", "420", "424", "425", "440", "450", "452", "454", "460",
            "466", "502", "505", "510", "515", "520", "525", "530", "655", "716", "722", "724",
            "730", "732",
        ] {
            let cc = calling_code_for_mcc(mcc).expect(mcc);
            let rule = country_for_mcc(mcc).expect(mcc);
            assert_eq!(rule.calling_code, cc, "mcc {mcc}");
        }
    }
}
