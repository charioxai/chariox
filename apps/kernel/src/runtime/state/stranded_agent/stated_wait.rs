//! Row 554 / Row 825: recognize when the conclusion of an agent's final answer genuinely states
//! that the agent is waiting for something, without arming backstops on PR bodies, status reports,
//! bullet lists, code blocks, quotes, past tense, third-person descriptions, or questions.

/// How much of the end of the concluding prose paragraph is inspected for a stated wait.
const ANSWER_TAIL_CHARS: usize = 1200;
/// The longest stated wait quoted back to the agent.
const PHRASE_CHARS: usize = 140;
/// Only the concluding sentences of the final prose paragraph can state a live wait.
const MAX_TRAILING_SENTENCES: usize = 2;

/// Negated waits and statements that the agent or its lane is parked.
/// Parked work, such as a branch, does not veto the agent's own wait.
const NOT_WAITING: &[&str] = &[
    "not waiting",
    "no longer waiting",
    "isn't waiting",
    "isnt waiting",
    "aren't waiting",
    "arent waiting",
    "nothing to wait",
    "without waiting",
    "no need to wait",
    "don't need to wait",
    "dont need to wait",
    "don't wait",
    "dont wait",
    "do not wait",
    "won't wait",
    "wont wait",
    "will not wait",
    "won't wake me",
    "wont wake me",
    "will not wake me",
    "don't wake me",
    "dont wake me",
    "do not wake me",
    "never wake me",
    "done waiting",
    "finished waiting",
    "stopped waiting",
    "not awaiting",
    "no longer awaiting",
    "nothing was waiting",
    "nothing is waiting",
    "waiting for nothing",
    "waiting on nothing",
    "awaiting nothing",
    "no further action",
    "i'm parked",
    "im parked",
    "i am parked",
    "we are parked",
    "this agent is parked",
    "the agent is parked",
    "this lane is parked",
    "the lane is parked",
    "my lane is parked",
    "i stay parked",
    "i'm staying parked",
    "i am staying parked",
    "i remain parked",
    "this lane remains parked",
    "the lane remains parked",
];

const LEADING_ADVERBS: &[&str] = &["still", "now", "currently", "just", "only", "simply"];

const DISCOURSE_LEADINS: &[&str] = &[
    "so",
    "and",
    "but",
    "now",
    "right",
    "currently",
    "still",
    "otherwise",
    "meanwhile",
    "next",
    "here",
    "done",
    "ok",
    "okay",
    "then",
    "anyway",
    "please",
];

/// Conditional lead-ins that exclude both their own clause and any consequence clause after them.
/// `"while"` is checked only on the wait clause itself so `"While CI runs, I'm waiting for it."`
/// still matches.
const CONDITIONAL_LEADINS: &[&str] = &[
    "if",
    "when",
    "whenever",
    "whether",
    "unless",
    "assuming",
    "suppose",
    "supposing",
];

const NEGATING_WORDS: &[&str] = &[
    "not", "no", "never", "don't", "dont", "won't", "wont", "doesn't", "doesnt", "cannot", "can't",
    "cant", "isn't", "isnt", "aren't", "arent",
];

const SUBORDINATORS_AND_PRONOUNS: &[&str] = &[
    "that", "which", "who", "whom", "whose", "where", "when", "while", "until", "before", "after",
    "since", "because", "as", "so", "if", "once", "unless", "although", "though", "to", "i", "we",
    "you", "he", "she", "it", "they",
];

const GERUND_PREDICATE_VERBS: &[&str] = &[
    "is",
    "isn't",
    "isnt",
    "was",
    "wasn't",
    "wasnt",
    "are",
    "aren't",
    "arent",
    "were",
    "weren't",
    "werent",
    "can",
    "cannot",
    "can't",
    "cant",
    "could",
    "couldn't",
    "couldnt",
    "should",
    "shouldn't",
    "shouldnt",
    "would",
    "wouldn't",
    "wouldnt",
    "will",
    "won't",
    "wont",
    "may",
    "might",
    "must",
    "mustn't",
    "mustnt",
    "does",
    "doesn't",
    "doesnt",
    "did",
    "didn't",
    "didnt",
    "has",
    "hasn't",
    "hasnt",
    "had",
    "hadn't",
    "hadnt",
    "causes",
    "caused",
    "arms",
    "armed",
    "triggers",
    "triggered",
    "blocks",
    "blocked",
    "hangs",
    "hung",
    "leaks",
    "leaked",
    "burns",
    "burned",
    "wakes",
    "woke",
    "means",
    "meant",
    "requires",
    "required",
    "takes",
    "took",
    "prevents",
    "prevented",
    "breaks",
    "broke",
    "creates",
    "created",
    "produces",
    "produced",
    "fails",
    "failed",
    "returns",
    "returned",
    "leaves",
    "left",
    "keeps",
    "kept",
    "makes",
    "made",
    "runs",
    "ran",
];

