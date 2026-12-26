// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The languages a person's speech is recognized in (rows 1246, 2446): automatic detection by
//! default when nobody has chosen yet, or the person's own saved list (one forced, several
//! detected among themselves, or explicit automatic detection).

use serde::{Deserialize, Serialize};

/// At most this many languages per person; detection among more is close to automatic anyway.
pub const MAX_LANGUAGES: usize = 8;

/// A person's stored choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageChoice {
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
    pub fn of(choice: Option<&LanguageChoice>) -> Self {
        match choice {
            Some(choice) if choice.auto_detect => Self::Auto,
            Some(choice) => Self::Only(choice.languages.clone()),
            // Row 2446: nothing chosen -> detect automatically across dictation, double-press,
            // and phone calls rather than forcing English when the phone has LANG=C.UTF-8.
            None => Self::Auto,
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

    /// True when more than one language may appear in a single utterance (`Auto` or `Only` with 2+ codes).
    pub fn allows_multiple(&self) -> bool {
        self.forced().is_none()
    }
}

/// The kernel host's locale primary language when explicitly set by the person (never `C` or
/// `POSIX`, and never falling back to English). Used only as a non-forcing hint.
pub fn phone_language_hint() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .and_then(|locale| language_of_locale(&locale))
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
pub fn checked_choice(languages: Vec<String>, auto_detect: bool) -> Result<LanguageChoice, String> {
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

#[cfg(test)]
#[path = "languages_tests.rs"]
mod tests;
