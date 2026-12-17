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
fn one_language_is_forced_several_are_candidates_auto_only_when_chosen() {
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
    // Nobody chose: the phone's language, never automatic detection.
    assert!(matches!(
        RecognitionLanguages::of(None),
        RecognitionLanguages::Only(languages) if languages.len() == 1
    ));
}

#[test]
fn the_phone_language_is_the_locales_primary_subtag() {
    assert_eq!(language_of_locale("es_ES.UTF-8"), Some("es".into()));
    assert_eq!(language_of_locale("de-AT"), Some("de".into()));
    assert_eq!(language_of_locale("C.UTF-8"), None);
    assert_eq!(language_of_locale("POSIX"), None);
}

#[test]
fn a_call_reads_the_owners_choice_and_otherwise_the_phone_language() {
    let dir = crate::test_temp_dir::TestTempDir::new("dictation-languages-read");
    std::fs::write(
        dir.path().join("settings.json"),
        r#"{"recognition": {"alice": {"languages": ["es", "en"], "auto_detect": false}}}"#,
    )
    .unwrap();
    assert_eq!(
        read_recognition_languages(dir.path(), Some("alice")),
        RecognitionLanguages::Only(vec!["es".into(), "en".into()])
    );
    assert_eq!(
        read_recognition_languages(dir.path(), Some("bob")),
        RecognitionLanguages::Only(vec![phone_language()])
    );
    // The phone's call recognizer has no owner: the one person who chose.
    assert_eq!(
        read_recognition_languages(dir.path(), None),
        RecognitionLanguages::Only(vec!["es".into(), "en".into()])
    );
}
