//! The languages a person's speech is recognized in (row 1246): their own list, the phone's language until they
//! choose, and automatic detection only when they turn it on (docs/VOICE.md, Recognition quality).
use std::path::Path;

use serde::{Deserialize, Serialize};

/// At most this many languages per person; detection among more is close to automatic anyway.
pub const MAX_LANGUAGES: usize = 8;

/// A person's stored choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LanguageChoice {
    pub languages: Vec<String>,
    pub auto_detect: bool,
}

/// What recognition does with a person's speech.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecognitionLanguages {
    /// Any language the model knows.
    Auto,
    /// One of these; a single language is forced, several are detected among themselves only.
    Only(Vec<String>),
}

impl RecognitionLanguages {
    pub(crate) fn of(choice: Option<&LanguageChoice>) -> Self {
        match choice {
            Some(choice) if choice.auto_detect => Self::Auto,
            Some(choice) => Self::Only(choice.languages.clone()),
            None => Self::Only(vec![phone_language()]),
        }
    }

    /// The language a result is labelled with before the model says: the forced one, else none.
    pub fn label(&self) -> String {
        self.forced().unwrap_or_default().to_string()
    }

    /// The language to force, when there is exactly one.
    pub fn forced(&self) -> Option<&str> {
        match self {
            Self::Only(languages) if languages.len() == 1 => Some(&languages[0]),
            _ => None,
        }
    }
}

/// The kernel host's language (the phone's on a phone): the locale's primary subtag, else English.
pub(crate) fn phone_language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .and_then(|locale| language_of_locale(&locale))
        .unwrap_or_else(|| "en".to_string())
}

fn language_of_locale(locale: &str) -> Option<String> {
    let primary = locale
        .split(['_', '-', '.', '@'])
        .next()?
        .to_ascii_lowercase();
    // A locale such as `C` or `POSIX` names no language; asking the model about it only logs a miss.
    (primary.len() == 2 && super::engine::is_language_code(&primary)).then_some(primary)
}

/// Checks a choice once at the boundary: known two-letter codes, no repeats, 1 to [`MAX_LANGUAGES`] (none only with
/// automatic detection). Codes are kept lowercase, in the person's order.
pub(crate) fn checked_choice(
    languages: Vec<String>,
    auto_detect: bool,
) -> Result<LanguageChoice, String> {
    let mut checked = Vec::with_capacity(languages.len());
    for code in languages {
        let code = code.trim().to_ascii_lowercase();
        if code.len() != 2 || !super::engine::is_language_code(&code) {
            return Err(format!(
                "`{code}` is not a language code. Use two-letter codes such as `en` or `es`."
            ));
        }
        if !checked.contains(&code) {
            checked.push(code);
        }
    }
    if checked.is_empty() && !auto_detect {
        return Err("Choose at least one language, or turn on detecting any language.".into());
    }
    if checked.len() > MAX_LANGUAGES {
        return Err(format!("Choose at most {MAX_LANGUAGES} languages."));
    }
    Ok(LanguageChoice {
        languages: checked,
        auto_detect,
    })
}

/// A person's recognition languages from the dictation settings in `dictation_dir`, for a phone call's recognizer.
/// Without an owner, the one person's choice when only one person chose.
pub(crate) fn read_recognition_languages(
    dictation_dir: &Path,
    owner_user_id: Option<&str>,
) -> RecognitionLanguages {
    #[derive(Deserialize)]
    struct Stored {
        #[serde(default)]
        recognition: std::collections::HashMap<String, LanguageChoice>,
    }
    let stored = std::fs::read(dictation_dir.join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok());
    RecognitionLanguages::of(stored.as_ref().and_then(|stored| match owner_user_id {
        Some(owner) => stored.recognition.get(owner),
        None if stored.recognition.len() == 1 => stored.recognition.values().next(),
        None => None,
    }))
}

#[cfg(test)]
#[path = "languages_tests.rs"]
mod tests;
