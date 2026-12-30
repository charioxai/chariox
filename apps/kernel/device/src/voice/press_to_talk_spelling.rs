// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Detects when a spoken transcript ends with a person spelling a name aloud (Row 2752),
//! so `"Hey phone"` waits `HEY_PHONE_PAUSE_WHILE_SPELLING` (4.0 s) instead of cutting off mid-name.

fn trim_word(token: &str) -> &str {
    token.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '-')
}

fn is_single_letter(word: &str) -> bool {
    let mut chars = word.chars();
    matches!((chars.next(), chars.next()), (Some(ch), None) if ch.is_alphabetic())
}

fn is_ambiguous_prose_letter(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    chars.next().is_none() && matches!(ch.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

fn is_multiplier(word: &str) -> bool {
    word.eq_ignore_ascii_case("double")
        || word.eq_ignore_ascii_case("doble")
        || word.eq_ignore_ascii_case("triple")
}

fn is_spelling_intro(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "spelled"
            | "spelt"
            | "spelling"
            | "deletreado"
            | "deletreada"
            | "letter"
            | "letters"
            | "letra"
            | "letras"
    )
}

fn is_unambiguous_spoken_letter(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "ay" | "aye"
            | "bee"
            | "cee"
            | "dee"
            | "ee"
            | "ef"
            | "eff"
            | "gee"
            | "aitch"
            | "jay"
            | "kay"
            | "ell"
            | "em"
            | "en"
            | "pee"
            | "cue"
            | "ess"
            | "tee"
            | "vee"
            | "ex"
            | "zee"
            | "zed"
            | "eme"
            | "ene"
            | "efe"
            | "ele"
            | "equis"
            | "jota"
            | "uve"
            | "zeta"
    )
}

fn is_homophone_spoken_letter(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "eye" | "key" | "pea" | "queue" | "sea" | "see" | "tea" | "are" | "you" | "why"
    )
}

fn is_non_letter_pronoun(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "it" | "that"
            | "this"
            | "them"
            | "him"
            | "her"
            | "you"
            | "me"
            | "us"
            | "what"
            | "here"
            | "eso"
            | "esto"
            | "lo"
            | "la"
    )
}

fn is_hyphenated_letters(word: &str) -> bool {
    if !word.contains('-') {
        return false;
    }
    let parts: Vec<&str> = word.split('-').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return false;
    }
    let single_count = parts
        .iter()
        .filter(|part| part.chars().count() == 1)
        .count();
    let valid_parts = parts.iter().all(|part| {
        let len = part.chars().count();
        part.chars().all(char::is_alphabetic)
            && (len == 1
                || len == 2
                || (len == 3 && single_count >= 2 && part.chars().all(char::is_uppercase)))
    });
    valid_parts && single_count >= 1
}

fn is_uppercase_letter_pair(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(a), Some(b), None) if a.is_uppercase() && b.is_uppercase()
    )
}

fn is_hesitation_or_m_sound(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(lower.as_str(), "um" | "uh" | "uhm" | "mm" | "hmm" | "eh")
}

fn is_spell_verb(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "spell" | "spelled" | "spelt" | "spelling" | "deletreado" | "deletreada"
    )
}

fn is_article_or_determiner(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "a" | "an" | "the" | "un" | "una" | "el" | "la" | "my" | "this" | "that" | "your" | "mi"
    )
}

/// True when the last words look like a person spelling a name aloud (a single letter,
/// a name followed by letters, "double K", hyphenated letters, or "M as in Mike").
pub(crate) fn looks_like_spelling(words: &str) -> bool {
    let raw: Vec<&str> = words.split_whitespace().collect();
    let trimmed: Vec<&str> = raw.iter().map(|tok| trim_word(tok)).collect();
    let Some((&last_raw, prev_raws)) = raw.split_last() else {
        return false;
    };
    let last = trim_word(last_raw);
    if last.is_empty() {
        return false;
    }
    let prev = trimmed.len().checked_sub(2).map(|i| trimmed[i]);
    let prev_raw = prev_raws.last().copied();

    if is_hyphenated_letters(last) {
        return true;
    }
    if is_multiplier(last) {
        return !prev.is_some_and(is_article_or_determiner);
    }
    if prev.is_some_and(is_multiplier) {
        return is_single_letter(last)
            || is_uppercase_letter_pair(last)
            || is_unambiguous_spoken_letter(last)
            || is_homophone_spoken_letter(last);
    }
    let has_prior_spelling_cue = trimmed[..trimmed.len() - 1].iter().any(|w| {
        is_spelling_intro(w)
            || is_multiplier(w)
            || is_hyphenated_letters(w)
            || (is_single_letter(w) && !is_ambiguous_prose_letter(w))
    });
    if is_uppercase_letter_pair(last)
        && prev.is_some_and(|p| {
            (is_single_letter(p) && !is_ambiguous_prose_letter(p))
                || is_hyphenated_letters(p)
                || (has_prior_spelling_cue && is_single_letter(p))
        })
    {
        return true;
    }
    if is_unambiguous_spoken_letter(last)
        && prev.is_some_and(|p| {
            is_single_letter(p) || is_spelling_intro(p) || is_unambiguous_spoken_letter(p)
        })
    {
        return true;
    }
    if is_homophone_spoken_letter(last)
        && prev.is_some_and(|p| {
            (is_single_letter(p) && !is_ambiguous_prose_letter(p))
                || is_spelling_intro(p)
                || (has_prior_spelling_cue
                    && (is_single_letter(p)
                        || is_unambiguous_spoken_letter(p)
                        || is_homophone_spoken_letter(p)))
        })
    {
        return true;
    }
    if is_hesitation_or_m_sound(last) {
        return true;
    }
    if prev.is_some_and(is_spell_verb) && last.chars().count() <= 4 && !is_non_letter_pronoun(last)
    {
        return true;
    }
    if trimmed.len() >= 4
        && trimmed[trimmed.len() - 3].eq_ignore_ascii_case("as")
        && trimmed[trimmed.len() - 2].eq_ignore_ascii_case("in")
        && is_single_letter(trimmed[trimmed.len() - 4])
    {
        return true;
    }
    if trimmed.len() >= 3
        && trimmed[trimmed.len() - 2].eq_ignore_ascii_case("for")
        && is_single_letter(trimmed[trimmed.len() - 3])
    {
        return true;
    }
    if is_single_letter(last) {
        if !is_ambiguous_prose_letter(last) {
            return true;
        }
        let Some(prev_word) = prev else {
            return true;
        };
        let prev_ends_punct =
            prev_raw.is_some_and(|r| r.ends_with([',', ':', ';', '-', '—', '.', '?', '!']));
        let prev_capitalized_name = prev_word.chars().next().is_some_and(char::is_uppercase)
            && !is_article_or_determiner(prev_word)
            && trimmed.len() >= 3;
        if is_single_letter(prev_word)
            || is_hyphenated_letters(prev_word)
            || is_uppercase_letter_pair(prev_word)
            || is_spelling_intro(prev_word)
            || prev_ends_punct
            || prev_capitalized_name
        {
            return true;
        }
        if last.chars().all(char::is_uppercase) && last != "I" {
            return true;
        }
        return false;
    }
    false
}