/// Predicate verbs that are just as often plural nouns ("CI runs", "test blocks"). They count as
/// the predicate of a gerund subject only when an object or complement follows them.
const NOUN_AMBIGUOUS_PREDICATE_VERBS: &[&str] = &[
    "arms", "triggers", "blocks", "leaks", "burns", "wakes", "means", "breaks", "returns",
    "leaves", "keeps", "makes", "runs", "takes",
];

/// Words after a noun-ambiguous plural that show it is a noun, not the predicate.
const NOUN_FOLLOWERS: &[&str] = &["to", "and", "or", "of", "on", "in", "for", "from", "at"];

const PROGRESSIVE_PHRASES: &[&str] = &["waiting for", "waiting on", "awaiting"];

const CONTRACTED_FUTURE_PHRASES: &[&str] = &[
    "i'll wait for",
    "i'll wait on",
    "we'll wait for",
    "we'll wait on",
    "i'll be woken",
    "we'll be woken",
    "ill wait for",
    "ill wait on",
    "ill be woken",
];

const FUTURE_PHRASES: &[&str] = &["will wait for", "will wait on", "will be woken"];

const WAKE_ME_PHRASES: &[&str] = &["will wake me", "wake me when", "wakes me when"];

enum Block {
    Prose {
        in_artifact: bool,
        lines: Vec<String>,
    },
    NonProse,
}

/// The sentence at the end of `answer` that says the agent waits, if one does.
pub(in crate::runtime::state) fn stated_wait(answer: &str) -> Option<String> {
    let paragraph = final_prose_paragraph(answer)?;
    let start = paragraph
        .char_indices()
        .rev()
        .nth(ANSWER_TAIL_CHARS)
        .map_or(0, |(at, _)| at);
    let tail = &paragraph[start..];
    let sentences = split_sentences(tail);
    for (raw, is_question) in sentences.into_iter().rev().take(MAX_TRAILING_SENTENCES) {
        let stripped = strip_quoted_and_code(raw);
        let cleaned = normalize_for_matching(&stripped);
        if contains_not_waiting(&cleaned) {
            return None;
        }
        if !is_question && sentence_states_wait(&cleaned) {
            return Some(truncate_phrase(raw));
        }
    }
    None
}

fn truncate_phrase(sentence: &str) -> String {
    match sentence.char_indices().nth(PHRASE_CHARS) {
        Some((cut, _)) => format!("{}…", &sentence[..cut]),
        None => sentence.to_string(),
    }
}

