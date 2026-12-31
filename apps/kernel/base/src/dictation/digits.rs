// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Post-model spoken-number and clock-time formatting for English, Spanish, Finnish,
//! and mixed utterances. Converts spoken numbers, clock times, decimals, and dotted
//! version strings into digits while leaving ordinary prose number words ("one of them",
//! "uno de ellos", "yksi heistä", "cien vueltas") untouched.

#[derive(Debug, Clone)]
enum Part {
    Word { raw: String, lower: String },
    Sep(String),
}

const TIME_CUES: &[&str] = &[
    "at", "from", "to", "before", "until", "after", "by", "around", "las", "kello", "klo",
];

const UNIT_AFTER: &[&str] = &[
    "euro",
    "euros",
    "euroa",
    "dollar",
    "dollars",
    "dólar",
    "dólares",
    "dolares",
    "km",
    "kg",
    "mg",
    "ml",
    "gb",
    "mb",
    "kb",
    "ms",
    "hz",
    "kilometriä",
    "metriä",
    "grammaa",
];

/// Rewrites spoken numbers, clock times, decimals, and dotted version strings into digits.
pub fn format_spoken_digits(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let parts = tokenize_preserving(text);
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut prev_word_lower = String::new();
    let mut prev_sep = String::new();
    let mut prev_word_was_clock = false;
    let mut prev_prev_word_was_clock = false;

    while i < parts.len() {
        match &parts[i] {
            Part::Sep(sep) => {
                out.push_str(sep);
                prev_sep.clone_from(sep);
                if !sep.chars().all(char::is_whitespace) {
                    prev_word_was_clock = false;
                    prev_prev_word_was_clock = false;
                }
                i += 1;
            }
            Part::Word { raw, lower } => {
                // 1. Currency prefix: "€1250" -> "1250 euros"
                if let Some(rest) = raw.strip_prefix('€') {
                    if !rest.is_empty()
                        && rest
                            .chars()
                            .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
                    {
                        out.push_str(rest);
                        out.push_str(" euros");
                        prev_word_lower = "euros".to_owned();
                        prev_sep.clear();
                        prev_prev_word_was_clock = prev_word_was_clock;
                        prev_word_was_clock = false;
                        i += 1;
                        continue;
                    }
                }

                // 2. Dotted version numbers: "zero point one point four" -> "0.1.4"
                if let Some((formatted, next_i)) = try_version(&parts, i) {
                    out.push_str(&formatted);
                    prev_word_lower = formatted;
                    prev_sep.clear();
                    prev_prev_word_was_clock = prev_word_was_clock;
                    prev_word_was_clock = false;
                    i = next_i;
                    continue;
                }

                // 3. Spoken decimals: "forty two point five zero" -> "42.50"
                if let Some((formatted, next_i)) = try_decimal(&parts, i) {
                    out.push_str(&formatted);
                    prev_word_lower = formatted;
                    prev_sep.clear();
                    prev_prev_word_was_clock = prev_word_was_clock;
                    prev_word_was_clock = false;
                    i = next_i;
                    continue;
                }

                // 4. Clock times after time cues (or ", 9.30" quarter-hour form)
                let after_time_cue = TIME_CUES.contains(&prev_word_lower.as_str());
                let after_comma = prev_sep.contains(',');
                if after_time_cue {
                    if let Some((formatted, next_i)) = try_clock_time(
                        &parts,
                        i,
                        prev_word_lower.as_str(),
                        prev_prev_word_was_clock,
                    ) {
                        out.push_str(&formatted);
                        prev_word_lower = formatted;
                        prev_sep.clear();
                        prev_prev_word_was_clock = prev_word_was_clock;
                        prev_word_was_clock = true;
                        i = next_i;
                        continue;
                    }
                } else if after_comma {
                    if let Some(formatted) = parse_dotted_quarter_time(raw) {
                        out.push_str(&formatted);
                        prev_word_lower = formatted;
                        prev_sep.clear();
                        prev_prev_word_was_clock = prev_word_was_clock;
                        prev_word_was_clock = true;
                        i += 1;
                        continue;
                    }
                }

                // 5. Four single spoken digits in a row: "three one four two" -> "3142"
                if let Some((formatted, next_i)) = try_four_single_digits(&parts, i) {
                    out.push_str(&formatted);
                    prev_word_lower = formatted;
                    prev_sep.clear();
                    prev_prev_word_was_clock = prev_word_was_clock;
                    prev_word_was_clock = false;
                    i = next_i;
                    continue;
                }

                // 6. Spoken cardinals >= 100 (EN, ES, FI)
                if let Some((formatted, next_i)) = try_large_cardinal(&parts, i) {
                    out.push_str(&formatted);
                    prev_word_lower = formatted;
                    prev_sep.clear();
                    prev_prev_word_was_clock = prev_word_was_clock;
                    prev_word_was_clock = false;
                    i = next_i;
                    continue;
                }

                out.push_str(raw);
                prev_word_lower.clone_from(lower);
                prev_sep.clear();
                prev_prev_word_was_clock = prev_word_was_clock;
                prev_word_was_clock = is_formatted_clock_token(raw);
                i += 1;
            }
        }
    }
    out
}

