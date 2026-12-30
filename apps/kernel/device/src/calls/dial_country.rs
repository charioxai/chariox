// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Home-country qualification for saved contacts without a country code when dialling abroad
//! and shared `00 -> +` conversion (rows 2464, 3135).
//!
//! When a contact is saved without a country code (for example `040 555 0101` on a Finnish SIM
//! or `600 555 019` on a Spanish SIM), dialling it verbatim works on the home network but fails
//! abroad. On a foreign network, this module delegates to [`crate::phone_number`] to resolve the
//! home country strictly from what the phone/SIM itself knows (SIM home MCC from
//! `operator-code`/`imsi`, else an unambiguous `+` calling code in the modem's own numbers) and
//! never from the visited foreign network.
//!
//! Only numbers matching a contact saved without a country code are qualified (`DialSource::SavedContactWithoutCountryCode`).
//! Numbers typed on the keypad, tapped on a page, or handed directly to the agent without a matching
//! saved contact (`DialSource::Direct`) keep the row 2464 rule (never rewritten with the SIM's home
//! country), while international `00...` numbers convert to `+...` for both calls and texts.
//! Emergency numbers and short/service codes are never rewritten.

pub use crate::phone_number::{
    calling_code_for_mcc, country_for_calling_code, country_for_mcc, country_from_own_numbers,
    extract_mcc, has_contact_saved_without_country_code, needs_abroad_qualification,
    resolve_home_country, same_mcc_country, CountryDialRule, DialSource, TrunkRule,
};

use super::modem::ModemInfo;

/// Qualifies `normalized_number` for dialling using the shared call/text rule:
/// - Emergency numbers (built-in or SIM-listed) and short/service codes stay untouched.
/// - International `00...` numbers convert to `+...` (both saved contacts and direct input, at home or abroad).
/// - Plain national numbers with `source == DialSource::SavedContactWithoutCountryCode` qualify
///   with the SIM's home country when the modem is on a foreign network.
/// - Plain national numbers entered directly (`DialSource::Direct`) or on the home network stay as given.
pub fn qualify_for_dial(
    normalized_number: &str,
    source: DialSource,
    modem: &ModemInfo,
    sim_home_mcc: Option<&str>,
) -> String {
    let resolved_home_mcc = sim_home_mcc
        .or(modem.sim_home_mcc.as_deref())
        .and_then(extract_mcc);
    let home = resolve_home_country(resolved_home_mcc, &modem.own_numbers);
    let on_foreign_network = home.is_some_and(|home| {
        let visited_mcc = modem.network_operator_code.as_deref().and_then(extract_mcc);
        let visited_country = visited_mcc.and_then(country_for_mcc);
        modem.is_roaming()
            || visited_country.is_some_and(|visited| visited.calling_code != home.calling_code)
            || matches!((resolved_home_mcc, visited_mcc), (Some(h), Some(v)) if !same_mcc_country(h, v))
    });
    crate::phone_number::qualify_number_with_home_country(
        normalized_number,
        source,
        home,
        on_foreign_network,
        &modem.emergency_numbers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{ContactDetails, ContactPhone, ContactPhoneLabel};
    use crate::person_contacts::ShownContacts;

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
        // Already international stays as given; 00-prefixed international becomes +;
        // service codes, short codes, and emergency numbers (bare or 00-prefixed) stay untouched.
        assert_eq!(
            qualify_for_dial("+491705550102", SAVED, &modem, None),
            "+491705550102"
        );
        assert_eq!(
            qualify_for_dial("0034600555019", SAVED, &modem, None),
            "+34600555019"
        );
        assert_eq!(
            qualify_for_dial("0034600555019", DIRECT, &modem, None),
            "+34600555019"
        );
        assert_eq!(
            qualify_for_dial("00358112", SAVED, &modem, None),
            "00358112"
        );
        assert_eq!(qualify_for_dial("001004", SAVED, &modem, None), "001004");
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