fn final_prose_paragraph(answer: &str) -> Option<String> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut current: Option<(bool, Vec<String>)> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_list = false;
    let mut current_heading_level: Option<usize> = None;
    let mut in_artifact_section: Option<usize> = None;

    let flush = |blocks: &mut Vec<Block>,
                 current: &mut Option<(bool, Vec<String>)>,
                 current_heading_level: Option<usize>,
                 in_artifact_section: &mut Option<usize>| {
        if let Some((in_artifact, lines)) = current.take() {
            if lines.len() == 1 && is_artifact_label(&normalize_heading(&lines[0])) {
                let label_level = current_heading_level.map_or(2, |lvl| lvl.max(2));
                if in_artifact_section.is_none() {
                    *in_artifact_section = Some(label_level);
                }
                blocks.push(Block::NonProse);
            } else if !lines.is_empty() {
                let opens_artifact = is_artifact_label(&normalize_heading(&lines[0]))
                    || lines.iter().any(|line| starts_with_artifact_label(line));
                if opens_artifact && in_artifact_section.is_none() {
                    let label_level = current_heading_level.map_or(2, |lvl| lvl.max(2));
                    *in_artifact_section = Some(label_level);
                }
                blocks.push(Block::Prose {
                    in_artifact: in_artifact || opens_artifact,
                    lines,
                });
            }
        }
    };

    for line in answer.lines() {
        if let Some((fence_ch, fence_len)) = in_fence {
            if is_closing_fence(line, fence_ch, fence_len) {
                in_fence = None;
            }
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            flush(
                &mut blocks,
                &mut current,
                current_heading_level,
                &mut in_artifact_section,
            );
            in_list = false;
            in_fence = Some(fence);
            blocks.push(Block::NonProse);
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(
                &mut blocks,
                &mut current,
                current_heading_level,
                &mut in_artifact_section,
            );
            in_list = false;
            continue;
        }
        if let Some(level) = setext_heading_level(trimmed) {
            if let Some((_, lines)) = current.as_ref().filter(|(_, lines)| lines.len() == 1) {
                apply_heading(
                    level,
                    &lines[0],
                    &mut current_heading_level,
                    &mut in_artifact_section,
                );
                current = None;
                in_list = false;
                blocks.push(Block::NonProse);
                continue;
            }
            if is_horizontal_rule(trimmed) {
                flush(
                    &mut blocks,
                    &mut current,
                    current_heading_level,
                    &mut in_artifact_section,
                );
                current_heading_level = None;
                in_artifact_section = None;
                in_list = false;
                blocks.push(Block::NonProse);
                continue;
            }
        }
        if is_horizontal_rule(trimmed) {
            flush(
                &mut blocks,
                &mut current,
                current_heading_level,
                &mut in_artifact_section,
            );
            current_heading_level = None;
            in_artifact_section = None;
            in_list = false;
            blocks.push(Block::NonProse);
            continue;
        }
        if let Some((level, heading)) = parse_atx_heading(trimmed) {
            flush(
                &mut blocks,
                &mut current,
                current_heading_level,
                &mut in_artifact_section,
            );
            apply_heading(
                level,
                heading,
                &mut current_heading_level,
                &mut in_artifact_section,
            );
            in_list = false;
            blocks.push(Block::NonProse);
            continue;
        }
        if trimmed.starts_with('>') || is_table_row(trimmed) {
            flush(
                &mut blocks,
                &mut current,
                current_heading_level,
                &mut in_artifact_section,
            );
            in_list = false;
            blocks.push(Block::NonProse);
            continue;
        }
        if is_list_item(trimmed) {
            flush(
                &mut blocks,
                &mut current,
                current_heading_level,
                &mut in_artifact_section,
            );
            in_list = true;
            blocks.push(Block::NonProse);
            continue;
        }
        if in_list && (line.starts_with("  ") || line.starts_with('\t')) {
            continue;
        }
        in_list = false;
        current
            .get_or_insert_with(|| (in_artifact_section.is_some(), Vec::new()))
            .1
            .push(trimmed.to_string());
    }
    flush(
        &mut blocks,
        &mut current,
        current_heading_level,
        &mut in_artifact_section,
    );

    match blocks.pop()? {
        Block::NonProse
        | Block::Prose {
            in_artifact: true, ..
        } => None,
        Block::Prose {
            in_artifact: false,
            lines,
        } => Some(lines.join("\n")),
    }
}

fn apply_heading(
    level: usize,
    raw: &str,
    current_heading_level: &mut Option<usize>,
    in_artifact_section: &mut Option<usize>,
) {
    *current_heading_level = Some(level);
    if in_artifact_section.is_some_and(|art_lvl| level > art_lvl) {
        return;
    }
    *in_artifact_section = is_artifact_heading(&normalize_heading(raw)).then_some(level);
}

fn opening_fence(line: &str) -> Option<(char, usize)> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    if spaces > 3 {
        return None;
    }
    let rest = &line[spaces..];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    if first == '`' && rest[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(line: &str, ch: char, min_len: usize) -> bool {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    if spaces > 3 {
        return false;
    }
    let rest = &line[spaces..];
    let count = rest.chars().take_while(|&c| c == ch).count();
    count >= min_len && rest[count..].trim().is_empty()
}

fn parse_atx_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        Some((hashes, rest.trim().trim_end_matches('#').trim()))
    } else {
        None
    }
}