fn tokenize_preserving(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut idx = 0usize;
    while idx < chars.len() {
        let (byte_start, ch) = chars[idx];
        if is_word_start(ch) {
            let mut end_idx = idx + 1;
            while end_idx < chars.len() {
                let c = chars[end_idx].1;
                if c.is_alphanumeric() || c == '\'' || c == '’' {
                    end_idx += 1;
                } else if (c == '.' || c == ':' || c == ',')
                    && end_idx > idx
                    && chars[end_idx - 1].1.is_ascii_digit()
                    && end_idx + 1 < chars.len()
                    && chars[end_idx + 1].1.is_ascii_digit()
                {
                    end_idx += 1;
                } else if c == '-'
                    && end_idx > idx
                    && chars[end_idx - 1].1.is_alphabetic()
                    && end_idx + 1 < chars.len()
                    && chars[end_idx + 1].1.is_alphabetic()
                {
                    end_idx += 1;
                } else {
                    break;
                }
            }
            // Trim trailing apostrophe if any
            while end_idx > idx + 1 && matches!(chars[end_idx - 1].1, '\'' | '’') {
                end_idx -= 1;
            }
            let byte_end = if end_idx < chars.len() {
                chars[end_idx].0
            } else {
                text.len()
            };
            let raw = &text[byte_start..byte_end];
            parts.push(Part::Word {
                raw: raw.to_owned(),
                lower: raw.to_lowercase(),
            });
            idx = end_idx;
        } else {
            let mut end_idx = idx + 1;
            while end_idx < chars.len() && !is_word_start(chars[end_idx].1) {
                end_idx += 1;
            }
            let byte_end = if end_idx < chars.len() {
                chars[end_idx].0
            } else {
                text.len()
            };
            parts.push(Part::Sep(text[byte_start..byte_end].to_owned()));
            idx = end_idx;
        }
    }
    parts
}

fn is_word_start(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '€'
}

fn is_space_sep(parts: &[Part], idx: usize) -> bool {
    matches!(parts.get(idx), Some(Part::Sep(s)) if !s.is_empty() && s.chars().all(char::is_whitespace))
}

fn word_at(parts: &[Part], idx: usize) -> Option<(&str, &str)> {
    match parts.get(idx) {
        Some(Part::Word { raw, lower }) => Some((raw.as_str(), lower.as_str())),
        _ => None,
    }
}

fn collect_space_words<'a>(
    parts: &'a [Part],
    start: usize,
    max_words: usize,
) -> Vec<(usize, &'a str, &'a str)> {
    let mut out = Vec::new();
    let mut idx = start;
    while out.len() < max_words {
        let Some((raw, lower)) = word_at(parts, idx) else {
            break;
        };
        out.push((idx, raw, lower));
        if is_space_sep(parts, idx + 1) {
            idx += 2;
        } else {
            break;
        }
    }
    out
}

fn en_one(w: &str) -> Option<u32> {
    Some(match w {
        "zero" | "oh" => 0,
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "five" => 5,
        "six" => 6,
        "seven" => 7,
        "eight" => 8,
        "nine" => 9,
        "ten" => 10,
        "eleven" => 11,
        "twelve" => 12,
        "thirteen" => 13,
        "fourteen" => 14,
        "fifteen" => 15,
        "sixteen" => 16,
        "seventeen" => 17,
        "eighteen" => 18,
        "nineteen" => 19,
        _ => return None,
    })
}

fn en_ten(w: &str) -> Option<u32> {
    Some(match w {
        "twenty" => 20,
        "thirty" => 30,
        "forty" => 40,
        "fifty" => 50,
        "sixty" => 60,
        "seventy" => 70,
        "eighty" => 80,
        "ninety" => 90,
        _ => return None,
    })
}

fn es_one(w: &str) -> Option<u32> {
    Some(match w {
        "cero" => 0,
        "uno" | "un" | "una" => 1,
        "dos" => 2,
        "tres" => 3,
        "cuatro" => 4,
        "cinco" => 5,
        "seis" => 6,
        "siete" => 7,
        "ocho" => 8,
        "nueve" => 9,
        "diez" => 10,
        "once" => 11,
        "doce" => 12,
        "trece" => 13,
        "catorce" => 14,
        "quince" => 15,
        "dieciséis" | "dieciseis" => 16,
        "diecisiete" => 17,
        "dieciocho" => 18,
        "diecinueve" => 19,
        "veinte" => 20,
        "veintiuno" | "veintiún" | "veintiun" => 21,
        "veintidós" | "veintidos" => 22,
        "veintitrés" | "veintitres" => 23,
        "veinticuatro" => 24,
        "veinticinco" => 25,
        "veintiséis" | "veintiseis" => 26,
        "veintisiete" => 27,
        "veintiocho" => 28,
        "veintinueve" => 29,
        _ => return None,
    })
}

fn es_ten(w: &str) -> Option<u32> {
    Some(match w {
        "treinta" => 30,
        "cuarenta" => 40,
        "cincuenta" => 50,
        "sesenta" => 60,
        "setenta" => 70,
        "ochenta" => 80,
        "noventa" => 90,
        _ => return None,
    })
}

fn es_hundred(w: &str) -> Option<u32> {
    Some(match w {
        "cien" | "ciento" => 100,
        "doscientos" | "doscientas" => 200,
        "trescientos" | "trescientas" => 300,
        "cuatrocientos" | "cuatrocientas" => 400,
        "quinientos" | "quinientas" => 500,
        "seiscientos" | "seiscientas" => 600,
        "setecientos" | "setecientas" => 700,
        "ochocientos" | "ochocientas" => 800,
        "novecientos" | "novecientas" => 900,
        _ => return None,
    })
}

fn fi_single_digit(w: &str) -> Option<u32> {
    Some(match w {
        "nolla" => 0,
        "yksi" => 1,
        "kaksi" => 2,
        "kolme" => 3,
        "neljä" | "nelja" => 4,
        "viisi" => 5,
        "kuusi" => 6,
        "seitsemän" | "seitseman" => 7,
        "kahdeksan" => 8,
        "yhdeksän" | "yhdeksan" => 9,
        _ => return None,
    })
}

