// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1334: when the call is certain that the caller has finished. The live voice's service ends the caller's turn
//! after a short silence and starts its reply; nobody hears that reply, and nobody acts on the caller's words, until
//! this says so.
use std::time::{Duration, Instant};

/// The caller has finished when they were silent this long and their words can stand as they are.
const FINISHED_SILENCE: Duration = Duration::from_millis(1_000);
/// How long to wait when the words sound unfinished, or are not known yet.
const UNFINISHED_SILENCE: Duration = Duration::from_millis(2_000);
/// The silence the service has heard when we learn that it ended the turn: the 0.3 s it waits, and the way to it and
/// back. A caller whose last words were too quiet for us was silent for that long, however long ago we heard them.
const SERVICE_SILENCE: Duration = Duration::from_millis(500);

/// `off` ends the caller's turn as before row 1334: the service waits until it is certain and only then starts its
/// reply.
pub const ENV_CALL_EARLY_REPLIES: &str = "CHARIOX_CALL_EARLY_REPLIES";

pub fn early_replies_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(str::trim),
        Some("0" | "off" | "OFF" | "false" | "FALSE" | "no" | "NO")
    )
}

/// The caller finished their turn.
#[derive(Debug, PartialEq, Eq)]
pub struct FinishedTurn {
    /// Everything they said in it, when it is known.
    pub text: Option<String>,
    /// Since the service ended the turn.
    pub since_service: Duration,
}

/// The caller's turn from the service's first guess that it is over until the call is certain.
#[derive(Debug, Default)]
pub struct CallerTurn {
    /// The service ended the turn here, and the caller has not gone on since.
    stopped_at: Option<Instant>,
    /// The parts the service cut this turn into, those it is done writing down, and their words. A part can have none.
    parts: usize,
    written: usize,
    lines: Vec<String>,
}

impl CallerTurn {
    pub fn service_stopped(&mut self, at: Instant) {
        self.stopped_at = Some(at);
        self.parts += 1;
    }

    /// The caller talks: a turn that was not certain to be over goes on.
    pub fn caller_started(&mut self) {
        self.stopped_at = None;
    }

    /// The service ended the turn, the call is not certain yet.
    pub fn waiting(&self) -> bool {
        self.stopped_at.is_some()
    }

    /// The caller's words. Gives them back when their turn is already over, to be passed on at once.
    pub fn caller_said(&mut self, text: String) -> Option<String> {
        if self.parts == 0 {
            return Some(text);
        }
        self.lines.push(text);
        self.written += 1;
        None
    }

    /// The last part had no words (a breath, a click, or not understood): the turn does not wait for them.
    pub fn wordless(&mut self) {
        if self.parts > 0 {
            self.written += 1;
        }
    }

    /// Whether the caller has finished, given the last frame that carried their voice. True once for each turn.
    pub fn finished(&mut self, last_voiced: Option<Instant>, now: Instant) -> Option<FinishedTurn> {
        let stopped_at = self.stopped_at?;
        let words_stand =
            self.written >= self.parts && self.lines.last().is_some_and(|line| !unfinished(line));
        let needed = if words_stand {
            FINISHED_SILENCE
        } else {
            UNFINISHED_SILENCE
        };
        let since_service = now.saturating_duration_since(stopped_at);
        let heard_by_service = since_service + SERVICE_SILENCE;
        let silent = last_voiced.map_or(heard_by_service, |at| {
            now.saturating_duration_since(at).min(heard_by_service)
        });
        // A loud line never falls silent for us; the service, which hears through noise, then decides alone.
        if silent < needed && since_service < needed {
            return None;
        }
        self.stopped_at = None;
        Some(FinishedTurn {
            text: self.take_text(),
            since_service,
        })
    }

    /// Discards the in-progress turn without releasing it (used when a short mid-sentence
    /// backchannel like "Mm." or "Yes." lets the agent continue its paused sentence).
    pub fn clear(&mut self) {
        self.stopped_at = None;
        self.parts = 0;
        self.written = 0;
        self.lines.clear();
    }

    /// What the caller said in a turn that is not over, for a call that ends in the middle of it.
    pub fn take_text(&mut self) -> Option<String> {
        (self.parts, self.written) = (0, 0);
        let lines = std::mem::take(&mut self.lines);
        (!lines.is_empty()).then(|| lines.join(" "))
    }
}

/// Short mid-sentence listener acknowledgements (backchannels) in English and Spanish that mean
/// "I am listening, go on" rather than "stop talking".
#[rustfmt::skip]
const SHORT_BACKCHANNELS: &[&str] = &[
    // English & universal vocal acknowledgements
    "mm", "mmm", "mmmm", "mhm", "mmhm", "mmhmm", "hm", "hmm", "hmmm",
    "uhhuh", "uh huh", "aha", "uh", "um",
    "yes", "yeah", "yep", "yup", "right", "sure", "ok", "okay", "gotcha",
    // Spanish
    "sí", "si", "aja", "ajá", "vale", "claro", "okey", "ya",
];

