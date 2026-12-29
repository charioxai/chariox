// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Accent-folding and phonetic/spelling similarity for contact names across languages.
//!
//! Shared by `ShownContacts::matching` (`contacts list` / Contacts search) and
//! `calls::context` (`numbers_called` / `near_numbers_called` for `chariox.call.place`).
//! Exact/accent-folded matches, spelled rows, and single unambiguous spoken near matches
//! act at once; unfinished or non-exact spelled rows, multiple candidates, and unknown names ask.

use super::details::Item;
use super::joined::Person;
use crate::device_shared::names::other_names_in;

/// How closely a contact's name, nickname, note or organization fits a spoken query.
/// Lower `score` and `source_rank` are closer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NearMatch {
    /// Sum of per-word scores (`0` = accent-folded exact, `1` = same sound key, `2+` = close edit).
    pub score: u16,
    /// `0` = primary name, `1` = alias/note, `2` = organization.
    pub source_rank: u8,
    /// Extra unmatched words in the candidate (prefers closer full-name fit).
    pub extra_words: u8,
}

/// Folds Latin diacritics (NFC and NFD combining marks) and ligatures to ASCII lowercase
/// while keeping other scripts lowercase.
pub fn fold_latin(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            match lower {
                '\u{0300}'..='\u{036f}' => {}
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
                'æ' => out.push_str("ae"),
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
                'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
                'œ' => out.push_str("oe"),
                'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => {
                    out.push('u')
                }
                'ý' | 'ÿ' | 'ŷ' => out.push('y'),
                'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
                'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
                'ß' => out.push_str("ss"),
                'ł' | 'ĺ' | 'ļ' | 'ľ' | 'ŀ' => out.push('l'),
                'đ' | 'ð' | 'ď' => out.push('d'),
                'þ' => out.push_str("th"),
                'š' | 'ś' | 'ŝ' | 'ş' => out.push('s'),
                'ž' | 'ź' | 'ż' => out.push('z'),
                'ř' | 'ŕ' | 'ŗ' => out.push('r'),
                'ğ' | 'ĝ' | 'ġ' | 'ģ' => out.push('g'),
                'ť' | 'ţ' | 'ŧ' => out.push('t'),
                'ķ' => out.push('k'),
                'ĥ' | 'ħ' => out.push('h'),
                'ĵ' => out.push('j'),
                'ŵ' => out.push('w'),
                other => out.push(other),
            }
        }
    }
    out
}

