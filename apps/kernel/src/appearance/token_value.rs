//! Whether a value is of its token's type: the port of Cloud's
//! `packages/terminal-os-model/src/tokens/token-value.ts`. Typed values, no
//! raw CSS and no `url()`. `registry.json`'s `value_checks` hold that check's
//! verdicts, and the tests hold this one to every one of them.
use regex::Regex;
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TokenType {
    Colour,
    Length,
    Font,
    Duration,
    Percentage,
    Shadow,
    Border,
}

impl TokenType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TokenType::Colour => "colour",
            TokenType::Length => "length",
            TokenType::Font => "font",
            TokenType::Duration => "duration",
            TokenType::Percentage => "percentage",
            TokenType::Shadow => "shadow",
            TokenType::Border => "border",
        }
    }

    /// As the theme-document check names a type in its refusals.
    pub(crate) fn described(self) -> &'static str {
        match self {
            TokenType::Colour => "a colour",
            TokenType::Length => "a length",
            TokenType::Font => "a font list",
            TokenType::Duration => "a duration",
            TokenType::Percentage => "a percentage",
            TokenType::Shadow => "a shadow",
            TokenType::Border => "a border",
        }
    }
}

struct Patterns {
    hex: Regex,
    colour_function: Regex,
    length: Regex,
    percentage: Regex,
    duration: Regex,
    font_name: Regex,
    border_style: Regex,
    colour_keyword: Regex,
    part: Regex,
}

/// JavaScript's `\d` and `\w` are ASCII; Rust's are Unicode, so the classes are spelled out.
fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let number = r"-?(?:[0-9]+\.?[0-9]*|\.[0-9]+)";
        let compile = |pattern: String| Regex::new(&pattern).expect("token value pattern");
        Patterns {
            hex: compile(r"(?i)^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$".into()),
            colour_function: compile(format!(
                r"(?i)^(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\((?:\s*(?:{number}(?:%|deg|turn|rad)?|none|/|,)\s*)+\)$"
            )),
            length: compile(format!(
                r"^(?:0|{number}(?:px|rem|em|%|vh|vw|vmin|vmax|ch|ex|pt))$"
            )),
            percentage: compile(format!(r"^{number}%$")),
            duration: compile(format!(r"^{number}m?s$")),
            font_name: compile(r#"^(?:"[^"\\]+"|'[^'\\]+'|[A-Za-z][A-Za-z0-9_ -]*)$"#.into()),
            border_style: compile(
                r"^(?:none|hidden|solid|dashed|dotted|double|groove|ridge|inset|outset)$".into(),
            ),
            colour_keyword: compile(r"(?i)^(?:transparent|currentcolor)$".into()),
            part: compile(r"(?:[^\s(]+|\([^)]*\))+".into()),
        }
    })
}

fn is_colour(value: &str) -> bool {
    let patterns = patterns();
    patterns.hex.is_match(value)
        || patterns.colour_function.is_match(value)
        || patterns.colour_keyword.is_match(value)
}

/// Space-separated parts outside parentheses.
fn parts(value: &str) -> Vec<&str> {
    patterns()
        .part
        .find_iter(value)
        .map(|found| found.as_str())
        .collect()
}

/// Split at each comma not inside parentheses: JavaScript's `/,(?![^(]*\))/`,
/// a comma whose next `)` does not come before its next `(`.
fn comma_list(value: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0;
    for (index, character) in value.char_indices() {
        if character != ',' {
            continue;
        }
        let rest = &value[index + 1..];
        let closes_first = rest
            .find(['(', ')'])
            .is_some_and(|at| rest[at..].starts_with(')'));
        if !closes_first {
            items.push(value[start..index].trim());
            start = index + 1;
        }
    }
    items.push(value[start..].trim());
    items
}

pub(crate) fn fits(kind: TokenType, value: &str) -> bool {
    let value = value.trim();
    let patterns = patterns();
    let length = |part: &str| patterns.length.is_match(part);
    match kind {
        TokenType::Colour => is_colour(value),
        TokenType::Length => length(value),
        TokenType::Percentage => patterns.percentage.is_match(value),
        TokenType::Duration => patterns.duration.is_match(value),
        TokenType::Font => comma_list(value)
            .iter()
            .all(|name| patterns.font_name.is_match(name)),
        TokenType::Shadow => {
            value == "none"
                || comma_list(value).iter().all(|shadow| {
                    let parts = parts(shadow);
                    !parts.is_empty()
                        && parts
                            .iter()
                            .all(|part| *part == "inset" || length(part) || is_colour(part))
                })
        }
        TokenType::Border => {
            let parts = parts(value);
            !parts.is_empty()
                && parts.iter().all(|part| {
                    length(part) || patterns.border_style.is_match(part) || is_colour(part)
                })
        }
    }
}