/// Returns `true` when `text` is solely a brief 1-to-2 word backchannel acknowledgement
/// (for example `"Mm."`, `"Mhm"`, `"Yes."`, `"Yeah, okay."`, `"Sí."`).
pub fn is_short_backchannel(text: &str) -> bool {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|raw| {
            raw.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > 2 {
        return false;
    }
    if words.len() == 2 {
        let joined = format!("{} {}", words[0], words[1]);
        if SHORT_BACKCHANNELS.contains(&joined.as_str()) {
            return true;
        }
    }
    words
        .iter()
        .all(|word| SHORT_BACKCHANNELS.contains(&word.as_str()))
}

/// Words that lead on to more, in English and Spanish. A word that often ends a sentence is left out ("it", "so",
/// "sí", "eso"): it would make every such answer slower.
#[rustfmt::skip]
const LEADS_ON: &[&str] = &[
    // English
    "a", "an", "the", "and", "or", "but", "because", "if", "when", "that's", "my", "your", "his", "our", "their",
    "to", "of", "for", "from", "with", "at", "is", "are", "was", "i'm", "it's", "um", "uh", "uhm", "umm", "er", "erm",
    "hmm",
    // Spanish
    "el", "la", "los", "las", "un", "una", "unos", "unas", "y", "e", "o", "u", "pero", "porque", "si", "cuando",
    "que", "de", "del", "al", "en", "con", "para", "por", "mi", "tu", "su", "mis", "tus", "sus", "es", "son", "era",
    "soy", "estoy", "está", "eh", "ehm", "em", "este", "pues", "entonces",
];

/// Whether the caller's words sound as if more follows. The service ends every piece with a full stop, so that says
/// nothing; a question mark does.
fn unfinished(text: &str) -> bool {
    let text = text.trim();
    if text.ends_with([',', ';', ':', '-', '–', '—', '…']) || text.ends_with("...") {
        return true;
    }
    if text.ends_with('?') {
        return false;
    }
    let last = text
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
        .replace('’', "'");
    LEADS_ON.contains(&last.as_str()) || part_of_a_number(text)
}

/// A phone number said in groups pauses after each: three to eight digits at the end are likely not all of it. Two
/// digits ("at 10") and a time ("10:30") are an answer.
fn part_of_a_number(text: &str) -> bool {
    let digits = text
        .trim_end_matches('.')
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+' | '/'))
        .filter(char::is_ascii_digit)
        .count();
    (3..=8).contains(&digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// The caller's last voice is at 0, the service ends the turn at 500 ms. Returns when the turn is over.
    fn over_at(lines: &[&str], parts: usize) -> u64 {
        let base = Instant::now();
        let mut turn = CallerTurn::default();
        for _ in 0..parts {
            turn.service_stopped(base + ms(500));
        }
        for line in lines {
            assert_eq!(turn.caller_said((*line).to_owned()), None);
        }
        (500..5_000)
            .step_by(20)
            .find(|at| turn.finished(Some(base), base + ms(*at)).is_some())
            .expect("the turn ends")
    }

    #[test]
    fn row1334_a_finished_sentence_is_over_after_one_second_an_unfinished_one_after_two() {
        for finished in [
            "Can Miguel meet tomorrow at 10 in the morning?",
            "Could you also ask him to call me back this afternoon.",
            "Tomorrow at 10.",
            "At 10:30.",
            "My number is 0170 1234567.",
            "What is it for?",
            "Sí, gracias.",
            "¿Puede llamarme mañana?",
            "Quiero hablar con Miguel.",
        ] {
            assert_eq!(over_at(&[finished], 1), 1_000, "{finished}");
        }
        for unfinished in [
            "My number is.",
            "I wanted to ask him, um.",
            "I can come on Monday and.",
            "Well,",
            "It is 0170.",
            "555 12",
            "I was thinking...",
            "Mi número es.",
            "Quería preguntarle si.",
            "Puedo el lunes, pero…",
            "Es para el.",
        ] {
            assert_eq!(over_at(&[unfinished], 1), 2_000, "{unfinished}");
        }
    }

    #[test]
    fn row1334_words_that_are_not_written_down_yet_hold_the_turn() {
        assert_eq!(over_at(&[], 1), 2_000);
        // Only the first of two parts is known: the last words may still be anything.
        assert_eq!(over_at(&["Hi, this is Alex calling."], 2), 2_000);
    }

    /// A click after the sentence is a part of its own, and the service has no words for it.
    #[test]
    fn row1334_a_part_without_words_does_not_hold_the_turn() {
        let base = Instant::now();
        let over_at = |line: Option<&str>| {
            let mut turn = CallerTurn::default();
            turn.service_stopped(base);
            if let Some(line) = line {
                assert_eq!(turn.caller_said(line.to_owned()), None);
                turn.caller_started();
                turn.service_stopped(base);
            }
            turn.wordless();
            (0..5_000)
                .step_by(20)
                .find(|at| turn.finished(None, base + ms(*at)).is_some())
                .expect("the turn ends")
        };
        assert_eq!(over_at(Some("Can he call me back?")), 500);
        assert_eq!(over_at(Some("My number is")), 1_500);
        // Nothing at all was understood: what they said is not known.
        assert_eq!(over_at(None), 1_500);

        // One that comes after the turn belongs to no turn.
        let mut turn = CallerTurn::default();
        turn.wordless();
        turn.service_stopped(base);
        assert_eq!(turn.finished(None, base + ms(500)), None);
    }

    #[test]
    fn row1334_a_caller_who_goes_on_keeps_the_turn_and_its_words_together() {
        let base = Instant::now();
        let mut turn = CallerTurn::default();
        turn.service_stopped(base + ms(700));
        assert!(turn.waiting());
        assert_eq!(turn.finished(Some(base), base + ms(840)), None);
        turn.caller_started();
        assert!(!turn.waiting());
        // The first part's words arrive while the caller talks on.
        assert_eq!(turn.caller_said("Hi, this is Alex.".to_owned()), None);
        assert_eq!(turn.finished(Some(base), base + ms(9_000)), None);
        let last = base + ms(3_000);
        turn.service_stopped(last + ms(500));
        assert_eq!(turn.caller_said("Can he call me?".to_owned()), None);
        assert_eq!(turn.finished(Some(last), last + ms(980)), None);
        assert_eq!(
            turn.finished(Some(last), last + ms(1_000)),
            Some(FinishedTurn {
                text: Some("Hi, this is Alex. Can he call me?".to_owned()),
                since_service: ms(500),
            })
        );
        // Once: and words that come late are passed on at once.
        assert_eq!(turn.finished(Some(last), last + ms(5_000)), None);
        assert_eq!(turn.caller_said("Bye.".to_owned()), Some("Bye.".to_owned()));
    }

    /// The end of the sentence was too quiet for us: our own count of the silence is far too long.
    #[test]
    fn row1334_a_quiet_caller_gets_the_same_pause() {
        let base = Instant::now();
        let mut turn = CallerTurn::default();
        turn.service_stopped(base);
        assert_eq!(turn.caller_said("This is Alex.".to_owned()), None);
        let long_ago = base.checked_sub(ms(4_000));
        for last_voiced in [long_ago, None] {
            assert_eq!(turn.finished(last_voiced, base + ms(480)), None);
        }
        assert!(turn.finished(long_ago, base + ms(500)).is_some());
    }

    #[test]
    fn row1334_a_loud_line_still_ends_the_turn() {
        let base = Instant::now();
        let mut turn = CallerTurn::default();
        turn.service_stopped(base);
        assert_eq!(turn.caller_said("That is all.".to_owned()), None);
        // Every frame is loud.
        let at = |value| base + ms(value);
        assert_eq!(turn.finished(Some(at(980)), at(980)), None);
        assert!(turn.finished(Some(at(1_000)), at(1_000)).is_some());
    }

    #[test]
    fn row1334_one_value_brings_back_the_old_turn_end() {
        assert!(early_replies_enabled(None));
        assert!(early_replies_enabled(Some("on")));
        for off in ["off", " 0 ", "false", "no"] {
            assert!(!early_replies_enabled(Some(off)), "{off}");
        }
    }

    #[test]
    fn short_backchannels_are_recognized_without_swallowing_real_interruptions() {
        for bc in [
            "Mm.",
            "Mmm",
            "Mhm.",
            "Uh-huh.",
            "Uh huh",
            "Yes.",
            "Yeah!",
            "Okay.",
            "OK",
            "Right.",
            "Sure.",
            "Sí.",
            "Vale.",
            "Claro.",
            "Yeah, okay.",
        ] {
            assert!(is_short_backchannel(bc), "expected backchannel: {bc}");
        }
        for real in [
            "",
            "No.",
            "Wait.",
            "Stop.",
            "Hold on.",
            "Yes, wait.",
            "Actually tomorrow at five.",
            "Sí, pero mejor mañana.",
            "Excuse me.",
            "Yes yes yes.",
        ] {
            assert!(
                !is_short_backchannel(real),
                "must not treat real interruption as backchannel: {real}"
            );
        }
    }
}
