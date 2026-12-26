//! Converts raw Markdown agent replies into concise spoken prose.

/// Default maximum character budget for a spoken reply (~20-30s of speech).
pub const DEFAULT_MAX_SPOKEN_CHARS: usize = 480;

const MAX_INLINE_CODE_CHARS: usize = 32;

/// Cleaned spoken text ready for synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenSummary {
    pub text: String,
    pub truncated: bool,
}

/// Extracts concise spoken prose from a raw Markdown reply. Returns empty text when the reply
/// contains only code, diffs, logs, tables, or formatting (never invents words the agent did not write).
pub fn prepare_spoken_text(raw: &str, max_chars: usize) -> SpokenSummary {
    prepare_prose(raw, max_chars, false)
}

/// Extracts concise spoken prose from a Markdown reply or streaming sentence, returning empty text
/// when the chunk contains only code, diffs, tables, horizontal rules, or raw logs (never fabricates
/// a fallback sentence mid-stream).
pub fn prepare_spoken_prose(raw: &str, max_chars: usize) -> SpokenSummary {
    prepare_prose(raw, max_chars, false)
}

/// The same for the rest of a reply. Empty when nothing of it can be said, because something came before it. In
/// `mid_line` it is the rest of a line: "at 7:45 from platform 4." is not a line of a stack trace there.
pub fn prepare_spoken_rest(raw: &str, max_chars: usize, mid_line: bool) -> SpokenSummary {
    prepare_prose(raw, max_chars, mid_line)
}

fn prepare_prose(raw: &str, max_chars: usize, mut mid_line: bool) -> SpokenSummary {
    if raw.trim().is_empty() {
        return SpokenSummary {
            text: String::new(),
            truncated: false,
        };
    }
    if max_chars == 0 {
        return SpokenSummary {
            text: String::new(),
            truncated: true,
        };
    }

    let cleaned_input = strip_ansi(raw);
    let mut segments: Vec<(String, bool)> = Vec::new();
    let mut fence: Option<Fence> = None;
    let mut in_diff = false;
    let mut saw_blank = false;

    for raw_line in cleaned_input.lines() {
        let trimmed = raw_line.trim();
        if std::mem::take(&mut mid_line) {
            fence = opening_fence(trimmed);
            if fence.is_some() {
                saw_blank = true;
            } else if !is_markdown_table_line(trimmed) && !is_raw_log_line(trimmed) {
                let inline = clean_inline_markdown(trimmed);
                if !inline.is_empty() {
                    segments.push((inline, false));
                }
            }
            continue;
        }

        if let Some((fence_char, fence_len)) = fence {
            if is_closing_fence(trimmed, fence_char, fence_len) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = opening_fence(trimmed) {
            fence = Some(opened);
            saw_blank = true;
            continue;
        }

        if trimmed.is_empty() {
            in_diff = false;
            saw_blank = true;
            continue;
        }

        if is_diff_header(raw_line, trimmed) {
            in_diff = true;
            saw_blank = true;
            continue;
        }
        if in_diff {
            if is_diff_body_line(raw_line) {
                continue;
            }
            in_diff = false;
        }

        if is_horizontal_rule(trimmed)
            || is_markdown_table_line(trimmed)
            || is_stack_trace_line(trimmed)
            || is_raw_log_line(trimmed)
        {
            saw_blank = true;
            continue;
        }

        let (line_text, is_structural) = strip_line_prefix(trimmed);
        let inline = clean_inline_markdown(line_text);
        if inline.is_empty() {
            continue;
        }
        segments.push((inline, is_structural || saw_blank));
        saw_blank = false;
    }

    let joined = join_segments(&segments);
    if joined.is_empty() {
        return SpokenSummary {
            text: String::new(),
            truncated: false,
        };
    }
    truncate_to_budget(&joined, max_chars, false)
}

fn strip_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                // CSI sequence: ESC [ params intermediates final (@-~)
                i += 2;
                while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                while i < bytes.len() && !input.is_char_boundary(i) {
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b']' {
                // OSC sequence terminated by BEL or ST (ESC \)
                i += 2;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                while i < bytes.len() && !input.is_char_boundary(i) {
                    i += 1;
                }
                continue;
            }
            i += 1;
            if i < bytes.len() {
                if let Some(ch) = input[i..].chars().next() {
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// The marks that open a code block, and how many.
pub(super) type Fence = (char, usize);

pub(super) fn opening_fence(trimmed: &str) -> Option<Fence> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        // Inline backticks on the same line (e.g. ```foo```) are not multi-line fences.
        let rest = &trimmed[count..];
        if first == '`' && rest.contains('`') {
            return None;
        }
        Some((first, count))
    } else {
        None
    }
}

pub(super) fn is_closing_fence(trimmed: &str, fence_char: char, fence_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == fence_char).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

fn is_diff_header(raw_line: &str, trimmed: &str) -> bool {
    trimmed.starts_with("diff --git ")
        || trimmed.starts_with("@@ ")
        || raw_line.starts_with("+++ ")
        || raw_line.starts_with("--- ")
}

fn is_diff_body_line(raw_line: &str) -> bool {
    raw_line.starts_with('+')
        || raw_line.starts_with('-')
        || raw_line.starts_with(' ')
        || raw_line.starts_with('\\')
        || raw_line.starts_with("index ")
        || raw_line.starts_with("new file mode ")
        || raw_line.starts_with("deleted file mode ")
        || raw_line.starts_with("old mode ")
        || raw_line.starts_with("new mode ")
        || raw_line.starts_with("similarity index ")
        || raw_line.starts_with("rename from ")
        || raw_line.starts_with("rename to ")
        || raw_line.starts_with("Binary files ")
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == '-' || ch == '*' || ch == '_' {
            match marker {
                None => marker = Some(ch),
                Some(prev) if prev != ch => return false,
                _ => {}
            }
            count += 1;
        } else {
            return false;
        }
    }
    count >= 3
}

fn is_markdown_table_line(trimmed: &str) -> bool {
    if trimmed.starts_with('|') && trimmed[1..].contains('|') {
        return true;
    }
    // Pipe-delimited separator row without outer pipes, e.g. `--- | ---`
    if trimmed.contains('|')
        && trimmed.contains("---")
        && trimmed
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
    {
        return true;
    }
    false
}

fn is_stack_trace_line(trimmed: &str) -> bool {
    if trimmed.starts_with("Traceback (most recent call last):")
        || trimmed.starts_with("stack backtrace:")
        || (trimmed.starts_with("thread '") && trimmed.contains(" panicked at "))
        || (trimmed.starts_with("File \"") && trimmed.contains(", line "))
        || trimmed.starts_with("note: run with `RUST_BACKTRACE")
    {
        return true;
    }
    if is_at_stack_frame(trimmed) {
        return true;
    }
    // Numbered backtrace frames like `0: 0x55a1... - std::panicking` or `12: chariox::...`
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        if !prefix.is_empty()
            && prefix.len() <= 4
            && prefix.bytes().all(|b| b.is_ascii_digit())
            && rest.starts_with(' ')
            && (rest.contains("0x") || rest.contains("::") || rest.contains("at /"))
        {
            return true;
        }
    }
    false
}