fn setext_heading_level(trimmed: &str) -> Option<usize> {
    if trimmed.len() < 3 {
        return None;
    }
    if trimmed.bytes().all(|b| b == b'=') {
        Some(1)
    } else if trimmed.bytes().all(|b| b == b'-') {
        Some(2)
    } else {
        None
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut marker = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if matches!(ch, '-' | '*' | '_') {
            match marker {
                None => {
                    marker = Some(ch);
                    count = 1;
                }
                Some(m) if m == ch => count += 1,
                Some(_) => return false,
            }
        } else {
            return false;
        }
    }
    count >= 3
}

fn is_table_row(trimmed: &str) -> bool {
    trimmed.starts_with('|') || trimmed.bytes().filter(|&b| b == b'|').count() >= 2
}

fn is_list_item(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
        return true;
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits) {
        let rest = &trimmed[digits..];
        return rest.starts_with(". ") || rest.starts_with(") ");
    }
    false
}

fn normalize_heading(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| match ch {
            '#' | '*' | '_' | '`' | ':' => ' ',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_artifact_heading(norm: &str) -> bool {
    matches!(norm, "pr" | "pull request") || is_artifact_label(norm)
}

fn is_artifact_label(norm: &str) -> bool {
    matches!(
        norm,
        "draft pr"
            | "draft pull request"
            | "pr body"
            | "pr title"
            | "pr description"
            | "draft pr body"
            | "draft pr title"
            | "draft pr description"
            | "pull request body"
            | "pull request description"
            | "commit message"
            | "draft commit"
            | "draft commit message"
            | "suggested commit"
            | "suggested commit message"
            | "excerpt"
            | "quote"
            | "quoted"
            | "transcript"
    ) || norm.starts_with("draft pr ")
        || norm.starts_with("pr body ")
        || norm.starts_with("commit message ")
}

fn starts_with_artifact_label(line: &str) -> bool {
    let Some((prefix, _)) = line.split_once(':') else {
        return false;
    };
    is_artifact_label(&normalize_heading(prefix))
}

fn split_sentences(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    let mut in_double = false;
    let mut in_curly_double = false;
    let mut in_single = false;
    let mut in_curly_single = false;
    let mut backtick_run = 0usize;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if backtick_run > 0 {
            if ch == '`' {
                let mut run = 0;
                while i + run < chars.len() && chars[i + run].1 == '`' {
                    run += 1;
                }
                if run == backtick_run {
                    backtick_run = 0;
                }
                i += run;
                continue;
            }
            i += 1;
            continue;
        }
        if ch == '`' {
            let mut run = 0;
            while i + run < chars.len() && chars[i + run].1 == '`' {
                run += 1;
            }
            if has_closing_backticks(&chars, i + run, run) {
                backtick_run = run;
            }
            i += run;
            continue;
        }
        if in_double {
            if ch == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_curly_double {
            if ch == '”' {
                in_curly_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if ch == '\'' && (i + 1 == chars.len() || !chars[i + 1].1.is_alphanumeric()) {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_curly_single {
            if ch == '’' && (i + 1 == chars.len() || !chars[i + 1].1.is_alphanumeric()) {
                in_curly_single = false;
            }
            i += 1;
            continue;
        }

        match ch {
            '"' if has_closing_double(&chars, i + 1) => {
                in_double = true;
                i += 1;
                continue;
            }
            '“' if chars[i + 1..].iter().any(|&(_, c)| c == '”') => {
                in_curly_double = true;
                i += 1;
                continue;
            }
            '\'' if (i == 0 || !chars[i - 1].1.is_alphanumeric())
                && has_closing_single(&chars, i + 1, '\'') =>
            {
                in_single = true;
                i += 1;
                continue;
            }
            '‘' if (i == 0 || !chars[i - 1].1.is_alphanumeric())
                && has_closing_single(&chars, i + 1, '’') =>
            {
                in_curly_single = true;
                i += 1;
                continue;
            }
            '(' => {
                paren_depth += 1;
                i += 1;
                continue;
            }
            ')' if paren_depth > 0 => {
                paren_depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }

        let at_boundary = paren_depth == 0
            && match ch {
                '\n' | '!' | '?' => true,
                '.' => bytes
                    .get(byte_idx + 1)
                    .is_none_or(|b| !b.is_ascii_alphanumeric()),
                _ => false,
            };
        if at_boundary {
            let piece = text[start..byte_idx].trim();
            if !piece.is_empty() {
                out.push((piece, ch == '?'));
            }
            start = byte_idx + ch.len_utf8();
        }
        i += 1;
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push((tail, false));
    }
    out
}

fn has_closing_backticks(chars: &[(usize, char)], mut i: usize, run: usize) -> bool {
    while i < chars.len() {
        if chars[i].1 == '`' {
            let mut count = 0;
            while i + count < chars.len() && chars[i + count].1 == '`' {
                count += 1;
            }
            if count == run {
                return true;
            }
            i += count;
        } else {
            i += 1;
        }
    }
    false
}

fn has_closing_double(chars: &[(usize, char)], mut i: usize) -> bool {
    while i < chars.len() {
        if chars[i].1 == '\\' {
            i += 2;
            continue;
        }
        if chars[i].1 == '"' {
            return true;
        }
        i += 1;
    }
    false
}

fn has_closing_single(chars: &[(usize, char)], from: usize, close: char) -> bool {
    (from..chars.len())
        .any(|j| chars[j].1 == close && (j + 1 == chars.len() || !chars[j + 1].1.is_alphanumeric()))
}

fn strip_quoted_and_code(sentence: &str) -> String {
    let chars: Vec<char> = sentence.chars().collect();
    let mut out = String::with_capacity(sentence.len());
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '`' => {
                let mut ticks = 0;
                while i + ticks < chars.len() && chars[i + ticks] == '`' {
                    ticks += 1;
                }
                if let Some(end) = find_closing_ticks(&chars, i + ticks, ticks) {
                    out.push_str(" § ");
                    i = end;
                    continue;
                }
                for _ in 0..ticks {
                    out.push('`');
                }
                i += ticks;
            }
            '"' => {
                if let Some(end) = find_closing_double_char(&chars, i + 1) {
                    out.push_str(" § ");
                    i = end;
                    continue;
                }
                out.push('"');
                i += 1;
            }
            '“' => {
                if let Some(pos) = chars[i + 1..].iter().position(|&c| c == '”') {
                    out.push_str(" § ");
                    i = i + 1 + pos + 1;
                    continue;
                }
                out.push('“');
                i += 1;
            }
            '\'' if i == 0 || !chars[i - 1].is_alphanumeric() => {
                if let Some(end) = find_closing_single_char(&chars, i + 1, '\'') {
                    out.push_str(" § ");
                    i = end;
                    continue;
                }
                out.push('\'');
                i += 1;
            }
            '‘' if i == 0 || !chars[i - 1].is_alphanumeric() => {
                if let Some(end) = find_closing_single_char(&chars, i + 1, '’') {
                    out.push_str(" § ");
                    i = end;
                    continue;
                }
                out.push('‘');
                i += 1;
            }
            '(' => {
                if let Some(end) = find_closing_paren(&chars, i + 1) {
                    out.push_str(" § ");
                    i = end;
                    continue;
                }
                out.push('(');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    out
}

fn find_closing_ticks(chars: &[char], mut i: usize, ticks: usize) -> Option<usize> {
    while i < chars.len() {
        if chars[i] == '`' {
            let mut count = 0;
            while i + count < chars.len() && chars[i + count] == '`' {
                count += 1;
            }
            if count == ticks {
                return Some(i + count);
            }
            i += count;
        } else {
            i += 1;
        }
    }
    None
}

fn find_closing_double_char(chars: &[char], mut i: usize) -> Option<usize> {
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if chars[i] == '"' {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn find_closing_single_char(chars: &[char], from: usize, close: char) -> Option<usize> {
    (from..chars.len())
        .find(|&j| chars[j] == close && (j + 1 == chars.len() || !chars[j + 1].is_alphanumeric()))
        .map(|j| j + 1)
}

fn find_closing_paren(chars: &[char], mut i: usize) -> Option<usize> {
    let mut depth = 1usize;
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn normalize_for_matching(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '’' => '\'',
            '*' => ' ',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

fn contains_not_waiting(cleaned: &str) -> bool {
    NOT_WAITING
        .iter()
        .any(|phrase| !find_word_bounded(cleaned, phrase).is_empty())
}

fn sentence_states_wait(cleaned: &str) -> bool {
    for phrase in WAKE_ME_PHRASES {
        for at in find_word_bounded(cleaned, phrase) {
            if wake_me_is_grounded(&cleaned[..at]) {
                return true;
            }
        }
    }
    for (at, _) in cleaned.match_indices("'ll wake me") {
        let end = at + "'ll wake me".len();
        if is_word_boundary_after(cleaned, end) && wake_me_is_grounded(&cleaned[..at]) {
            return true;
        }
    }
    for phrase in CONTRACTED_FUTURE_PHRASES {
        for at in find_word_bounded(cleaned, phrase) {
            if contracted_future_is_grounded(&cleaned[..at]) {
                return true;
            }
        }
    }
    for phrase in FUTURE_PHRASES {
        for at in find_word_bounded(cleaned, phrase) {
            if future_wait_is_grounded(&cleaned[..at]) {
                return true;
            }
        }
    }
    for phrase in PROGRESSIVE_PHRASES {
        for at in find_word_bounded(cleaned, phrase) {
            let prefix = &cleaned[..at];
            let suffix = &cleaned[at + phrase.len()..];
            if progressive_wait_is_grounded(prefix, suffix) {
                return true;
            }
        }
    }
    false
}

fn wake_me_is_grounded(prefix: &str) -> bool {
    if prefix_has_conditional(prefix) {
        return false;
    }
    let clause = last_clause(prefix);
    let words = tokenize_words(clause);
    !words.iter().any(|w| NEGATING_WORDS.contains(&w.as_str()))
}

fn contracted_future_is_grounded(prefix: &str) -> bool {
    if prefix_has_conditional(prefix) {
        return false;
    }
    let clause = last_clause(prefix);
    let words = tokenize_words(clause);
    if words.iter().any(|w| NEGATING_WORDS.contains(&w.as_str())) {
        return false;
    }
    let tail = after_coordinating_conjunction(&words);
    tail.iter().all(|w| DISCOURSE_LEADINS.contains(&w.as_str()))
}

fn future_wait_is_grounded(prefix: &str) -> bool {
    if !has_clause_separator(prefix) {
        let words = tokenize_words(prefix);
        if words.iter().all(|w| LEADING_ADVERBS.contains(&w.as_str())) {
            return true;
        }
    }
    if prefix_has_conditional(prefix) {
        return false;
    }
    let clause = last_clause(prefix);
    let words = tokenize_words(clause);
    if words.iter().any(|w| NEGATING_WORDS.contains(&w.as_str())) {
        return false;
    }
    let tail = after_coordinating_conjunction(&words);
    let mut trimmed = strip_leading_discourse(tail);
    while trimmed
        .last()
        .is_some_and(|w| LEADING_ADVERBS.contains(&w.as_str()))
    {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    matches!(
        trimmed
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        ["i"] | ["we"]
    )
}

fn progressive_wait_is_grounded(prefix: &str, suffix: &str) -> bool {
    if !has_clause_separator(prefix) {
        let words = tokenize_words(prefix);
        if words.iter().all(|w| LEADING_ADVERBS.contains(&w.as_str())) {
            return !is_gerund_subject_predicate(suffix);
        }
    }
    if prefix_has_conditional(prefix) {
        return false;
    }
    let clause = last_clause(prefix);
    let words = tokenize_words(clause);
    if words.iter().any(|w| NEGATING_WORDS.contains(&w.as_str())) {
        return false;
    }
    let tail = after_coordinating_conjunction(&words);
    let mut trimmed = strip_leading_discourse(tail);
    while trimmed
        .last()
        .is_some_and(|w| LEADING_ADVERBS.contains(&w.as_str()))
    {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    let refs: Vec<&str> = trimmed.iter().map(String::as_str).collect();
    matches!(
        refs.as_slice(),
        ["i", "am"]
            | ["i'm"]
            | ["im"]
            | ["we", "are"]
            | ["we're"]
            | ["i", "will", "be"]
            | ["i'll", "be"]
            | ["ill", "be"]
            | ["we", "will", "be"]
            | ["we'll", "be"]
            | ["i", "have", "been"]
            | ["i've", "been"]
            | ["ive", "been"]
            | ["we", "have", "been"]
            | ["we've", "been"]
            | ["i", "stay"]
            | ["i", "remain"]
            | ["we", "stay"]
            | ["we", "remain"]
            | ["am"]
    )
}

fn is_gerund_subject_predicate(suffix: &str) -> bool {
    let head = suffix
        .split([',', ';', ':', '—', '–'])
        .next()
        .unwrap_or(suffix);
    let words = tokenize_words(head);
    for (index, word) in words.iter().enumerate() {
        if SUBORDINATORS_AND_PRONOUNS.contains(&word.as_str()) {
            return false;
        }
        if !GERUND_PREDICATE_VERBS.contains(&word.as_str()) {
            continue;
        }
        if !NOUN_AMBIGUOUS_PREDICATE_VERBS.contains(&word.as_str()) {
            return true;
        }
        if words
            .get(index + 1)
            .is_some_and(|next| !NOUN_FOLLOWERS.contains(&next.as_str()))
        {
            return true;
        }
    }
    false
}

fn has_clause_separator(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, ',' | ';' | ':' | '—' | '–'))
}

fn last_clause(text: &str) -> &str {
    text.rsplit([',', ';', ':', '—', '–'])
        .next()
        .unwrap_or(text)
}

fn prefix_has_conditional(prefix: &str) -> bool {
    // A semicolon terminates an earlier independent clause; only clauses after the
    // last semicolon can be a conditional lead-in for the current wait clause.
    let independent = prefix.rsplit(';').next().unwrap_or(prefix);
    let mut clauses = independent.split([',', ':', '—', '–']).peekable();
    while let Some(clause) = clauses.next() {
        let is_last = clauses.peek().is_none();
        let words = tokenize_words(clause);
        if clause_has_conditional(&words, is_last) {
            return true;
        }
        let tail = after_coordinating_conjunction(&words);
        if tail.len() != words.len() && clause_has_conditional(tail, is_last) {
            return true;
        }
    }
    false
}

fn clause_has_conditional(words: &[String], include_while: bool) -> bool {
    let trimmed = strip_leading_discourse(words);
    let Some(first) = trimmed.first() else {
        return false;
    };
    if CONDITIONAL_LEADINS.contains(&first.as_str()) {
        return true;
    }
    if include_while && first == "while" {
        return true;
    }
    trimmed.len() >= 2 && first == "in" && trimmed[1] == "case"
}

fn after_coordinating_conjunction(words: &[String]) -> &[String] {
    match words
        .iter()
        .rposition(|w| matches!(w.as_str(), "and" | "so" | "but"))
    {
        Some(idx) => &words[idx + 1..],
        None => words,
    }
}

fn strip_leading_discourse(mut words: &[String]) -> &[String] {
    while words
        .first()
        .is_some_and(|w| DISCOURSE_LEADINS.contains(&w.as_str()))
    {
        words = &words[1..];
    }
    words
}

fn tokenize_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_alphanumeric() || matches!(ch, '\'' | '@' | '#' | '-' | '_' | '§') {
            current.push(ch);
        } else if !current.is_empty() {
            let trimmed = current.trim_matches(|c| matches!(c, '\'' | '-' | '_'));
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            current.clear();
        }
    }
    if !current.is_empty() {
        let trimmed = current.trim_matches(|c| matches!(c, '\'' | '-' | '_'));
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn find_word_bounded(haystack: &str, needle: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (at, _) in haystack.match_indices(needle) {
        if is_word_boundary_before(haystack, at)
            && is_word_boundary_after(haystack, at + needle.len())
        {
            out.push(at);
        }
    }
    out
}

fn is_word_boundary_before(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-')
}

fn is_word_boundary_after(text: &str, at: usize) -> bool {
    text[at..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '-')
}