/// Alphanumeric words of `text`, accent-folded and lowercased.
pub fn folded_words(text: &str) -> Vec<String> {
    fold_latin(text)
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Canonical phonetic/spelling skeleton of a single already-folded word:
/// collapses double letters, common digraphs (`ph`/`f`, `ck`/`k`, `qu`/`k`, `th`/`t`,
/// `sch`/`sh`, `ch`/`k`), umlaut digraphs (`ae`/`oe`/`ue`), English/Spanish vowel
/// transcriptions (`ee`/`ea`/`ie`/`ey` -> `i`, `oo` -> `u`), and silent trailing/post-vowel `h`.
pub fn sound_word(folded: &str) -> String {
    let chars: Vec<char> = folded.chars().collect();
    let mut stage1 = String::with_capacity(folded.len());
    let mut i = 0;
    while i < chars.len() {
        let rest = &chars[i..];
        if rest.starts_with(&['s', 'c', 'h']) {
            stage1.push_str("sh");
            i += 3;
        } else if rest.starts_with(&['p', 'h']) {
            stage1.push('f');
            i += 2;
        } else if rest.starts_with(&['c', 'k']) || rest.starts_with(&['q', 'u']) {
            stage1.push('k');
            i += 2;
        } else if rest.starts_with(&['t', 'h']) {
            stage1.push('t');
            i += 2;
        } else if rest.starts_with(&['c', 'h']) {
            stage1.push('k');
            i += 2;
        } else if rest.starts_with(&['g', 'h']) {
            stage1.push('g');
            i += 2;
        } else if rest.starts_with(&['r', 'h']) {
            stage1.push('r');
            i += 2;
        } else if rest.len() >= 3
            && rest[0] == 'g'
            && rest[1] == 'u'
            && matches!(rest[2], 'e' | 'i')
        {
            stage1.push('g');
            i += 2;
        } else if rest.starts_with(&['a', 'e']) {
            stage1.push('a');
            i += 2;
        } else if rest.starts_with(&['o', 'e']) {
            stage1.push('o');
            i += 2;
        } else if rest.starts_with(&['u', 'e']) {
            stage1.push('u');
            i += 2;
        } else if rest.starts_with(&['e', 'e'])
            || rest.starts_with(&['e', 'a'])
            || rest.starts_with(&['i', 'e'])
            || rest.starts_with(&['e', 'y'])
        {
            stage1.push('i');
            i += 2;
        } else if rest.starts_with(&['o', 'o']) {
            stage1.push('u');
            i += 2;
        } else if rest[0] == 'x' {
            stage1.push_str("ks");
            i += 1;
        } else {
            let ch = rest[0];
            let next = rest.get(1).copied();
            match ch {
                'c' => stage1.push(if matches!(next, Some('e' | 'i' | 'y')) {
                    's'
                } else {
                    'k'
                }),
                'w' => stage1.push('v'),
                'z' => stage1.push('s'),
                'y' => stage1.push('i'),
                'q' => stage1.push('k'),
                other => stage1.push(other),
            }
            i += 1;
        }
    }

    // Drop silent `h` after a vowel (e.g. `meekah` -> `mika`, `hannah` -> `hana`, `sarah` -> `sara`)
    // while keeping initial `h` so "Ann" (`an`) stays distinct from "Hannah" (`hana`).
    let mut stage2 = String::with_capacity(stage1.len());
    let mut prev: Option<char> = None;
    for ch in stage1.chars() {
        if ch == 'h' && prev.is_some_and(is_vowel) {
            continue;
        }
        stage2.push(ch);
        prev = Some(ch);
    }

    // Collapse consecutive identical characters (Finnish/German/Italian double vowels & consonants).
    let mut out = String::with_capacity(stage2.len());
    let mut last: Option<char> = None;
    for ch in stage2.chars() {
        if last != Some(ch) {
            out.push(ch);
            last = Some(ch);
        }
    }
    out
}

fn is_vowel(ch: char) -> bool {
    matches!(ch, 'a' | 'e' | 'i' | 'o' | 'u')
}

/// Cross-language consonant confusions (Spanish `j`/`h` and `v`/`b`, Finnish/German `j`/`y`->`i`,
/// voiced/unvoiced stops and fricatives).
fn phonetic_pair(a: char, b: char) -> bool {
    matches!(
        (a, b),
        ('j', 'h')
            | ('h', 'j')
            | ('j', 'i')
            | ('i', 'j')
            | ('v', 'b')
            | ('b', 'v')
            | ('k', 'g')
            | ('g', 'k')
            | ('t', 'd')
            | ('d', 't')
            | ('p', 'b')
            | ('b', 'p')
            | ('f', 'v')
            | ('v', 'f')
    )
}

fn first_compatible(a: char, b: char, min_len: usize) -> bool {
    a == b || phonetic_pair(a, b) || (min_len >= 4 && is_vowel(a) && is_vowel(b))
}

/// Weighted Damerau-Levenshtein distance in half-units:
/// standard insert/delete/sub/transpose = 2; known phonetic-pair or vowel-to-vowel sub = 1;
/// deleting/inserting a second adjacent vowel (diphthong reduction, e.g. `Päivi` -> `Pevy`)
/// or non-rhotic post-vocalic `r` (e.g. `Jyrki` -> `Jurki`, `Ilkka` -> `Ilker`) = 1.
fn weighted_edit_distance(a: &[char], b: &[char]) -> usize {
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i * 2;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j * 2;
    }
    let soft_drop = |s: &[char], idx: usize| -> bool {
        let ch = s[idx];
        let prev_vowel = idx > 0 && is_vowel(s[idx - 1]);
        let next_vowel = idx + 1 < s.len() && is_vowel(s[idx + 1]);
        // Second vowel in a diphthong (e.g. `ai`/`ei`/`oa`)
        if is_vowel(ch) && (prev_vowel || next_vowel) {
            return true;
        }
        // Non-rhotic post-vocalic `r` before a consonant or at word end
        ch == 'r' && prev_vowel && !next_vowel
    };
    for i in 1..=n {
        for j in 1..=m {
            let sub_cost = if a[i - 1] == b[j - 1] {
                0
            } else if phonetic_pair(a[i - 1], b[j - 1])
                || (i > 1 && j > 1 && matches!((a[i - 1], b[j - 1]), ('j', 'k') | ('k', 'j')))
                || (is_vowel(a[i - 1]) && is_vowel(b[j - 1]))
            {
                1
            } else {
                2
            };
            let del_cost = if soft_drop(a, i - 1) { 1 } else { 2 };
            let ins_cost = if soft_drop(b, j - 1) { 1 } else { 2 };
            let mut best = (dp[i - 1][j] + del_cost)
                .min(dp[i][j - 1] + ins_cost)
                .min(dp[i - 1][j - 1] + sub_cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(dp[i - 2][j - 2] + 2);
            }
            // Non-rhotic post-vocalic `r` merges with its preceding vowel into one vowel sound
            // (e.g. `Jyrki` (`jirki`) <-> `Jakey` (`jaki`), `my car` (`mikar`) <-> `Mikka` (`mika`)).
            if i > 1
                && is_vowel(a[i - 2])
                && a[i - 1] == 'r'
                && (i == n || !is_vowel(a[i]))
                && is_vowel(b[j - 1])
            {
                best = best.min(dp[i - 2][j - 1] + 1);
            }
            if j > 1
                && is_vowel(b[j - 2])
                && b[j - 1] == 'r'
                && (j == m || !is_vowel(b[j]))
                && is_vowel(a[i - 1])
            {
                best = best.min(dp[i - 1][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[n][m]
}

/// Similarity score between two already-folded single words, or `None` if they are not near.
///
/// - `Some(0)`: exact match after accent/diacritic folding (`Alvaro` == `Álvaro`).
/// - `Some(1)`: exact match on canonical `sound_word` (`Tuka` == `Tuukka`, `Steffan` == `Stefan`/`Stephan`).
/// - `Some(2..=5)`: bounded phonetic Damerau-Levenshtein match (`Meko` -> `Mikko`, `Hoakin` -> `Joaquín`).
/// - Short words (`sound_word` length <= 2, such as `"Ann"` -> `"an"`) never fuzzy-match longer words,
///   so `"Ann"` never reaches `"Hannah"`.
pub fn word_near_score(query_folded: &str, candidate_folded: &str) -> Option<u8> {
    if query_folded.is_empty() || candidate_folded.is_empty() {
        return None;
    }
    if query_folded == candidate_folded {
        return Some(0);
    }
    let qs: Vec<char> = sound_word(query_folded).chars().collect();
    let cs: Vec<char> = sound_word(candidate_folded).chars().collect();
    if qs.is_empty() || cs.is_empty() {
        return None;
    }
    if qs == cs {
        return (qs.len() >= 2).then_some(1);
    }
    let min_len = qs.len().min(cs.len());
    let max_len = qs.len().max(cs.len());
    if min_len <= 2 || !first_compatible(qs[0], cs[0], min_len) {
        return None;
    }
    let max_cost = match min_len {
        3 => {
            let q_cons = qs.iter().filter(|c| !is_vowel(**c)).count();
            let c_cons = cs.iter().filter(|c| !is_vowel(**c)).count();
            if max_len > 4 || q_cons != c_cons {
                return None;
            }
            2
        }
        4..=5 => 2,
        _ => (max_len / 2).clamp(2, 4),
    };
    let cost = weighted_edit_distance(&qs, &cs);
    if cost <= max_cost {
        Some(1 + cost as u8)
    } else {
        None
    }
}

/// Scores how well every word in `query_words` fits `candidate_words` (each query word matched to a distinct
/// candidate word where possible). Returns `(total_score, extra_candidate_words)`.
fn phrase_near_score(query_words: &[String], candidate_words: &[String]) -> Option<(u16, u8)> {
    if query_words.is_empty() || candidate_words.is_empty() {
        return None;
    }
    let mut used = vec![false; candidate_words.len()];
    let mut total: u16 = 0;
    let mut matched_all = true;
    for q in query_words {
        let mut best: Option<(u8, usize)> = None;
        for (idx, c) in candidate_words.iter().enumerate() {
            if used[idx] {
                continue;
            }
            if let Some(score) = word_near_score(q, c) {
                if best.is_none_or(|(b, _)| score < b) {
                    best = Some((score, idx));
                }
            }
        }
        if let Some((score, idx)) = best {
            used[idx] = true;
            total = total.saturating_add(u16::from(score));
        } else {
            matched_all = false;
            break;
        }
    }
    if matched_all {
        let extra = candidate_words
            .len()
            .saturating_sub(query_words.len())
            .min(usize::from(u8::MAX)) as u8;
        return Some((total, extra));
    }

    // Dictation sometimes splits one foreign name into two short words (e.g. "Joe Queen" for "Joaquín",
    // "tu ka" for "Tuukka"). Only join when neither word already matched exact (score 0), so
    // "Person B" never joins to match "Person A".
    if query_words.len() == 2
        && !query_words
            .iter()
            .any(|q| candidate_words.iter().any(|c| q == c))
    {
        let joined = format!("{}{}", query_words[0], query_words[1]);
        let mut best_joined: Option<u8> = None;
        for c in candidate_words {
            if let Some(score) = word_near_score(&joined, c) {
                if best_joined.is_none_or(|b| score < b) {
                    best_joined = Some(score);
                }
            }
        }
        if let Some(score) = best_joined {
            let extra = candidate_words
                .len()
                .saturating_sub(1)
                .min(usize::from(u8::MAX)) as u8;
            return Some((u16::from(score).saturating_add(1), extra));
        }
    }
    None
}

/// Best near-match score for `query_words` against a person's name, aliases, notes, or organization.
pub fn person_near_match(person: &Person, query_words: &[String]) -> Option<NearMatch> {
    if query_words.is_empty() {
        return None;
    }
    let mut best: Option<NearMatch> = None;
    let mut consider = |phrase: &str, source_rank: u8, whole_only: bool| {
        let cand = folded_words(phrase);
        if let Some((score, extra_words)) = phrase_near_score(query_words, &cand) {
            if whole_only && extra_words != 0 {
                return;
            }
            let m = NearMatch {
                score,
                source_rank,
                extra_words,
            };
            if best.is_none_or(|prev| m < prev) {
                best = Some(m);
            }
        }
    };

    // 0: primary name
    consider(&person.details.name, 0, false);

    // 1: nicknames / aliases and note segments (e.g. "my brother", "Charly")
    for item in &person.details.items {
        if let Item::Alias(alias) = item {
            consider(alias, 1, false);
            for part in other_names_in(alias) {
                consider(&part, 1, false);
            }
        }
    }
    if let Some(note) = person.details.note.as_deref() {
        for part in other_names_in(note) {
            consider(&part, 1, true);
        }
    }

    // 2: organization
    if let Some(org) = person.details.organization.as_deref() {
        consider(org, 2, false);
    }

    best
}

/// Keeps only the closest tier of near matches so an exact sound-key hit (e.g. `Tuka` -> `Tuukka`)
/// is not diluted by weaker edit-distance hits, while tied sound-alikes (`Stefan` & `Stephan`) are
/// all preserved together in deterministic best-first order.
pub fn keep_best_tier<T>(mut scored: Vec<(NearMatch, String, T)>, limit: usize) -> Vec<T> {
    if scored.is_empty() {
        return Vec::new();
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let best_score = scored[0].0.score;
    scored
        .into_iter()
        .filter(|(m, _, _)| m.score <= best_score)
        .take(limit)
        .map(|(_, _, item)| item)
        .collect()
}

/// Whether `query` matches `value` at a word boundary (every accent-folded query word is a prefix
/// of an accent-folded word in `value`), so typing `"han"` finds `"Hannah"` and `"Alv"` finds
/// `"Álvaro"`, while `"ann"` does not match inside `"Hannah"`.
pub fn matches_word_prefixes(value: &str, query: &str) -> bool {
    let q_words = folded_words(query);
    if q_words.is_empty() {
        return false;
    }
    let v_words = folded_words(value);
    q_words
        .iter()
        .all(|qw| v_words.iter().any(|vw| vw.starts_with(qw)))
}

/// Spoken-letter confusion pairs when a person spells a name aloud (English & Spanish alphabet:
/// `M/N`, `I/E/Y`, `K/J/A`, `B/P/D/T/V/C/G/Z`, `F/S/X`). Used ONLY for spelled letter rows, never
/// for ordinary spoken words, so `Nina` does not collide with `Mina`.
fn spelled_letter_confusion(a: char, b: char) -> bool {
    const GROUPS: &[&[char]] = &[
        &['m', 'n'],
        &['i', 'e', 'y'],
        &['k', 'j', 'a'],
        &['b', 'p', 'd', 't', 'v', 'c', 'g', 'z'],
        &['f', 's', 'x'],
    ];
    GROUPS
        .iter()
        .any(|group| group.contains(&a) && group.contains(&b))
}

fn spelled_edit_distance(a: &[char], b: &[char]) -> usize {
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i * 2;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j * 2;
    }
    for i in 1..=n {
        for j in 1..=m {
            let sub_cost = if a[i - 1] == b[j - 1] {
                0
            } else if spelled_letter_confusion(a[i - 1], b[j - 1])
                || phonetic_pair(a[i - 1], b[j - 1])
                || (is_vowel(a[i - 1]) && is_vowel(b[j - 1]))
            {
                1
            } else {
                2
            };
            // Dropping/inserting a duplicate of an adjacent letter (e.g. `RIKA` vs `RIIKKA`) costs 1.
            let del_dup = (i > 1 && a[i - 1] == a[i - 2]) || (i < n && a[i - 1] == a[i]);
            let ins_dup = (j > 1 && b[j - 1] == b[j - 2]) || (j < m && b[j - 1] == b[j]);
            let del_cost = if del_dup { 1 } else { 2 };
            let ins_cost = if ins_dup { 1 } else { 2 };
            let mut best = (dp[i - 1][j] + del_cost)
                .min(dp[i][j - 1] + ins_cost)
                .min(dp[i - 1][j - 1] + sub_cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(dp[i - 2][j - 2] + 2);
            }
            // Non-rhotic post-vocalic `r` merges with its preceding vowel into one vowel sound
            // (e.g. `Jyrki` (`jirki`) <-> `Jakey` (`jaki`), `my car` (`mikar`) <-> `Mikka` (`mika`)).
            if i > 1
                && is_vowel(a[i - 2])
                && a[i - 1] == 'r'
                && (i == n || !is_vowel(a[i]))
                && is_vowel(b[j - 1])
            {
                best = best.min(dp[i - 2][j - 1] + 1);
            }
            if j > 1
                && is_vowel(b[j - 2])
                && b[j - 1] == 'r'
                && (j == m || !is_vowel(b[j]))
                && is_vowel(a[i - 1])
            {
                best = best.min(dp[i - 1][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }
    dp[n][m]
}

fn spoken_letter_name(word: &str) -> Option<(char, bool)> {
    // `(letter, unambiguous_alone)`: unambiguous letter names (`em`, `kay`, `aitch`, `double`)
    // can start a spelled run; ambiguous English words (`eye`, `are`, `see`, `you`, `why`, `bee`,
    // `tea`, `pea`, `oh`, `jay`, `dee`) only count when adjacent to other spelled tokens.
    match word {
        "em" | "eme" => Some(('m', true)),
        "en" | "ene" => Some(('n', true)),
        "ef" | "efe" => Some(('f', true)),
        "el" | "ele" => Some(('l', true)),
        "es" | "ese" => Some(('s', true)),
        "ex" | "equis" => Some(('x', true)),
        "aitch" | "hache" => Some(('h', true)),
        "kay" | "ka" => Some(('k', true)),
        "jota" => Some(('j', true)),
        "cee" => Some(('c', true)),
        "gee" => Some(('g', true)),
        "vee" | "uve" => Some(('v', true)),
        "zee" | "zed" | "zeta" => Some(('z', true)),
        "cue" | "cu" => Some(('q', true)),
        "ay" | "eh" => Some(('a', false)),
        "bee" => Some(('b', false)),
        "dee" => Some(('d', false)),
        "ee" => Some(('e', false)),
        "eye" => Some(('i', false)),
        "jay" => Some(('j', false)),
        "oh" => Some(('o', false)),
        "pee" | "pea" => Some(('p', false)),
        "ar" | "are" => Some(('r', false)),
        "tee" | "tea" => Some(('t', false)),
        "you" => Some(('u', false)),
        "why" => Some(('y', false)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct SpelledQuery {
    /// Exact literal spelled word (folded ASCII lowercase), e.g. `"riikka"`, `"quinn"`, `"zoe"`.
    pub primary: String,
    /// Exact reading when `"double u"` meant two `u` letters (e.g. `"T double U double K A"` -> `"tuukka"`).
    pub double_u_exact: Option<String>,
    /// True when the spelled row ended in a bare `"double"`/`"triple"` with no letter after it
    /// (cut-off dictation such as `"M. Double I double"`): must never auto-dial.
    pub unfinished: bool,
    /// Optional alternate readings when dictation heard `"double"` as `"w"` (e.g. `R W I W K A`).
    pub alternates: Vec<String>,
    /// Non-spelled words from the rest of the query (e.g. `"mobile"`, `"work"`).
    pub other_words: Vec<String>,
    /// Non-spelled words appearing strictly after the spelled span (e.g. `"martin"` in `"J. R. R. Martin"`).
    pub trailing_words: Vec<String>,
}

/// Extracts a spelled letter row from a query when the person spelled a name aloud
/// (`"R I I K K A"`, `"R-I-I-K-K-A"`, `"R, double I, double K, A"`, `"ar double i double k a"`,
/// `"R as in Romeo, I, I, K, K, A"`, `"Call Rika, R-I-I-KKA"`).
///
/// Prefers the last valid spelled row of >= 3 letters over any misheard word before it.
pub fn extract_spelled_query(query: &str) -> Option<SpelledQuery> {
    // Preserve raw case per token so we can detect Parakeet's all-caps merged tails like `KKA` / `KA`.
    let raw_tokens: Vec<&str> = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .collect();
    if raw_tokens.len() < 2 {
        return None;
    }
    let folded_tokens: Vec<String> = raw_tokens.iter().map(|t| fold_latin(t)).collect();
    let is_all_caps_short = |idx: usize| -> bool {
        let raw = raw_tokens[idx];
        let chars: Vec<char> = raw.chars().collect();
        (2..=3).contains(&chars.len())
            && chars.iter().all(|c| c.is_alphabetic() && c.is_uppercase())
    };
    let single_alpha = |idx: usize| -> Option<char> {
        let mut chars = folded_tokens[idx].chars();
        let ch = chars.next()?;
        if chars.next().is_none() && ch.is_alphabetic() {
            Some(ch)
        } else {
            None
        }
    };

    struct SpelledSpan {
        start: usize,
        end: usize,
        letters: Vec<char>,
        letters_uu: Vec<char>,
        letters_no_filler: Vec<char>,
        unfinished: bool,
    }

    // Find all maximal spelled spans `[start..end)` and keep the best (longest / latest) valid one.
    let mut best_span: Option<SpelledSpan> = None;
    let mut start = 0;
    while start < raw_tokens.len() {
        let mut i = start;
        let mut letters: Vec<char> = Vec::new();
        let mut letters_uu: Vec<char> = Vec::new();
        let mut letters_no_filler: Vec<char> = Vec::new();
        let mut strong_tokens: usize = 0; // single-letter tokens, multipliers, phonetic phrases, or all-caps chunks
        let mut token_steps: usize = 0;
        let mut has_explicit_marker = false;
        let mut unfinished = false;
        while i < raw_tokens.len() {
            let f = folded_tokens[i].as_str();
            // Handle dangling "double"/"triple" with no letter after it (cut-off spelling).
            if matches!(f, "double" | "doble" | "triple") && i + 1 == raw_tokens.len() {
                if !letters.is_empty() {
                    unfinished = true;
                    has_explicit_marker = true;
                    token_steps += 1;
                    i += 1;
                }
                break;
            }
            // Handle "double u" / "double you": `'w'` in primary, plus `'u','u'` in `letters_uu` when literal `"u"`.
            if matches!(f, "double" | "doble")
                && i + 1 < raw_tokens.len()
                && matches!(folded_tokens[i + 1].as_str(), "u" | "you")
            {
                letters.push('w');
                letters_no_filler.push('w');
                if folded_tokens[i + 1] == "u" {
                    letters_uu.push('u');
                    letters_uu.push('u');
                } else {
                    letters_uu.push('w');
                }
                strong_tokens += 1;
                token_steps += 1;
                has_explicit_marker = true;
                i += 2;
                continue;
            }
            // Handle "double <L>" / "triple <L>" (including Parakeet's merged "double KA" -> KKA).
            if matches!(f, "double" | "doble" | "triple") && i + 1 < raw_tokens.len() {
                let count = if f == "triple" { 3 } else { 2 };
                if let Some(ch) = single_alpha(i + 1)
                    .or_else(|| spoken_letter_name(&folded_tokens[i + 1]).map(|(c, _)| c))
                {
                    for _ in 0..count {
                        letters.push(ch);
                        letters_uu.push(ch);
                        letters_no_filler.push(ch);
                    }
                    strong_tokens += 1;
                    token_steps += 1;
                    has_explicit_marker = true;
                    i += 2;
                    continue;
                } else if is_all_caps_short(i + 1) {
                    let mut chars = folded_tokens[i + 1].chars();
                    if let Some(first) = chars.next() {
                        for _ in 0..count {
                            letters.push(first);
                            letters_uu.push(first);
                            letters_no_filler.push(first);
                        }
                        for ch in chars {
                            letters.push(ch);
                            letters_uu.push(ch);
                            letters_no_filler.push(ch);
                        }
                        strong_tokens += 1;
                        token_steps += 1;
                        has_explicit_marker = true;
                        i += 2;
                        continue;
                    }
                } else {
                    // Dangling "double"/"triple" before a non-letter word (e.g. "A double N double work"):
                    // treat as cut-off unfinished spelling so shorter contacts never auto-dial.
                    if !letters.is_empty() {
                        unfinished = true;
                        has_explicit_marker = true;
                        token_steps += 1;
                        i += 1;
                    }
                    break;
                }
            }
            // Handle "<L> as in <word>" / "<L> for <word>" / "<L> like <word>".
            if let Some(ch) = single_alpha(i)
                .or_else(|| spoken_letter_name(f).filter(|(_, u)| *u).map(|(c, _)| c))
            {
                if i + 3 < raw_tokens.len()
                    && folded_tokens[i + 1] == "as"
                    && folded_tokens[i + 2] == "in"
                {
                    letters.push(ch);
                    letters_uu.push(ch);
                    letters_no_filler.push(ch);
                    strong_tokens += 1;
                    token_steps += 1;
                    has_explicit_marker = true;
                    i += 4;
                    continue;
                }
                if i + 2 < raw_tokens.len()
                    && matches!(folded_tokens[i + 1].as_str(), "for" | "like")
                    && single_alpha(i + 2).is_none()
                {
                    letters.push(ch);
                    letters_uu.push(ch);
                    letters_no_filler.push(ch);
                    strong_tokens += 1;
                    token_steps += 1;
                    has_explicit_marker = true;
                    i += 3;
                    continue;
                }
            }
            // Single letter token.
            if let Some(ch) = single_alpha(i) {
                // Don't start a spelled run on plain lowercase English "a" or "i" unless followed by another spelled token.
                let plain_article = matches!(raw_tokens[i], "a" | "i") && letters.is_empty();
                let next_is_spelled = i + 1 < raw_tokens.len()
                    && (single_alpha(i + 1).is_some()
                        || matches!(folded_tokens[i + 1].as_str(), "double" | "doble" | "triple")
                        || is_all_caps_short(i + 1)
                        || spoken_letter_name(&folded_tokens[i + 1]).is_some());
                if plain_article && !next_is_spelled {
                    break;
                }
                letters.push(ch);
                letters_uu.push(ch);
                // Keep literal `A` in `primary` (so "A double N A" -> "anna"); only drop lowercase
                // dictation filler "a" before "double"/"doble" inside the alternate reading.
                let is_filler_a = raw_tokens[i] == "a"
                    && i + 2 < raw_tokens.len()
                    && matches!(folded_tokens[i + 1].as_str(), "double" | "doble");
                if !is_filler_a {
                    letters_no_filler.push(ch);
                }
                strong_tokens += 1;
                token_steps += 1;
                if raw_tokens[i].chars().all(|c| c.is_uppercase()) {
                    has_explicit_marker = true;
                }
                i += 1;
                continue;
            }
            // Parakeet merged all-caps tail inside an already-started spelled run (e.g. `M I I KKA`).
            if !letters.is_empty() && is_all_caps_short(i) {
                letters.extend(folded_tokens[i].chars());
                letters_uu.extend(folded_tokens[i].chars());
                letters_no_filler.extend(folded_tokens[i].chars());
                strong_tokens += 1;
                token_steps += 1;
                has_explicit_marker = true;
                i += 1;
                continue;
            }
            // Spoken letter name: unambiguous anywhere, or ambiguous when already in a spelled run
            // (or followed by another spelled token).
            if let Some((ch, unambiguous)) = spoken_letter_name(f) {
                let next_is_spelled = i + 1 < raw_tokens.len()
                    && (single_alpha(i + 1).is_some()
                        || matches!(folded_tokens[i + 1].as_str(), "double" | "doble" | "triple")
                        || spoken_letter_name(&folded_tokens[i + 1]).is_some());
                if unambiguous || !letters.is_empty() || next_is_spelled {
                    letters.push(ch);
                    letters_uu.push(ch);
                    letters_no_filler.push(ch);
                    if unambiguous {
                        strong_tokens += 1;
                        has_explicit_marker = true;
                    }
                    token_steps += 1;
                    i += 1;
                    continue;
                }
            }
            break;
        }
        // Valid spelled row: >= 3 letters, >= 2 steps (or explicit multiplier), and at least 2 strong tokens
        // (or 1 explicit marker like `double` / `as in` / all-caps).
        let valid = letters.len() >= 3
            && token_steps >= 2
            && (strong_tokens >= 2 || (has_explicit_marker && strong_tokens >= 1));
        if valid {
            let take = match &best_span {
                None => true,
                Some(prev) => letters.len() >= prev.letters.len(),
            };
            if take {
                best_span = Some(SpelledSpan {
                    start,
                    end: i,
                    letters,
                    letters_uu,
                    letters_no_filler,
                    unfinished,
                });
            }
            start = i;
        } else {
            start += 1;
        }
    }

    let SpelledSpan {
        start: span_start,
        end: span_end,
        letters,
        letters_uu,
        letters_no_filler,
        unfinished,
    } = best_span?;
    let primary: String = letters.iter().collect();
    let double_u_str: String = letters_uu.iter().collect();
    let double_u_exact = (double_u_str != primary).then_some(double_u_str);

    // Alternate readings: `double u -> uu`, lowercase filler `"a"` dropped before `"double"`,
    // and `"double"` misheard as `"w"` inside a spelled row (e.g. `R W I W K A`).
    let mut alternates = Vec::new();
    if let Some(ref uu) = double_u_exact {
        alternates.push(uu.clone());
    }
    let no_filler: String = letters_no_filler.iter().collect();
    if no_filler != primary && no_filler.len() >= 3 && !alternates.contains(&no_filler) {
        alternates.push(no_filler);
    }
    if letters.contains(&'w') {
        let mut alt = String::with_capacity(letters.len() + 2);
        let mut k = 0;
        while k < letters.len() {
            if letters[k] == 'w' && k + 1 < letters.len() && letters[k + 1] != 'w' {
                alt.push(letters[k + 1]);
                alt.push(letters[k + 1]);
                k += 2;
            } else {
                alt.push(letters[k]);
                k += 1;
            }
        }
        if alt != primary && alt.len() >= 3 && !alternates.contains(&alt) {
            alternates.push(alt);
        }
    }

    let other_words = folded_tokens
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx < span_start || *idx >= span_end)
        .map(|(_, w)| w.clone())
        .collect();
    let trailing_words = folded_tokens.iter().skip(span_end).cloned().collect();

    Some(SpelledQuery {
        primary,
        double_u_exact,
        unfinished,
        alternates,
        other_words,
        trailing_words,
    })
}

/// Prefix stem of a spelled row used to detect other contacts whose name begins with the
/// heard letters when a spelling was cut off or not an exact whole-word match
/// (e.g. `"mii"` for `"M. Double I double"`, `"M double I A"`, `"M. Double I double a"`).
pub fn spelled_prefix_stem(query: &SpelledQuery) -> Option<String> {
    if query.unfinished {
        return (query.primary.chars().count() >= 3).then(|| query.primary.clone());
    }
    let mut chars: Vec<char> = query.primary.chars().collect();
    if chars.len() < 4 {
        return None;
    }
    // Strip trailing repeated copies of the last character (e.g. `miiaa` -> `miia`),
    // then strip the final character (`miia` -> `rii`) so a cut-off or misheard ending
    // still detects contacts beginning with the heard prefix (`rii` -> `riikka`).
    let last = *chars.last()?;
    while chars.len() > 3 && chars.last() == Some(&last) {
        chars.pop();
    }
    (chars.len() >= 3).then(|| chars.into_iter().collect())
}

/// Single folded words and consecutive multi-word concatenations of real (2+ char) words
/// (`"veikko"`, `"halonen"`, `"veikkohalonen"`) paired with the word count covered by each span.
/// Single-letter initials (`"J. R. R."`, `"A. B. C."`) are never concatenated into a spelled span.
fn phrase_spelled_candidates(phrase: &str) -> Vec<(String, usize)> {
    let words = folded_words(phrase);
    let mut out = Vec::with_capacity(words.len() * 2);
    for w in &words {
        out.push((w.clone(), 1));
    }
    for start in 0..words.len() {
        if words[start].chars().count() < 2 {
            continue;
        }
        let mut joined = words[start].clone();
        for (offset, next) in words[start + 1..].iter().enumerate() {
            if next.chars().count() < 2 {
                break;
            }
            joined.push_str(next);
            out.push((joined.clone(), offset + 2));
        }
    }
    out
}

/// Whether every trailing non-qualifier word after a spelled span fits `person`'s name, organization, or aliases.
pub fn person_matches_trailing_words(person: &Person, trailing: &[String]) -> bool {
    if trailing.is_empty() {
        return true;
    }
    let mut target_words = folded_words(&person.details.name);
    if let Some(org) = person.details.organization.as_deref() {
        target_words.extend(folded_words(org));
    }
    for item in &person.details.items {
        if let Item::Alias(alias) = item {
            target_words.extend(folded_words(alias));
        }
    }
    trailing
        .iter()
        .all(|word| target_words.iter().any(|tw| tw == word))
}

/// Whether any word or consecutive multi-word span in `person`'s primary name or aliases begins with `prefix`.
pub fn person_word_starts_with(person: &Person, prefix: &str) -> bool {
    if prefix.is_empty() {
        return false;
    }
    let starts = |phrase: &str| {
        phrase_spelled_candidates(phrase)
            .iter()
            .any(|(cand, _)| cand.starts_with(prefix))
    };
    if starts(&person.details.name) {
        return true;
    }
    person.details.items.iter().any(|item| match item {
        Item::Alias(alias) => starts(alias),
        _ => false,
    })
}

/// Scores a spelled letter sequence against a single candidate contact word or joined multi-word name.
/// Returns `Some(0)` on exact accent-folded spelling, `Some(1)` on identical sound key,
/// or `Some(2..)` on bounded spoken-letter confusion distance (`M/N`, `I/E/Y`, `K/J/A`, etc.).
pub fn spelled_word_score(spelled: &str, candidate_folded: &str) -> Option<u8> {
    if spelled.is_empty() || candidate_folded.is_empty() {
        return None;
    }
    if spelled == candidate_folded {
        return Some(0);
    }
    let sp: Vec<char> = spelled.chars().collect();
    let cand: Vec<char> = candidate_folded.chars().collect();
    if sound_word(spelled) == sound_word(candidate_folded) && sound_word(spelled).len() >= 2 {
        return Some(1);
    }
    let min_len = sp.len().min(cand.len());
    let max_len = sp.len().max(cand.len());
    if min_len < 3 || max_len.saturating_sub(min_len) > 2 {
        return None;
    }
    let max_cost = match min_len {
        3 => 2,
        4..=5 => 3,
        _ => 4,
    };
    let cost = spelled_edit_distance(&sp, &cand);
    if cost <= max_cost {
        Some(1 + cost as u8)
    } else {
        None
    }
}

/// Exact accent-folded match of a spelled query against a single word or consecutive multi-word span
/// (e.g. `"V-E-I-K-K-O H-A-L-O-N-E-N"` -> `"veikkohalonen"`) in a person's name or aliases.
pub fn person_spelled_exact(person: &Person, query: &SpelledQuery) -> bool {
    let matches_word = |spelled: &str| {
        let matches_phrase = |phrase: &str| {
            phrase_spelled_candidates(phrase)
                .iter()
                .any(|(cand, _)| cand == spelled)
        };
        if matches_phrase(&person.details.name) {
            return true;
        }
        person.details.items.iter().any(|item| match item {
            Item::Alias(alias) => matches_phrase(alias),
            _ => false,
        })
    };
    matches_word(&query.primary) || query.double_u_exact.as_deref().is_some_and(matches_word)
}

/// Whether every spoken query word has the exact same phonetic skeleton (`sound_word`)
/// as a word in `person`'s primary name (or organization when `include_org` is true).
/// Strictly requires exact `sound_word` equality (no edit distance) so merely similar names
/// never match, and ignores 1-letter tokens so initials never collide.
pub fn person_matches_same_sound(
    person: &Person,
    query_words: &[String],
    include_org: bool,
) -> bool {
    if query_words.is_empty() {
        return false;
    }
    let q_sounds: Vec<String> = query_words
        .iter()
        .map(|w| sound_word(&fold_latin(w)))
        .collect();
    if q_sounds.iter().any(|s| s.chars().count() < 2) {
        return false;
    }
    let mut target_sounds: Vec<String> = folded_words(&person.details.name)
        .into_iter()
        .map(|w| sound_word(&w))
        .collect();
    if include_org {
        if let Some(org) = person.details.organization.as_deref() {
            target_sounds.extend(folded_words(org).into_iter().map(|w| sound_word(&w)));
        }
    }
    q_sounds
        .iter()
        .all(|qs| target_sounds.iter().any(|ts| ts == qs))
}

/// Best near-match score for a spelled query (primary + alternates) against a person's name or aliases.
pub fn person_spelled_near(person: &Person, query: &SpelledQuery) -> Option<NearMatch> {
    let mut best: Option<NearMatch> = None;
    let mut consider = |phrase: &str, source_rank: u8| {
        let total_words = folded_words(phrase).len();
        let candidates = phrase_spelled_candidates(phrase);
        for (alt_idx, spelled) in std::iter::once(&query.primary)
            .chain(query.alternates.iter())
            .enumerate()
        {
            let alt_penalty: u16 = if alt_idx == 0 { 0 } else { 1 };
            for (cand, span_len) in &candidates {
                if let Some(word_score) = spelled_word_score(spelled, cand) {
                    let extra = total_words
                        .saturating_sub(*span_len)
                        .min(usize::from(u8::MAX)) as u8;
                    let m = NearMatch {
                        score: u16::from(word_score).saturating_add(alt_penalty),
                        source_rank,
                        extra_words: extra,
                    };
                    if best.is_none_or(|prev| m < prev) {
                        best = Some(m);
                    }
                }
            }
        }
    };
    consider(&person.details.name, 0);
    for item in &person.details.items {
        if let Item::Alias(alias) = item {
            consider(alias, 1);
        }
    }
    best
}