/// Matches real `at ...` stack trace frames (e.g. `at handleRequest (server.ts:19:4)`, `at src/main.rs:42`,
/// `at 0x7fff1234`) without dropping ordinary prose such as `at 7:45 and at 8:15.` or `at 9:30 (room B)`.
fn is_at_stack_frame(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("at ") else {
        return false;
    };
    if rest.contains("0x") {
        return true;
    }
    rest.split_whitespace().any(|word| {
        let token = word.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';'));
        let Some((before, after)) = token.rsplit_once(':') else {
            return false;
        };
        if after.is_empty() || !after.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let file = before
            .rsplit_once(':')
            .filter(|(_, line)| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
            .map_or(before, |(prefix, _)| prefix);
        !file.is_empty()
            && !file.bytes().all(|b| b.is_ascii_digit())
            && (file.contains('.')
                || file.contains('/')
                || file.contains('\\')
                || file.starts_with("node:"))
    })
}

fn is_raw_log_line(trimmed: &str) -> bool {
    // Raw JSON object or array line
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && (trimmed.contains("\":") || serde_json::from_str::<serde_json::Value>(trimmed).is_ok())
    {
        return true;
    }

    // Hex dump line: `00000000: 48 65 6c 6c ...` or `0x0000: 48 65 6c 6c ...`
    if is_hex_dump_line(trimmed) {
        return true;
    }

    // Timestamp-prefixed log line (ISO-8601 or HH:MM:SS)
    let stripped_bracket = trimmed.strip_prefix('[').unwrap_or(trimmed);
    if looks_like_timestamp_prefix(stripped_bracket) && contains_log_level(trimmed) {
        return true;
    }

    // Bracketed or bare log-level prefix with structured separator
    for level in [
        "TRACE", "DEBUG", "INFO", "WARN", "WARNING", "ERROR", "FATAL",
    ] {
        if let Some(rest) = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_prefix(level))
            .and_then(|s| s.strip_prefix(']'))
        {
            if rest.is_empty() || rest.starts_with(' ') || rest.starts_with(':') {
                return true;
            }
        }
        if let Some(rest) = trimmed.strip_prefix(level) {
            if rest.starts_with(": ")
                || (rest.starts_with(' ')
                    && (rest.contains("::")
                        || rest.contains(" [")
                        || rest.contains(" - ")
                        || rest.trim_start().contains(':')))
            {
                return true;
            }
        }
    }

    false
}

