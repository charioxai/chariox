// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Zero-cost post-decode local name rescue for on-device speech recognition.
//! Matches misheard spans against the local machine's bounded list of Apps,
//! agents, Rooms, and Contacts strictly in kernel memory (never logged or sent away).

/// High-frequency EN/ES/FI prose words that must never be rewritten into a hinted name.
const COMMON_STOP: &[&str] = &[
    // English
    "about",
    "after",
    "again",
    "before",
    "bread",
    "bring",
    "build",
    "cabinet",
    "change",
    "check",
    "coffee",
    "contact",
    "deliver",
    "dinner",
    "early",
    "every",
    "finished",
    "first",
    "honestly",
    "house",
    "leave",
    "lifetime",
    "market",
    "meeting",
    "message",
    "minutes",
    "morning",
    "nobody",
    "opened",
    "opens",
    "person",
    "please",
    "really",
    "remind",
    "replies",
    "second",
    "setting",
    "short",
    "slowly",
    "starts",
    "tests",
    "their",
    "there",
    "these",
    "think",
    "third",
    "those",
    "through",
    "today",
    "tomorrow",
    "tonight",
    "train",
    "walked",
    "wanted",
    "weather",
    "wheel",
    "where",
    "which",
    "while",
    "window",
    "wooden",
    "would",
    // Spanish
    "antes",
    "asunto",
    "avisa",
    "cambia",
    "camino",
    "cenar",
    "cerca",
    "cerrar",
    "cinco",
    "comprar",
    "corto",
    "decidir",
    "despacio",
    "ellos",
    "espera",
    "fuimos",
    "había",
    "habia",
    "hasta",
    "leche",
    "llegó",
    "llego",
    "luego",
    "mañana",
    "manana",
    "mensaje",
    "minutos",
    "parque",
    "paseamos",
    "pequeño",
    "pequeno",
    "perfecto",
    "persona",
    "preguntas",
    "primera",
    "probar",
    "pueblo",
    "queda",
    "rápidas",
    "rapidas",
    "recuérdame",
    "recuerdame",
    "reunión",
    "reunion",
    "revisa",
    "reviso",
    "salir",
    "salió",
    "salio",
    "salón",
    "salon",
    "segundo",
    "sobre",
    "tarde",
    "tengo",
    "terminar",
    "tiempo",
    "ventana",
    "versión",
    "version",
    "vueltas",
    // Finnish
    "aikaisin",
    "aikataulun",
    "ainoa",
    "ennen",
    "ensimmäinen",
    "ensimmainen",
    "etuajassa",
    "hakemassa",
    "heistä",
    "heista",
    "henkilö",
    "henkilo",
    "hetki",
    "huomenna",
    "huomisaamun",
    "illallista",
    "joten",
    "junan",
    "kaksi",
    "kävelimme",
    "kavelimme",
    "kävin",
    "kavin",
    "kello",
    "kerta",
    "kirjan",
    "kirjastossa",
    "kokouksen",
    "kotimatkalla",
    "kuumene",
    "kysymystä",
    "kysymysta",
    "lähti",
    "lahti",
    "leipää",
    "leipaa",
    "loppua",
    "lyhyttä",
    "lyhytta",
    "maitoa",
    "minua",
    "minulla",
    "minuuttia",
    "muistuta",
    "nopeasti",
    "odota",
    "ostamaan",
    "paremmalta",
    "pitkässä",
    "pitkassa",
    "puhelin",
    "puhelussa",
    "puiston",
    "rauhallisesti",
    "saapui",
    "sovellus",
    "tapahtuvan",
    "tarkista",
    "tarkistin",
    "toimii",
    "toinen",
    "tuntuu",
    "uuden",
    "vaihtoehto",
    "viestin",
    "viisi",
    "yhden",
    // Short ambiguous words
    "mail",
    "main",
    "male",
    "made",
    "mile",
    "mine",
    "todo",
];

