//! What an inbox event carries of an agent's final answer: the answer whole up to a bound, above
//! it the beginning and one line that says how much is missing and how to read it.
use std::borrow::Cow;

/// An event carries this many characters of an answer.
pub(crate) const EVENT_ANSWER_CHARS: usize = 4_000;
/// The same text as JSON. The ledger, also of an older kernel on another machine, refuses a public
/// answer over 8 KiB; this leaves room for its ids and notes.
const EVENT_ANSWER_JSON_BYTES: usize = 7_000;
/// The line about the rest, and its number, fit in here.
const REST_LINE_BYTES: usize = 200;
/// How far back from the bound a cut looks for the end of a word.
const WORD_CHARS: usize = 80;

pub(crate) struct AnswerExcerpt {
    pub text: String,
    /// Characters of the answer that are not in `text`.
    pub missing: usize,
}

/// What a turn answered with: its last message and, behind a short one, the messages before it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnAnswer {
    pub before: String,
    pub last: String,
}

fn json_bytes(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// What an event carries of `answer`; `rest` says how the missing part is read.
pub(crate) fn event_turn_answer(answer: &TurnAnswer, rest: &str) -> AnswerExcerpt {
    let room = EVENT_ANSWER_JSON_BYTES.saturating_sub(rest.len());
    bounded_turn_answer(answer, EVENT_ANSWER_CHARS, room, rest)
}

/// The last message is the answer, so it keeps its place: the messages before it get the room it
/// leaves, and the line about the rest stands where they are cut.
pub(crate) fn bounded_turn_answer(
    answer: &TurnAnswer,
    chars: usize,
    json: usize,
    rest: &str,
) -> AnswerExcerpt {
    let before = answer.before.trim();
    let last = bounded_answer(&answer.last, chars, json, rest);
    if before.is_empty() || last.missing > 0 {
        return last;
    }
    // The blank line between the two, plain and as JSON.
    let chars = chars.saturating_sub(last.text.chars().count() + 2);
    let json = json.saturating_sub(last.text.chars().map(json_bytes).sum::<usize>() + 4);
    let before = bounded_answer(before, chars, json, rest);
    AnswerExcerpt {
        text: format!("{}\n\n{}", before.text, last.text),
        missing: before.missing,
    }
}

/// `answer` whole when it fits. Otherwise its beginning up to the end of a word, and how many
/// characters are missing.
fn bounded_answer(answer: &str, chars: usize, json: usize, rest: &str) -> AnswerExcerpt {
    // Before the cut: half a secret at its edge would not be recognised any more.
    let answer: Cow<'_, str> = crate::secret_redaction::redact_secrets(answer.trim());
    let whole =
        answer.chars().count() <= chars && answer.chars().map(json_bytes).sum::<usize>() <= json;
    if whole {
        return AnswerExcerpt {
            text: answer.into_owned(),
            missing: 0,
        };
    }
    let room = json.saturating_sub(REST_LINE_BYTES);
    let mut used = 0;
    let end = answer
        .char_indices()
        .take(chars)
        .take_while(|(_, c)| {
            used += json_bytes(*c);
            used <= room
        })
        .last()
        .map_or(0, |(at, c)| at + c.len_utf8());
    let shown = &answer[..end];
    let word = shown
        .char_indices()
        .rev()
        .take(WORD_CHARS)
        .find(|(_, c)| c.is_whitespace())
        .map(|(at, _)| at);
    // The bound can fall right behind a word.
    let ends_a_word = answer[end..].chars().next().is_none_or(char::is_whitespace);
    let shown = match word {
        Some(at) if !ends_a_word => &shown[..at],
        _ => shown,
    }
    .trim_end();
    let missing = answer.chars().count() - shown.chars().count();
    AnswerExcerpt {
        text: format!("{shown}\n\n[{missing} more characters. {rest}]"),
        missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REST: &str = "Read it there.";

    fn event_answer(last: &str, rest: &str) -> AnswerExcerpt {
        let answer = TurnAnswer {
            before: String::new(),
            last: last.into(),
        };
        event_turn_answer(&answer, rest)
    }

    #[test]
    fn row2044_an_answer_up_to_the_bound_is_whole() {
        let answer = format!("The number is 4711. {}", "word ".repeat(700));
        let excerpt = event_answer(&answer, REST);
        assert_eq!(excerpt.text, answer.trim());
        assert_eq!(excerpt.missing, 0);
    }

    #[test]
    fn row2044_a_longer_answer_is_its_beginning_and_says_how_much_is_missing() {
        let answer = format!("The number is 4711. {}The end.", "word ".repeat(2_000));
        let excerpt = event_answer(&answer, REST);
        let (shown, line) = excerpt.text.split_once("\n\n[").unwrap();
        assert!(shown.starts_with("The number is 4711. word"), "{shown}");
        assert!(shown.ends_with(" word"), "cut inside a word: {shown}");
        assert!(shown.chars().count() > EVENT_ANSWER_CHARS - WORD_CHARS);
        assert_eq!(
            excerpt.missing,
            answer.chars().count() - shown.chars().count()
        );
        assert_eq!(
            line,
            format!("{} more characters. {REST}]", excerpt.missing)
        );
    }

    #[test]
    fn row2044_a_short_last_message_stays_whole_behind_a_long_one() {
        for (before, last) in [
            ("word ".repeat(1_000), "FINAL: number is 4711".to_owned()),
            ("word ".repeat(700), format!("{}4711", "final ".repeat(150))),
            ("漢字 ".repeat(1_500), "FINAL: number is 4711".to_owned()),
        ] {
            let answer = TurnAnswer { before, last };
            let excerpt = event_turn_answer(&answer, REST);
            assert!(excerpt.text.ends_with(&answer.last), "{}", excerpt.text);
            let first = answer.before.split(' ').next().unwrap();
            assert!(excerpt.text.starts_with(first), "{}", excerpt.text);
            assert!(excerpt.missing > 0);
            let line = format!("[{} more characters. {REST}]\n\n", excerpt.missing);
            assert!(excerpt.text.contains(&line), "{}", excerpt.text);
            let json = serde_json::to_string(&excerpt.text).unwrap().len();
            assert!(json <= EVENT_ANSWER_JSON_BYTES + 2, "{json}");
        }
    }

    #[test]
    fn row2044_the_excerpt_fits_the_ledger_whatever_the_text_is() {
        for text in [
            "\u{1}".repeat(9_000),
            "\"\\\n".repeat(4_000),
            "漢字".repeat(5_000),
            "🦀".repeat(4_000),
            "x".repeat(90_000),
        ] {
            let rest = "r".repeat(300);
            let excerpt = event_answer(&text, &rest);
            let json = serde_json::to_string(&excerpt.text).unwrap().len();
            assert!(json <= EVENT_ANSWER_JSON_BYTES + 2, "{json}");
            assert!(excerpt.missing > 0);
        }
    }

    #[test]
    fn row2044_a_secret_at_the_cut_does_not_leave_its_first_half() {
        let answer = format!(
            "{}Authorization: Bearer abcdef0123456789abcdef0123456789 {}",
            "x ".repeat(1_980),
            "y ".repeat(500)
        );
        let excerpt = event_answer(&answer, REST);
        assert!(!excerpt.text.contains("abcdef"), "{}", excerpt.text);
    }
}