fn is_hex_dump_line(trimmed: &str) -> bool {
    let Some((offset, rest)) = trimmed.split_once(':') else {
        return false;
    };
    let offset = offset.strip_prefix("0x").unwrap_or(offset);
    if offset.len() < 4 || !offset.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let hex_tokens = rest
        .split_whitespace()
        .take(8)
        .filter(|tok| {
            (tok.len() == 2 || tok.len() == 4) && tok.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .count();
    hex_tokens >= 4
}

fn looks_like_timestamp_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    // YYYY-MM-DD[T ]
    if b.len() >= 11
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && (b[10] == b'T' || b[10] == b' ')
    {
        return true;
    }
    // HH:MM:SS
    b.len() >= 8
        && b[0..2].iter().all(u8::is_ascii_digit)
        && b[2] == b':'
        && b[3..5].iter().all(u8::is_ascii_digit)
        && b[5] == b':'
        && b[6..8].iter().all(u8::is_ascii_digit)
}

fn contains_log_level(s: &str) -> bool {
    for token in s.split(|c: char| !c.is_ascii_alphabetic()) {
        if matches!(
            token,
            "TRACE" | "DEBUG" | "INFO" | "WARN" | "WARNING" | "ERROR" | "FATAL" | "CRITICAL"
        ) {
            return true;
        }
    }
    false
}

fn strip_line_prefix(mut line: &str) -> (&str, bool) {
    let mut structural = false;
    while let Some(rest) = line.strip_prefix('>') {
        line = rest.trim_start();
        structural = true;
    }
    // Heading `# ...`
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &line[hashes..];
        if rest.is_empty() || rest.starts_with(' ') {
            let trimmed = rest.trim().trim_end_matches('#').trim();
            return (trimmed, true);
        }
    }
    // Unordered list bullet
    for prefix in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return (rest.trim_start(), true);
        }
    }
    // Ordered list item: `1. ` or `1) `
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && digits <= 4 {
        let after = &line[digits..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            return (rest.trim_start(), true);
        }
    }
    (line, structural)
}

fn clean_inline_markdown(input: &str) -> String {
    // 1. Strip images `![alt](url)` and replace links `[label](url)` -> `label`.
    let no_links = rewrite_links_and_images(input);
    // 2. Filter inline code spans `` `...` ``.
    let no_long_code = filter_inline_code(&no_links);
    // 3. Drop bare http(s):// URLs.
    let no_urls = strip_bare_urls(&no_long_code);
    // 4. Strip emphasis markers (`**`, `__`, `~~`, `*`, boundary `_`).
    let no_emphasis = strip_emphasis(&no_urls);
    compact_punctuation_and_spaces(&no_emphasis)
}

fn rewrite_links_and_images(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let is_image = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        let is_link = bytes[i] == b'[';
        if is_image || is_link {
            let label_start = if is_image { i + 2 } else { i + 1 };
            if let Some((label, after_url)) = parse_markdown_link(input, label_start) {
                if !is_image {
                    let trimmed = label.trim();
                    if !trimmed.is_empty()
                        && !trimmed.starts_with("http://")
                        && !trimmed.starts_with("https://")
                    {
                        out.push_str(trimmed);
                    }
                }
                i = after_url;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_markdown_link(input: &str, label_start: usize) -> Option<(&str, usize)> {
    let bytes = input.as_bytes();
    let mut bracket_depth = 1usize;
    let mut pos = label_start;
    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' if pos + 1 < bytes.len() => pos += 2,
            b'[' => {
                bracket_depth += 1;
                pos += 1;
            }
            b']' => {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    break;
                }
                pos += 1;
            }
            _ => pos += 1,
        }
    }
    if bracket_depth != 0 || pos + 1 >= bytes.len() || bytes[pos + 1] != b'(' {
        return None;
    }
    let label = &input[label_start..pos];
    let mut url_pos = pos + 2;
    let mut paren_depth = 1usize;
    while url_pos < bytes.len() {
        match bytes[url_pos] {
            b'\\' if url_pos + 1 < bytes.len() => url_pos += 2,
            b'(' => {
                paren_depth += 1;
                url_pos += 1;
            }
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    return Some((label, url_pos + 1));
                }
                url_pos += 1;
            }
            _ => url_pos += 1,
        }
    }
    None
}