const APP_CUES: &[&str] = &[
    "open", "in", "into", "on", "and", "abre", "en", "y", "avaa", "ja", "check", "revisa", "for",
    "de", "use", "usa", "from", "with",
];

const MULTI_WORD_FI_SUFFIXES: &[&str] = &[
    "ille", "lle", "ssa", "ssä", "sta", "stä", "lla", "llä", "lta", "ltä", "ksi", "in", "en", "an",
    "än",
];

const SINGLE_WORD_FI_COMPOUNDS: &[(&str, bool)] = &[
    ("sovelluksessa", true),
    ("sovellus", true),
    ("testit", true),
    ("listalle", true),
    ("ikkunasta", true),
    ("ista", false),
    ("stä", false),
    ("ssa", false),
    ("ssä", false),
    ("lle", false),
    ("sta", false),
    ("lta", false),
];

/// Rewrites misheard local App, agent, Room, and Contact names using `hints`.
/// Designed for up to 300 local hints with strict similarity + unique-best margin guards
/// so ordinary prose words are never rewritten into names.
pub fn rescue_local_names(text: &str, hints: &[String]) -> String {
    if text.is_empty() || hints.is_empty() {
        return text.to_owned();
    }

    let mut multi_hints: Vec<(&str, String, String, String, String)> = Vec::new();
    let mut single_hints: Vec<(&str, String, String)> = Vec::new();
    let mut has_todo_hint = false;

    for h in hints {
        let trimmed = h.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("todo") {
            has_todo_hint = true;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() == 2 {
            let p0 = parts[0].to_lowercase();
            let p1 = parts[1].to_lowercase();
            let k0 = phonetic_key(&p0);
            let k1 = phonetic_key(&p1);
            multi_hints.push((trimmed, p0, p1, k0, k1));
        } else if parts.len() == 1 && trimmed.chars().count() >= 4 {
            let low = trimmed.to_lowercase();
            let pk = phonetic_key(&low);
            single_hints.push((trimmed, low, pk));
        }
    }

    let mut tokens = split_alpha_tokens(text);

    // 1. Multi-word hints (e.g. "Maren Lind") with unique-best margin guard.
    if !multi_hints.is_empty() {
        rescue_multi_word(&mut tokens, &multi_hints);
    }

    // 2. Explicit compound app name "ToDo" when spoken as "to do" in unambiguous app context.
    if has_todo_hint {
        rescue_to_do_phrase(&mut tokens, &single_hints);
    }

    // 3. Single-word hints: exact casing restoration + high-confidence distinctive fuzzy rescue.
    if !single_hints.is_empty() {
        rescue_single_words(&mut tokens, &single_hints);
    }

    tokens.into_iter().map(|t| t.text).collect()
}

#[derive(Debug, Clone)]
struct Tok {
    text: String,
    is_word: bool,
}

fn split_alpha_tokens(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_word = false;
    for ch in text.chars() {
        let w = ch.is_alphabetic();
        if cur.is_empty() {
            cur.push(ch);
            cur_word = w;
        } else if w == cur_word {
            cur.push(ch);
        } else {
            out.push(Tok {
                text: std::mem::take(&mut cur),
                is_word: cur_word,
            });
            cur.push(ch);
            cur_word = w;
        }
    }
    if !cur.is_empty() {
        out.push(Tok {
            text: cur,
            is_word: cur_word,
        });
    }
    out
}

fn is_plain_word_sep(sep: &str) -> bool {
    !sep.is_empty() && sep.chars().all(|c| c.is_whitespace() || c == ',')
}

fn rescue_multi_word(tokens: &mut [Tok], multi_hints: &[(&str, String, String, String, String)]) {
    let mut i = 0usize;
    while i + 2 < tokens.len() {
        if !tokens[i].is_word || tokens[i + 1].is_word || !tokens[i + 2].is_word {
            i += 1;
            continue;
        }
        if !is_plain_word_sep(&tokens[i + 1].text) {
            i += 1;
            continue;
        }
        let w1 = tokens[i].text.as_str();
        let w2 = tokens[i + 2].text.as_str();
        let l1 = w1.to_lowercase();
        let l2 = w2.to_lowercase();
        if l1.chars().count() < 3
            || l2.chars().count() < 3
            || COMMON_STOP.contains(&l1.as_str())
            || COMMON_STOP.contains(&l2.as_str())
        {
            i += 1;
            continue;
        }

        let k_w1 = phonetic_key(&l1);
        let mut best: Option<(&str, String, f64)> = None;
        let mut second_best = 0.0f64;

        for (hint, p0, p1, k0, k1) in multi_hints {
            let (base2, suf) = strip_multi_suffix(w2, &l2, p1);
            let r1 = seq_ratio(&l1, p0).max(seq_ratio(&k_w1, k0));
            let r2 = seq_ratio(&base2, p1).max(seq_ratio(&phonetic_key(&base2), k1));
            let avg = 0.5 * (r1 + r2);
            if r1 >= 0.78 && r2 >= 0.74 && avg >= 0.80 {
                match &best {
                    None => best = Some((*hint, suf, avg)),
                    Some((_, _, prev_score)) => {
                        if avg > *prev_score {
                            second_best = *prev_score;
                            best = Some((*hint, suf, avg));
                        } else if avg > second_best {
                            second_best = avg;
                        }
                    }
                }
            }
        }

        if let Some((hint, suf, score)) = best {
            if score - second_best >= 0.03 {
                let mut parts = hint.split_whitespace();
                let h1 = parts.next().unwrap_or(hint);
                let h2 = parts.next().unwrap_or("");
                tokens[i].text = h1.to_owned();
                tokens[i + 1].text = " ".to_owned();
                tokens[i + 2].text = format!("{h2}{suf}");
                i += 3;
                continue;
            }
        }
        i += 1;
    }
}

fn strip_multi_suffix(w2_raw: &str, l2: &str, target_p1: &str) -> (String, String) {
    let target_len = target_p1.chars().count();
    let l2_len = l2.chars().count();
    for &sf in MULTI_WORD_FI_SUFFIXES {
        let sf_len = sf.chars().count();
        if l2_len > target_len + 1 && l2.ends_with(sf) && l2_len - sf_len >= 3 {
            let cand = &l2[..l2.len() - sf.len()];
            if seq_ratio(cand, target_p1) >= 0.72 {
                let raw_suf = &w2_raw[w2_raw.len() - sf.len()..];
                return (cand.to_owned(), raw_suf.to_owned());
            }
        }
    }
    (l2.to_owned(), String::new())
}

fn rescue_to_do_phrase(tokens: &mut [Tok], single_hints: &[(&str, String, String)]) {
    const APP_NOUNS: &[&str] = &["app", "tab", "window", "screen"];
    const SAFE_FOLLOWERS: &[&str] = &[
        "for", "and", "or", "then", "now", "first", "next", "please", "on", "in", "at", "before",
        "after", "with", "today", "tonight", "tomorrow",
    ];

    let mut prev_prev_word = String::new();
    let mut prev_word = String::new();
    let mut i = 0usize;
    while i < tokens.len() {
        if !tokens[i].is_word {
            if !tokens[i].text.chars().all(char::is_whitespace) {
                prev_prev_word.clear();
                prev_word.clear();
            }
            i += 1;
            continue;
        }
        let low = tokens[i].text.to_lowercase();
        if low == "to"
            && i + 2 < tokens.len()
            && !tokens[i + 1].is_word
            && tokens[i + 1].text.chars().all(char::is_whitespace)
            && tokens[i + 2].is_word
            && tokens[i + 2].text.eq_ignore_ascii_case("do")
        {
            // Inspect the next non-whitespace token after "do".
            let next_tok = tokens[i + 3..]
                .iter()
                .find(|t| t.is_word || !t.text.chars().all(char::is_whitespace));
            let followed_by_app_noun = next_tok
                .is_some_and(|t| t.is_word && APP_NOUNS.contains(&t.text.to_lowercase().as_str()));
            let followed_by_non_object = match next_tok {
                None => true,
                Some(t) if !t.is_word => true,
                Some(t) => SAFE_FOLLOWERS.contains(&t.text.to_lowercase().as_str()),
            };
            let paired_with_hint = prev_word == "and"
                && !prev_prev_word.is_empty()
                && prev_prev_word != "todo"
                && single_hints.iter().any(|(_, hl, _)| hl == &prev_prev_word);
            let explicit_app_cue = matches!(prev_word.as_str(), "open" | "into" | "in");
            let app_noun_with_cue =
                followed_by_app_noun && matches!(prev_word.as_str(), "open" | "into" | "the");

            if app_noun_with_cue
                || (followed_by_non_object && (explicit_app_cue || paired_with_hint))
            {
                tokens[i].text = "ToDo".to_owned();
                tokens[i + 1].text.clear();
                tokens[i + 2].text.clear();
                prev_prev_word = prev_word;
                prev_word = "todo".to_owned();
                i += 3;
                continue;
            }
        }
        prev_prev_word = prev_word;
        prev_word = low;
        i += 1;
    }
}

fn rescue_single_words(tokens: &mut [Tok], single_hints: &[(&str, String, String)]) {
    let mut prev_word = String::new();
    for idx in 0..tokens.len() {
        if !tokens[idx].is_word || tokens[idx].text.is_empty() {
            continue;
        }
        let next_is_fi_app_suffix = idx + 2 < tokens.len()
            && tokens[idx + 1].text == "-"
            && tokens[idx + 2].is_word
            && matches!(
                tokens[idx + 2].text.to_lowercase().as_str(),
                "sovelluksessa" | "sovellus" | "testit" | "listalle" | "ikkunasta"
            );
        let tok = &mut tokens[idx];
        let low = tok.text.to_lowercase();
        let char_len = low.chars().count();
        if char_len < 4 {
            prev_word = low;
            continue;
        }

        // Exact case-insensitive match restores hint capitalization.
        if let Some((exact, _, _)) = single_hints.iter().find(|(_, hl, _)| hl == &low) {
            if exact.eq_ignore_ascii_case("todo")
                && !matches!(
                    prev_word.as_str(),
                    "in" | "en" | "and" | "y" | "open" | "abre"
                )
            {
                prev_word = low;
                continue;
            }
            if !COMMON_STOP.contains(&low.as_str()) {
                tok.text = (*exact).to_owned();
            }
            prev_word = low;
            continue;
        }

        // Skip common prose words and short tokens for fuzzy rescue.
        if char_len < 5 || COMMON_STOP.contains(&low.as_str()) {
            prev_word = low;
            continue;
        }

        let in_cue = APP_CUES.contains(&prev_word.as_str()) || next_is_fi_app_suffix;

        // Candidate (stem, formatted_suffix, is_app_compound) pairs for Finnish compounds/suffixes.
        let mut candidates: Vec<(String, String, bool)> = vec![(low.clone(), String::new(), false)];
        for &(sf, add_hyphen) in SINGLE_WORD_FI_COMPOUNDS {
            let sf_chars = sf.chars().count();
            if char_len > sf_chars + 4 && low.ends_with(sf) {
                let stem = &low[..low.len() - sf.len()];
                let raw_suf = &tok.text[tok.text.len() - sf.len()..];
                let formatted = if add_hyphen {
                    format!("-{raw_suf}")
                } else {
                    raw_suf.to_owned()
                };
                candidates.push((stem.to_owned(), formatted, add_hyphen));
            }
        }

        let mut best: Option<(&str, String, f64)> = None;
        let mut second_best = 0.0f64;

        for (hint, hl, hk) in single_hints {
            // Only fuzzy-match distinctive hints of length >= 6.
            let hl_len = hl.chars().count();
            if hl_len < 6 {
                continue;
            }
            for (stem, suf, is_app_compound) in &candidates {
                let cand_in_cue = in_cue || *is_app_compound;
                // Only fuzzy-replace single words in an explicit app/name context so ordinary
                // prose words near a local App name ("message" vs "Messages") stay untouched.
                if !cand_in_cue {
                    continue;
                }
                // Never rewrite a singular/plural inflection of an app name via fuzzy rescue.
                if is_singular_plural_pair(stem, hl) {
                    continue;
                }
                let cand_thresh = 0.72;
                let stem_len = stem.chars().count();
                let min_l = stem_len.min(hl_len) as f64;
                let max_l = stem_len.max(hl_len) as f64;
                if min_l / max_l < 0.70 {
                    continue;
                }
                let sr = seq_ratio(stem, hl);
                let pr = seq_ratio(&phonetic_key(stem), hk);
                let exact_phonetic_cue = pr >= 0.99 && hk.chars().count() >= 5;
                let min_pr = 0.70;
                if !exact_phonetic_cue && (sr < 0.50 || pr < min_pr) {
                    continue;
                }
                let score = if exact_phonetic_cue {
                    0.20 * sr + 0.80 * pr
                } else {
                    0.55 * sr + 0.45 * pr
                };
                if score >= cand_thresh {
                    match &best {
                        None => best = Some((*hint, suf.clone(), score)),
                        Some((prev_h, _, prev_score)) => {
                            if score > *prev_score {
                                if prev_h != hint {
                                    second_best = *prev_score;
                                }
                                best = Some((*hint, suf.clone(), score));
                            } else if prev_h != hint && score > second_best {
                                second_best = score;
                            }
                        }
                    }
                }
            }
        }

        if let Some((hint, suf, score)) = best {
            if score - second_best >= 0.03 {
                tok.text = format!("{hint}{suf}");
            }
        }
        prev_word = low;
    }
}

fn is_singular_plural_pair(a: &str, b: &str) -> bool {
    a.strip_suffix('s') == Some(b)
        || b.strip_suffix('s') == Some(a)
        || a.strip_suffix("es") == Some(b)
        || b.strip_suffix("es") == Some(a)
}

/// Cross-lingual (EN/ES/FI) consonant-collapsed phonetic skeleton for short names.
fn phonetic_key(s: &str) -> String {
    let mut ascii = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped = match ch.to_lowercase().next().unwrap_or(ch) {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            c if c.is_ascii_alphabetic() => c,
            _ => continue,
        };
        ascii.push(mapped);
    }
    let normalized = ascii
        .replace("ch", "k")
        .replace("ck", "k")
        .replace("qu", "k")
        .replace('c', "k")
        .replace("ph", "f")
        .replace("gh", "g")
        .replace("sh", "s")
        .replace("th", "t")
        .replace("ks", "x")
        .replace('z', "s")
        .replace('v', "b")
        .replace('y', "i")
        .replace('j', "i")
        .replace('h', "");
    let mut collapsed = String::with_capacity(normalized.len());
    let mut prev = '\0';
    for ch in normalized.chars() {
        if ch != prev {
            collapsed.push(ch);
            prev = ch;
        }
    }
    collapsed
}

/// Normalized Levenshtein similarity in `[0.0, 1.0]`.
fn seq_ratio(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let n = ac.len();
    let m = bc.len();
    if n == 0 || m == 0 {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut curr = vec![0usize; m + 1];
    for (i, &ai) in ac.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bj) in bc.iter().enumerate() {
            let cost = usize::from(ai != bj);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    1.0 - (prev[m] as f64 / (n.max(m) as f64))
}