fn any_single_digit(w: &str) -> Option<u32> {
    if w.len() == 1 && w.as_bytes()[0].is_ascii_digit() {
        return Some((w.as_bytes()[0] - b'0') as u32);
    }
    if let Some(v) = en_one(w) {
        if v <= 9 && w != "oh" {
            return Some(v);
        }
    }
    if let Some(v) = es_one(w) {
        if v <= 9 && w != "un" && w != "una" {
            return Some(v);
        }
    }
    fi_single_digit(w)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnPiece {
    None,
    ZeroLead,
    Unit,
    Teen,
    Ten,
    Hundred,
    Thousand,
}

fn parse_en_words(words: &[&str]) -> Option<u32> {
    if words.is_empty() {
        return None;
    }
    // Split hyphenated compounds such as "forty-two".
    let mut flat = Vec::new();
    for &w in words {
        for sub in w.split('-') {
            if !sub.is_empty() {
                flat.push(sub);
            }
        }
    }
    let mut total = 0u32;
    let mut current = 0u32;
    let mut saw = false;
    let mut prev = EnPiece::None;
    let mut saw_and = false;
    for (idx, &w) in flat.iter().enumerate() {
        if w == "and" {
            // In English numbers "and" is only valid once between a scale word ("hundred"/"thousand")
            // and a following smaller component, never trailing or joining separate clauses.
            if matches!(prev, EnPiece::Hundred | EnPiece::Thousand)
                && !saw_and
                && idx + 1 < flat.len()
            {
                saw_and = true;
                continue;
            }
            return None;
        }
        if let Some(v) = en_one(w) {
            if v == 0 {
                if prev != EnPiece::None {
                    return None;
                }
                prev = EnPiece::ZeroLead;
            } else if v <= 9 {
                // Units 1..=9 only follow start, leading zero ("oh nine"), tens (20..=90),
                // or a scale word ("hundred"/"thousand"); never another unit or teen ("five six").
                if !matches!(
                    prev,
                    EnPiece::None
                        | EnPiece::ZeroLead
                        | EnPiece::Ten
                        | EnPiece::Hundred
                        | EnPiece::Thousand
                ) {
                    return None;
                }
                current = current.checked_add(v)?;
                prev = EnPiece::Unit;
            } else {
                // Teens 10..=19 never add onto tens/units/teens ("twenty ten").
                if !matches!(prev, EnPiece::None | EnPiece::Hundred | EnPiece::Thousand) {
                    return None;
                }
                current = current.checked_add(v)?;
                prev = EnPiece::Teen;
            }
            saw = true;
            saw_and = false;
        } else if let Some(v) = en_ten(w) {
            // Tens 20..=90 never add onto another ten/unit/teen ("thirty twenty", "thirty thirty", "twenty twenty").
            if !matches!(prev, EnPiece::None | EnPiece::Hundred | EnPiece::Thousand) {
                return None;
            }
            current = current.checked_add(v)?;
            saw = true;
            prev = EnPiece::Ten;
            saw_and = false;
        } else if w == "hundred" {
            if matches!(prev, EnPiece::Hundred) || current >= 100 {
                return None;
            }
            current = current.max(1).checked_mul(100)?;
            saw = true;
            prev = EnPiece::Hundred;
            saw_and = false;
        } else if w == "thousand" {
            if total > 0 || prev == EnPiece::Thousand {
                return None;
            }
            total = total.checked_add(current.max(1).checked_mul(1000)?)?;
            current = 0;
            saw = true;
            prev = EnPiece::Thousand;
            saw_and = false;
        } else {
            return None;
        }
    }
    if saw_and {
        return None;
    }
    saw.then_some(total.checked_add(current)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EsPiece {
    None,
    Zero,
    Unit,
    TeenOrTwenty,
    Ten,
    Hundred,
    Thousand,
}

fn parse_es_words(words: &[&str]) -> Option<u32> {
    if words.is_empty() {
        return None;
    }
    let mut total = 0u32;
    let mut current = 0u32;
    let mut saw = false;
    let mut prev = EsPiece::None;
    let mut after_y = false;
    for (idx, &w) in words.iter().enumerate() {
        if w == "y" {
            // In Spanish numbers "y" only joins tens (30..90) with units (1..9),
            // never trailing or joining separate clauses ("cinco y guarda", "cinco y dos").
            if prev == EsPiece::Ten
                && !after_y
                && idx + 1 < words.len()
                && es_one(words[idx + 1]).is_some_and(|v| (1..=9).contains(&v))
            {
                after_y = true;
                continue;
            }
            return None;
        }
        if let Some(v) = es_one(w) {
            if v == 0 {
                if prev != EsPiece::None {
                    return None;
                }
                prev = EsPiece::Zero;
            } else if v <= 9 {
                if after_y {
                    after_y = false;
                } else if !matches!(prev, EsPiece::None | EsPiece::Hundred | EsPiece::Thousand) {
                    return None;
                }
                current = current.checked_add(v)?;
                prev = EsPiece::Unit;
            } else {
                if after_y || !matches!(prev, EsPiece::None | EsPiece::Hundred | EsPiece::Thousand)
                {
                    return None;
                }
                current = current.checked_add(v)?;
                prev = EsPiece::TeenOrTwenty;
            }
            saw = true;
        } else if let Some(v) = es_ten(w) {
            if after_y || !matches!(prev, EsPiece::None | EsPiece::Hundred | EsPiece::Thousand) {
                return None;
            }
            current = current.checked_add(v)?;
            saw = true;
            prev = EsPiece::Ten;
        } else if let Some(v) = es_hundred(w) {
            if after_y || !matches!(prev, EsPiece::None | EsPiece::Thousand) {
                return None;
            }
            current = current.checked_add(v)?;
            saw = true;
            prev = EsPiece::Hundred;
        } else if w == "mil" {
            if after_y || total > 0 || prev == EsPiece::Thousand {
                return None;
            }
            total = total.checked_add(current.max(1).checked_mul(1000)?)?;
            current = 0;
            saw = true;
            prev = EsPiece::Thousand;
        } else {
            return None;
        }
    }
    if after_y {
        return None;
    }
    saw.then_some(total.checked_add(current)?)
}

const FI_PIECES: &[(&str, u32)] = &[
    ("yhdeksänkymmentä", 90),
    ("yhdeksankymmenta", 90),
    ("kahdeksankymmentä", 80),
    ("kahdeksankymmenta", 80),
    ("seitsemänkymmentä", 70),
    ("seitsemankymmenta", 70),
    ("yhdeksäntoista", 19),
    ("yhdeksantoista", 19),
    ("kahdeksantoista", 18),
    ("seitsemäntoista", 17),
    ("seitsemantoista", 17),
    ("kuusikymmentä", 60),
    ("kuusikymmenta", 60),
    ("viisikymmentä", 50),
    ("viisikymmenta", 50),
    ("neljäkymmentä", 40),
    ("neljakymmenta", 40),
    ("kolmekymmentä", 30),
    ("kolmekymmenta", 30),
    ("kaksikymmentä", 20),
    ("kaksikymmenta", 20),
    ("yhdeksänsataa", 900),
    ("yhdeksansataa", 900),
    ("kahdeksansataa", 800),
    ("seitsemänsataa", 700),
    ("seitsemansataa", 700),
    ("kuusitoista", 16),
    ("viisitoista", 15),
    ("neljätoista", 14),
    ("neljatoista", 14),
    ("kolmetoista", 13),
    ("kaksitoista", 12),
    ("yksitoista", 11),
    ("kuusisataa", 600),
    ("viisisataa", 500),
    ("neljäsataa", 400),
    ("neljasataa", 400),
    ("kolmesataa", 300),
    ("kaksisataa", 200),
    ("yhdeksän", 9),
    ("yhdeksan", 9),
    ("kahdeksan", 8),
    ("seitsemän", 7),
    ("seitseman", 7),
    ("kymmenen", 10),
    ("tuhatta", 1000),
    ("tuhat", 1000),
    ("neljä", 4),
    ("nelja", 4),
    ("viisi", 5),
    ("kuusi", 6),
    ("kolme", 3),
    ("kaksi", 2),
    ("nolla", 0),
    ("yksi", 1),
    ("sata", 100),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum FiPiece {
    None,
    Zero,
    Unit,
    Teen,
    Ten,
    Hundred,
    Thousand,
}

fn parse_fi_words(words: &[&str]) -> Option<u32> {
    if words.is_empty() {
        return None;
    }
    let joined: String = words.iter().copied().collect();
    let mut rest = joined.as_str();
    let mut total = 0u32;
    let mut current = 0u32;
    let mut saw = false;
    let mut prev = FiPiece::None;
    while !rest.is_empty() {
        let mut matched = false;
        for &(tok, val) in FI_PIECES {
            if let Some(after) = rest.strip_prefix(tok) {
                if val == 1000 {
                    if total > 0 || prev == FiPiece::Thousand {
                        return None;
                    }
                    total = total.checked_add(current.max(1).checked_mul(1000)?)?;
                    current = 0;
                    prev = FiPiece::Thousand;
                } else if val >= 100 {
                    if !matches!(prev, FiPiece::None | FiPiece::Thousand) {
                        return None;
                    }
                    current = current.checked_add(val)?;
                    prev = FiPiece::Hundred;
                } else if val >= 20 {
                    if !matches!(prev, FiPiece::None | FiPiece::Hundred | FiPiece::Thousand) {
                        return None;
                    }
                    current = current.checked_add(val)?;
                    prev = FiPiece::Ten;
                } else if val >= 10 {
                    if !matches!(prev, FiPiece::None | FiPiece::Hundred | FiPiece::Thousand) {
                        return None;
                    }
                    current = current.checked_add(val)?;
                    prev = FiPiece::Teen;
                } else if val >= 1 {
                    if !matches!(
                        prev,
                        FiPiece::None | FiPiece::Ten | FiPiece::Hundred | FiPiece::Thousand
                    ) {
                        return None;
                    }
                    current = current.checked_add(val)?;
                    prev = FiPiece::Unit;
                } else {
                    if prev != FiPiece::None {
                        return None;
                    }
                    prev = FiPiece::Zero;
                }
                rest = after;
                saw = true;
                matched = true;
                break;
            }
        }
        if !matched {
            return None;
        }
    }
    saw.then_some(total.checked_add(current)?)
}

fn try_version(parts: &[Part], start: usize) -> Option<(String, usize)> {
    let ws = collect_space_words(parts, start, 9);
    if ws.len() < 5 {
        return None;
    }
    let first = any_single_digit(ws[0].2)?;
    let mut digits = vec![first];
    let mut pos = 1usize;
    while pos + 1 < ws.len() {
        if !matches!(ws[pos].2, "point" | "dot" | "punto" | "piste") {
            break;
        }
        let Some(d) = any_single_digit(ws[pos + 1].2) else {
            break;
        };
        digits.push(d);
        pos += 2;
    }
    if digits.len() < 3 {
        return None;
    }
    let last_part_idx = ws[pos - 1].0;
    let formatted = digits
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".");
    Some((formatted, last_part_idx + 1))
}

fn try_decimal(parts: &[Part], start: usize) -> Option<(String, usize)> {
    let ws = collect_space_words(parts, start, 12);
    // Find separator "point" (EN) or "punto"/"coma" (ES) within first 6 tokens.
    let sep_pos = ws
        .iter()
        .enumerate()
        .skip(1)
        .take(5)
        .find(|(_, (_, _, lw))| matches!(*lw, "point" | "punto" | "coma"))
        .map(|(idx, _)| idx)?;
    let sep_word = ws[sep_pos].2;
    let left_words: Vec<&str> = ws[..sep_pos].iter().map(|x| x.2).collect();
    let left_val: u32 =
        if left_words.len() == 1 && left_words[0].chars().all(|c| c.is_ascii_digit()) {
            left_words[0].parse().ok()?
        } else if sep_word == "point" {
            parse_en_words(&left_words)?
        } else {
            parse_es_words(&left_words)?
        };

    // Match longest valid right-hand side after separator (up to 4 words).
    let max_right = (ws.len() - sep_pos - 1).min(4);
    for rlen in (1..=max_right).rev() {
        let right_words: Vec<&str> = ws[sep_pos + 1..sep_pos + 1 + rlen]
            .iter()
            .map(|x| x.2)
            .collect();
        if right_words.len() == 1 && right_words[0].chars().all(|c| c.is_ascii_digit()) {
            let last_idx = ws[sep_pos + rlen].0;
            return Some((format!("{left_val}.{}", right_words[0]), last_idx + 1));
        }
        if sep_word == "point" {
            if right_words
                .iter()
                .all(|w| en_one(w).is_some_and(|v| v <= 9))
            {
                let frac: String = right_words
                    .iter()
                    .map(|w| char::from(b'0' + en_one(w).unwrap() as u8))
                    .collect();
                let last_idx = ws[sep_pos + rlen].0;
                return Some((format!("{left_val}.{frac}"), last_idx + 1));
            }
            if let Some(rv) = parse_en_words(&right_words) {
                let last_idx = ws[sep_pos + rlen].0;
                return Some((format!("{left_val}.{rv}"), last_idx + 1));
            }
        } else {
            if right_words
                .iter()
                .all(|w| es_one(w).is_some_and(|v| v <= 9))
            {
                let frac: String = right_words
                    .iter()
                    .map(|w| char::from(b'0' + es_one(w).unwrap() as u8))
                    .collect();
                let last_idx = ws[sep_pos + rlen].0;
                return Some((format!("{left_val}.{frac}"), last_idx + 1));
            }
            if let Some(rv) = parse_es_words(&right_words) {
                let last_idx = ws[sep_pos + rlen].0;
                return Some((format!("{left_val}.{rv}"), last_idx + 1));
            }
        }
    }
    None
}

fn parse_dotted_quarter_time(raw: &str) -> Option<String> {
    let (h, m) = raw.split_once('.')?;
    if (1..=2).contains(&h.len())
        && m.len() == 2
        && h.chars().all(|c| c.is_ascii_digit())
        && matches!(m, "00" | "15" | "30" | "45")
    {
        let hv: u32 = h.parse().ok()?;
        if hv <= 23 {
            return Some(format!("{hv:02}:{m}"));
        }
    }
    None
}

fn is_amount_or_count_unit(w: &str) -> bool {
    matches!(
        w,
        "euro"
            | "euros"
            | "eur"
            | "euroa"
            | "dollar"
            | "dollars"
            | "usd"
            | "pound"
            | "pounds"
            | "gbp"
            | "cent"
            | "cents"
            | "percent"
            | "prosenttia"
            | "bytes"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "ms"
            | "items"
            | "files"
            | "lines"
            | "words"
            | "people"
            | "users"
            | "days"
            | "weeks"
            | "months"
            | "years"
            | "minutes"
            | "seconds"
            | "points"
            | "kilos"
            | "kg"
            | "grams"
            | "meters"
            | "kilometers"
            | "km"
            | "miles"
            | "degrees"
            | "units"
            | "pages"
            | "steps"
            | "tokens"
            | "requests"
            | "metros"
            | "veces"
            | "personas"
            | "artículos"
            | "articulos"
            | "kertaa"
            | "kappaletta"
            | "ihmistä"
            | "ihmista"
            | "henkeä"
            | "henkea"
    )
}

/// Returns true when the token immediately after a candidate clock minute shows that the minute
/// word actually belongs to a following number/quantity ("hundred", "thousand", "million",
/// "point", "percent", or a count/currency unit such as "people"/"items"/"euros").
fn minute_belongs_to_following_number(parts: &[Part], after_idx: usize) -> bool {
    let Some((idx1, w)) = next_word_lower_after(parts, after_idx) else {
        return false;
    };
    if w == "por" {
        return next_word_lower_after(parts, idx1 + 1).is_some_and(|(_, w2)| w2 == "ciento");
    }
    is_amount_or_count_unit(w)
        || matches!(
            w,
            "hundred"
                | "thousand"
                | "million"
                | "billion"
                | "point"
                | "cien"
                | "ciento"
                | "cientos"
                | "mil"
                | "millón"
                | "millon"
                | "millones"
                | "punto"
                | "coma"
                | "sata"
                | "sataa"
                | "tuhat"
                | "tuhatta"
                | "miljoona"
                | "miljoonaa"
                | "piste"
                | "pilkku"
        )
}

fn next_word_lower_after(parts: &[Part], end_idx: usize) -> Option<(usize, &str)> {
    let idx = if is_space_sep(parts, end_idx) {
        end_idx + 1
    } else {
        end_idx
    };
    word_at(parts, idx).map(|(_, lower)| (idx, lower))
}

fn followed_by_amount_context(parts: &[Part], end_idx: usize) -> bool {
    let Some((idx1, w1)) = next_word_lower_after(parts, end_idx) else {
        return false;
    };
    if is_amount_or_count_unit(w1) {
        return true;
    }
    // Range form like "from 1100 to 1500 dollars": look past "to <num>" for a trailing unit.
    if matches!(w1, "to" | "a" | "hasta") {
        let mut cursor = idx1 + 1;
        for _ in 0..4 {
            let Some((next_idx, w)) = next_word_lower_after(parts, cursor) else {
                break;
            };
            if is_amount_or_count_unit(w) {
                return true;
            }
            if w.chars().all(|c| c.is_ascii_digit())
                || en_one(w).is_some()
                || en_ten(w).is_some()
                || es_one(w).is_some()
                || es_ten(w).is_some()
                || es_hundred(w).is_some()
                || matches!(w, "hundred" | "thousand" | "mil" | "and" | "y")
            {
                cursor = next_idx + 1;
            } else {
                break;
            }
        }
    }
    false
}

fn followed_by_en_number_continuation(parts: &[Part], end_idx: usize) -> bool {
    let Some((idx1, w1)) = next_word_lower_after(parts, end_idx) else {
        return false;
    };
    if en_one(w1).is_some() || en_ten(w1).is_some() || w1 == "thousand" {
        return true;
    }
    if w1 == "and" {
        if let Some((_, w2)) = next_word_lower_after(parts, idx1 + 1) {
            return en_one(w2).is_some() || en_ten(w2).is_some();
        }
    }
    false
}

fn is_formatted_clock_token(raw: &str) -> bool {
    let Some((h, m)) = raw.split_once(':') else {
        return false;
    };
    (1..=2).contains(&h.len())
        && m.len() == 2
        && h.chars().all(|c| c.is_ascii_digit())
        && m.chars().all(|c| c.is_ascii_digit())
        && h.parse::<u32>().is_ok_and(|hh| hh <= 23)
        && m.parse::<u32>().is_ok_and(|mm| mm <= 59)
}

fn is_year_like_four_digit(raw: &str) -> bool {
    raw.len() == 4 && raw.parse::<u32>().is_ok_and(|v| (1900..=2099).contains(&v))
}

fn followed_by_clock_marker(parts: &[Part], end_idx: usize) -> bool {
    next_word_lower_after(parts, end_idx).is_some_and(|(_, w)| {
        matches!(
            w,
            "tonight"
                | "today"
                | "tomorrow"
                | "morning"
                | "afternoon"
                | "evening"
                | "hours"
                | "hrs"
                | "hour"
                | "am"
                | "pm"
                | "utc"
                | "gmt"
                | "cet"
                | "cest"
                | "est"
                | "pst"
                | "sharp"
                | "aikaan"
                | "ajasta"
                | "tänään"
                | "tanaan"
                | "huomenna"
                | "hoy"
                | "mañana"
                | "manana"
        )
    })
}

fn paired_clock_range_ahead(parts: &[Part], end_idx: usize, hh: u32, mm: u32) -> bool {
    let Some((to_idx, w1)) = next_word_lower_after(parts, end_idx) else {
        return false;
    };
    if !matches!(w1, "to" | "a" | "hasta" | "until") {
        return false;
    }
    let Some((rhs_idx, w2)) = next_word_lower_after(parts, to_idx + 1) else {
        return false;
    };
    if w2.len() != 4 || !w2.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if is_year_like_four_digit(w2) || followed_by_amount_context(parts, rhs_idx + 1) {
        return false;
    }
    let (Ok(hh2), Ok(mm2)) = (w2[..2].parse::<u32>(), w2[2..].parse::<u32>()) else {
        return false;
    };
    if hh2 > 23 || mm2 > 59 || (hh, mm) >= (hh2, mm2) {
        return false;
    }
    // Require either a leading-zero endpoint or non-zero 5-minute clock increments so plain round
    // numeric ranges like "from 1200 to 1500" stay numbers.
    w2.starts_with('0') || ((mm != 0 || mm2 != 0) && mm % 5 == 0 && mm2 % 5 == 0)
}

fn try_clock_time(
    parts: &[Part],
    start: usize,
    prev_cue: &str,
    prev_prev_word_was_clock: bool,
) -> Option<(String, usize)> {
    let (raw0, lower0) = word_at(parts, start)?;
    // (a) Fused 4-digit time: "1430" -> "14:30" only with clock evidence (explicit clock cue,
    // leading zero, clock-time follower, or a non-year paired clock range) so year ranges like
    // "from 2020 to 2025" and plain counts stay untouched.
    if raw0.len() == 4
        && raw0.chars().all(|c| c.is_ascii_digit())
        && !followed_by_amount_context(parts, start + 1)
    {
        let hh: u32 = raw0[..2].parse().ok()?;
        let mm: u32 = raw0[2..].parse().ok()?;
        if hh <= 23 && mm <= 59 {
            let explicit_clock_cue = matches!(prev_cue, "at" | "las" | "kello" | "klo");
            let leading_zero = raw0.starts_with('0');
            let clock_follower = followed_by_clock_marker(parts, start + 1);
            let range_end =
                matches!(prev_cue, "to" | "a" | "hasta" | "until") && prev_prev_word_was_clock;
            let range_start = prev_cue == "from"
                && !is_year_like_four_digit(raw0)
                && paired_clock_range_ahead(parts, start + 1, hh, mm);
            if explicit_clock_cue || leading_zero || clock_follower || range_end || range_start {
                return Some((format!("{hh:02}:{mm:02}"), start + 1));
            }
        }
    }
    // (b) Dotted time: "9.30" -> "09:30", "14.30" -> "14:30"
    if let Some((h, m)) = raw0.split_once('.') {
        if (1..=2).contains(&h.len())
            && m.len() == 2
            && h.chars().all(|c| c.is_ascii_digit())
            && m.chars().all(|c| c.is_ascii_digit())
            && !followed_by_amount_context(parts, start + 1)
        {
            let hh: u32 = h.parse().ok()?;
            let mm: u32 = m.parse().ok()?;
            if hh <= 23 && mm <= 59 {
                return Some((format!("{hh:02}:{mm:02}"), start + 1));
            }
        }
    }

    // (c) Spoken word times (EN, ES, FI)
    let ws = collect_space_words(parts, start, 6);
    if ws.len() < 2 {
        return None;
    }

    // English: "<hour 1..2 words> <minute 1..2 words>"
    if let Some(res) = try_spoken_time_en(parts, &ws, lower0, prev_cue) {
        return Some(res);
    }
    // Spanish: "<hour 1 word> <minute 1..3 words>"
    if let Some(res) = try_spoken_time_es(parts, &ws) {
        return Some(res);
    }
    // Finnish: "<hour 1..2 words> <minute 1..2 words>"
    if let Some(res) = try_spoken_time_fi(parts, &ws) {
        return Some(res);
    }
    None
}

fn try_spoken_time_en(
    parts: &[Part],
    ws: &[(usize, &str, &str)],
    _first: &str,
    prev_cue: &str,
) -> Option<(String, usize)> {
    for hlen in (1..=2.min(ws.len() - 1)).rev() {
        let h_words: Vec<&str> = ws[..hlen].iter().map(|x| x.2).collect();
        let Some(hh) = parse_en_words(&h_words) else {
            continue;
        };
        if hh > 23 {
            continue;
        }
        let rem = &ws[hlen..];
        // "o'clock" is always a clock time; "hundred" is a clock suffix only when followed by
        // "hours"/"hrs" or an explicit clock preposition with no currency/amount unit ("at fourteen hundred").
        if matches!(rem[0].2, "o'clock" | "o’clock" | "oclock") {
            return Some((format!("{hh:02}:00"), rem[0].0 + 1));
        }
        if rem[0].2 == "hundred" {
            let followed_by_hours = next_word_lower_after(parts, rem[0].0 + 1)
                .is_some_and(|(_, w)| matches!(w, "hours" | "hrs" | "hour"));
            let explicit_clock_cue =
                matches!(prev_cue, "at" | "before" | "after" | "until" | "around");
            if followed_by_hours
                || (explicit_clock_cue
                    && !followed_by_amount_context(parts, rem[0].0 + 1)
                    && !followed_by_en_number_continuation(parts, rem[0].0 + 1))
            {
                return Some((format!("{hh:02}:00"), rem[0].0 + 1));
            }
            continue;
        }
        if rem.len() >= 2 && rem[0].2 == "zero" && rem[1].2 == "zero" {
            return Some((format!("{hh:02}:00"), rem[1].0 + 1));
        }
        if rem.len() >= 2 && rem[0].2 == "oh" {
            if let Some(mm) = en_one(rem[1].2) {
                if mm <= 9 {
                    return Some((format!("{hh:02}:{mm:02}"), rem[1].0 + 1));
                }
            }
        }
        for mlen in (1..=2.min(rem.len())).rev() {
            let m_words: Vec<&str> = rem[..mlen].iter().map(|x| x.2).collect();
            if m_words[0] == "and" {
                continue;
            }
            if mlen == 2
                && !(en_ten(m_words[0]).is_some()
                    && en_one(m_words[1]).is_some_and(|v| (1..=9).contains(&v)))
            {
                continue;
            }
            if minute_belongs_to_following_number(parts, rem[mlen - 1].0 + 1) {
                continue;
            }
            if let Some(mm) = parse_en_words(&m_words) {
                if (10..=59).contains(&mm) {
                    return Some((format!("{hh:02}:{mm:02}"), rem[mlen - 1].0 + 1));
                }
            }
        }
    }
    None
}

fn try_spoken_time_es(parts: &[Part], ws: &[(usize, &str, &str)]) -> Option<(String, usize)> {
    let hh = parse_es_words(&[ws[0].2])?;
    if !(1..=23).contains(&hh) {
        return None;
    }
    let rem = &ws[1..];
    if rem.len() >= 2 && rem[0].2 == "en" && rem[1].2 == "punto" {
        return Some((format!("{hh:02}:00"), rem[1].0 + 1));
    }
    if rem.len() >= 2 && rem[0].2 == "cero" && rem[1].2 == "cero" {
        return Some((format!("{hh:02}:00"), rem[1].0 + 1));
    }
    if rem.len() >= 2 && rem[0].2 == "y" && rem[1].2 == "cuarto" {
        return Some((format!("{hh:02}:15"), rem[1].0 + 1));
    }
    if rem.len() >= 2 && rem[0].2 == "y" && rem[1].2 == "media" {
        return Some((format!("{hh:02}:30"), rem[1].0 + 1));
    }
    let skip_y = usize::from(rem[0].2 == "y");
    let m_rem = &rem[skip_y..];
    for mlen in (1..=3.min(m_rem.len())).rev() {
        let m_words: Vec<&str> = m_rem[..mlen].iter().map(|x| x.2).collect();
        if m_words.last() == Some(&"y") {
            continue;
        }
        // Never split a compound Spanish "<ten> y <1..9>" ("treinta y cinco por ciento") in half.
        if mlen == 1
            && es_ten(m_words[0]).is_some()
            && m_rem.len() >= 3
            && m_rem[1].2 == "y"
            && es_one(m_rem[2].2).is_some_and(|v| (1..=9).contains(&v))
        {
            continue;
        }
        if minute_belongs_to_following_number(parts, m_rem[mlen - 1].0 + 1) {
            continue;
        }
        if let Some(mm) = parse_es_words(&m_words) {
            if (10..=59).contains(&mm) {
                return Some((format!("{hh:02}:{mm:02}"), m_rem[mlen - 1].0 + 1));
            }
        }
    }
    None
}

fn try_spoken_time_fi(parts: &[Part], ws: &[(usize, &str, &str)]) -> Option<(String, usize)> {
    for hlen in (1..=2.min(ws.len() - 1)).rev() {
        let h_words: Vec<&str> = ws[..hlen].iter().map(|x| x.2).collect();
        let Some(hh) = parse_fi_words(&h_words) else {
            continue;
        };
        if !(1..=23).contains(&hh) {
            continue;
        }
        let rem = &ws[hlen..];
        if rem.len() >= 2 && rem[0].2 == "nolla" && rem[1].2 == "nolla" {
            return Some((format!("{hh:02}:00"), rem[1].0 + 1));
        }
        for mlen in (1..=2.min(rem.len())).rev() {
            let m_words: Vec<&str> = rem[..mlen].iter().map(|x| x.2).collect();
            if minute_belongs_to_following_number(parts, rem[mlen - 1].0 + 1) {
                continue;
            }
            if let Some(mm) = parse_fi_words(&m_words) {
                if (10..=59).contains(&mm) {
                    return Some((format!("{hh:02}:{mm:02}"), rem[mlen - 1].0 + 1));
                }
            }
        }
    }
    None
}

fn try_four_single_digits(parts: &[Part], start: usize) -> Option<(String, usize)> {
    let ws = collect_space_words(parts, start, 4);
    if ws.len() < 4 {
        return None;
    }
    if ws
        .iter()
        .all(|x| en_one(x.2).is_some_and(|v| v <= 9 && x.2 != "oh"))
    {
        let out: String = ws
            .iter()
            .map(|x| char::from(b'0' + en_one(x.2).unwrap() as u8))
            .collect();
        return Some((out, ws[3].0 + 1));
    }
    if ws
        .iter()
        .all(|x| es_one(x.2).is_some_and(|v| v <= 9 && x.2 != "un" && x.2 != "una"))
    {
        let out: String = ws
            .iter()
            .map(|x| char::from(b'0' + es_one(x.2).unwrap() as u8))
            .collect();
        return Some((out, ws[3].0 + 1));
    }
    None
}

fn followed_by_unit(parts: &[Part], next_idx: usize) -> bool {
    if !is_space_sep(parts, next_idx) {
        return false;
    }
    let Some((_, lw)) = word_at(parts, next_idx + 1) else {
        return false;
    };
    if UNIT_AFTER.contains(&lw) {
        return true;
    }
    if lw == "por"
        && is_space_sep(parts, next_idx + 2)
        && word_at(parts, next_idx + 3).is_some_and(|(_, w)| w == "ciento")
    {
        return true;
    }
    false
}

fn try_large_cardinal(parts: &[Part], start: usize) -> Option<(String, usize)> {
    let ws = collect_space_words(parts, start, 8);
    if ws.is_empty() {
        return None;
    }

    // 1. English >= 100 (requires "hundred" or "thousand" inside phrase, >= 2 words)
    for k in (2..=ws.len()).rev() {
        let slice: Vec<&str> = ws[..k].iter().map(|x| x.2).collect();
        if slice.last() == Some(&"and") {
            continue;
        }
        if !slice.iter().any(|&w| w == "hundred" || w == "thousand") {
            continue;
        }
        if let Some(val) = parse_en_words(&slice) {
            if val >= 100 {
                return Some((val.to_string(), ws[k - 1].0 + 1));
            }
        }
    }

    // 2. Spanish >= 100: compound (>= 2 number words) always converts; bare single word
    // ("cien", "mil", "doscientos") converts only when followed by a unit/currency so
    // idioms like "cien vueltas" or "mil gracias" stay words.
    for k in (1..=ws.len()).rev() {
        let slice: Vec<&str> = ws[..k].iter().map(|x| x.2).collect();
        if slice.last() == Some(&"y") {
            continue;
        }
        let has_big = slice.iter().any(|&w| w == "mil" || es_hundred(w).is_some());
        if !has_big {
            continue;
        }
        if let Some(val) = parse_es_words(&slice) {
            if val >= 100 {
                let next_idx = ws[k - 1].0 + 1;
                if k >= 2 || followed_by_unit(parts, next_idx) {
                    return Some((val.to_string(), next_idx));
                }
            }
        }
    }

    // 3. Finnish >= 100: requires "sata" or "tuhat"; bare single-word "sata"/"tuhat"
    // stays a word unless followed by a currency/unit.
    if ws[0].2.contains("sata") || ws[0].2.contains("tuhat") {
        for k in (1..=ws.len().min(4)).rev() {
            let slice: Vec<&str> = ws[..k].iter().map(|x| x.2).collect();
            let next_idx = ws[k - 1].0 + 1;
            if k == 1 && matches!(slice[0], "sata" | "tuhat") && !followed_by_unit(parts, next_idx)
            {
                continue;
            }
            if let Some(val) = parse_fi_words(&slice) {
                if val >= 100 {
                    return Some((val.to_string(), next_idx));
                }
            }
        }
    }

    None
}