fn filter_inline_code(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('`') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start..];
        let ticks = after_start.bytes().take_while(|&b| b == b'`').count();
        let body_start = &after_start[ticks..];
        let closing = "`".repeat(ticks);
        if let Some(end) = body_start.find(&closing) {
            let inner = body_start[..end].trim();
            if keep_inline_code_token(inner) {
                out.push_str(inner);
            }
            rest = &body_start[end + ticks..];
        } else {
            // Unmatched backtick: drop it and continue.
            rest = body_start;
        }
    }
    out.push_str(rest);
    out
}

fn keep_inline_code_token(token: &str) -> bool {
    !token.is_empty()
        && token.chars().count() <= MAX_INLINE_CODE_CHARS
        && !token.chars().any(char::is_whitespace)
        && !token.contains('/')
        && !token.contains('\\')
}

fn strip_bare_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for word in input.split_whitespace() {
        let stripped = word
            .trim_start_matches(['<', '(', '['])
            .trim_end_matches(['>', ')', ']', '.', ',', ';', ':']);
        if stripped.starts_with("http://") || stripped.starts_with("https://") {
            // Preserve trailing sentence punctuation attached to a bare URL if any.
            if let Some(last) = word.chars().last().filter(|c| matches!(c, '.' | '!' | '?')) {
                if !out.is_empty() && !out.ends_with(['.', '!', '?']) {
                    out.push(last);
                }
            }
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn strip_emphasis(input: &str) -> String {
    // Strip multi-char markers first, then single `*`, then word-boundary `_`.
    let cleaned = input
        .replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .replace('*', "");
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = String::with_capacity(cleaned.len());
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == '_' {
            let prev = idx.checked_sub(1).and_then(|i| chars.get(i)).copied();
            let next = chars.get(idx + 1).copied();
            let inside_identifier = prev.is_some_and(|c| c.is_alphanumeric())
                && next.is_some_and(|c| c.is_alphanumeric());
            if !inside_identifier {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn compact_punctuation_and_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if matches!(ch, '.' | ',' | ';' | ':' | '!' | '?') && prev_space {
            out.pop();
        }
        out.push(ch);
        prev_space = false;
    }
    let trimmed = out.trim();
    // Remove empty parentheses left behind by stripped links/code.
    let collapsed = trimmed.replace("()", "").replace("( )", "");
    collapsed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn join_segments(segments: &[(String, bool)]) -> String {
    let mut out = String::new();
    for (segment, is_structural) in segments {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        if !out.is_empty() {
            if *is_structural && !ends_with_sentence_boundary(&out) {
                out.push('.');
            }
            out.push(' ');
        }
        out.push_str(segment);
    }
    // Collapse accidental double periods from joining.
    while out.contains("..") {
        out = out.replace("..", ".");
    }
    out.trim().to_string()
}

fn ends_with_sentence_boundary(s: &str) -> bool {
    s.trim_end()
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | ':' | ';'))
}

fn truncate_to_budget(text: &str, max_chars: usize, forced_truncated: bool) -> SpokenSummary {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return SpokenSummary {
            text: text.to_string(),
            truncated: forced_truncated,
        };
    }

    let cutoff_byte = text
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(idx, _)| idx);
    let prefix = &text[..cutoff_byte];

    // Prefer the last sentence boundary inside `prefix`.
    if let Some(end) = last_sentence_boundary(prefix, text) {
        let candidate = prefix[..end].trim_end();
        if !candidate.is_empty() {
            return SpokenSummary {
                text: candidate.to_string(),
                truncated: true,
            };
        }
    }

    // Fallback: break cleanly on a word boundary within `max_chars`.
    if let Some(space) = prefix.rfind(char::is_whitespace) {
        let candidate = prefix[..space]
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-'));
        if !candidate.is_empty() {
            return SpokenSummary {
                text: candidate.to_string(),
                truncated: true,
            };
        }
    }

    SpokenSummary {
        text: prefix.trim_end().to_string(),
        truncated: true,
    }
}

fn last_sentence_boundary(prefix: &str, full: &str) -> Option<usize> {
    let mut best = None;
    let chars: Vec<(usize, char)> = prefix.char_indices().collect();
    for (pos, &(byte_idx, ch)) in chars.iter().enumerate() {
        if !matches!(ch, '.' | '!' | '?') {
            continue;
        }
        let end_byte = byte_idx + ch.len_utf8();
        let next_in_full = full[end_byte..].chars().next();
        // Avoid splitting decimals or version numbers like `3.14` or `v1.2`.
        if ch == '.' {
            let prev = pos.checked_sub(1).map(|p| chars[p].1);
            if prev.is_some_and(|c| c.is_ascii_digit())
                && next_in_full.is_some_and(|c| c.is_ascii_digit())
            {
                continue;
            }
        }
        if next_in_full.is_none() || next_in_full.is_some_and(char::is_whitespace) {
            best = Some(end_byte);
        }
    }
    best
}
