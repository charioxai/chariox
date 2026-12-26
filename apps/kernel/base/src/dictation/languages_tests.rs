// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[test]
fn a_choice_is_checked_once_and_kept_in_the_persons_order() {
    assert_eq!(
        checked_choice(vec!["ES".into(), " en".into(), "es".into()], false),
        Ok(LanguageChoice {
            languages: vec!["es".into(), "en".into()],
            auto_detect: false,
        })
    );
    assert!(checked_choice(vec![], false).is_err());
    assert!(checked_choice(vec![], true).is_ok());
    assert!(checked_choice(vec!["zz".into()], false).is_err());
    assert!(checked_choice(vec!["es-ES".into()], false).is_err());
    let many: Vec<String> = ["en", "es", "fr", "de", "it", "pt", "nl", "pl", "sv"]
        .iter()
        .map(|code| code.to_string())
        .collect();
    assert!(checked_choice(many, false).is_err());
}

#[test]
fn one_language_is_forced_several_are_candidates_unselected_is_auto() {
    let only = |codes: &[&str]| LanguageChoice {
        languages: codes.iter().map(|code| code.to_string()).collect(),
        auto_detect: false,
    };
    assert_eq!(
        RecognitionLanguages::of(Some(&only(&["es"]))).forced(),
        Some("es")
    );
    assert_eq!(
        RecognitionLanguages::of(Some(&only(&["es", "en"]))),
        RecognitionLanguages::Only(vec!["es".into(), "en".into()])
    );
    assert_eq!(
        RecognitionLanguages::of(Some(&only(&["es", "en"]))).forced(),
        None
    );
    let auto = LanguageChoice {
        languages: vec!["es".into()],
        auto_detect: true,
    };
    assert_eq!(
        RecognitionLanguages::of(Some(&auto)),
        RecognitionLanguages::Auto
    );
    // Row 2446: nobody chose -> automatic detection (never forces English or locale).
    assert_eq!(RecognitionLanguages::of(None), RecognitionLanguages::Auto);
    assert_eq!(RecognitionLanguages::of(None).forced(), None);
}

#[test]
fn the_phone_language_is_the_locales_primary_subtag() {
    assert_eq!(language_of_locale("es_ES.UTF-8"), Some("es".into()));
    assert_eq!(language_of_locale("de-AT"), Some("de".into()));
    assert_eq!(language_of_locale("C.UTF-8"), None);
    assert_eq!(language_of_locale("POSIX"), None);
    assert_eq!(language_of_locale(""), None);
}
