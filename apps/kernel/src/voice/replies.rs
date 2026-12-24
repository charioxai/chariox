//! Row 1248: an agent's reply text while it streams, for reading it aloud as it is written. The provider output
//! fan-out publishes every reply chunk here; with nobody listening, publishing costs one atomic load.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use tokio::sync::broadcast;

use super::spoken;

const LISTENER_BUFFER: usize = 1024;

/// One piece of an agent's reply. `replaces` carries the whole text of its `merge_key` so far instead of an addition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyText {
    pub merge_key: Option<String>,
    pub text: String,
    pub replaces: bool,
}

#[derive(Default)]
pub struct ReplyListeners {
    listeners: Mutex<HashMap<(String, String), broadcast::Sender<ReplyText>>>,
    /// Agents with at least one listener entry; zero lets publishing skip the lock.
    listened: AtomicUsize,
}

impl ReplyListeners {
    fn listeners(&self) -> MutexGuard<'_, HashMap<(String, String), broadcast::Sender<ReplyText>>> {
        self.listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Every reply chunk of `agent_id` in `session_id` from now on.
    pub fn listen(&self, session_id: &str, agent_id: &str) -> broadcast::Receiver<ReplyText> {
        let mut listeners = self.listeners();
        let receiver = listeners
            .entry((session_id.to_owned(), agent_id.to_owned()))
            .or_insert_with(|| broadcast::channel(LISTENER_BUFFER).0)
            .subscribe();
        self.listened.store(listeners.len(), Ordering::SeqCst);
        receiver
    }

    pub fn publish(
        &self,
        session_id: &str,
        agent_id: &str,
        merge_key: Option<&str>,
        bytes: &[u8],
        replaces: bool,
    ) {
        if self.listened.load(Ordering::SeqCst) == 0 {
            return;
        }
        let mut listeners = self.listeners();
        let key = (session_id.to_owned(), agent_id.to_owned());
        let Some(sender) = listeners.get(&key) else {
            return;
        };
        let delivered = sender.send(ReplyText {
            merge_key: merge_key.map(str::to_owned),
            text: String::from_utf8_lossy(bytes).into_owned(),
            replaces,
        });
        if delivered.is_err() {
            // Every listener went away.
            listeners.remove(&key);
            self.listened.store(listeners.len(), Ordering::SeqCst);
        }
    }
}

/// Splits a reply into sentences to speak as soon as each is complete. It remembers how far each merge key has been
/// handed out, so a replacement only yields what is new.
#[derive(Default)]
pub struct SentenceSplitter {
    texts: HashMap<Option<String>, (String, usize)>,
    order: Vec<Option<String>>,
    start: Start,
}

/// What is said in one go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    /// The rest of the same sentence follows.
    pub goes_on: bool,
    /// Words of the same line came before it.
    pub mid_line: bool,
}

impl Piece {
    /// Its words without Markdown and code, at most `max_chars`. Empty when it has none to say.
    pub fn words(&self, max_chars: usize) -> String {
        let prepare = if self.mid_line {
            spoken::prepare_spoken_rest
        } else {
            spoken::prepare_spoken_text
        };
        prepare(&self.text, max_chars).text
    }

    /// What a voice is given for `text`, the prepared words of this piece. A comma tells it that the sentence goes on.
    pub fn for_a_voice(&self, text: String) -> String {
        if self.goes_on && text.ends_with(char::is_alphanumeric) {
            text + ","
        } else {
            text
        }
    }
}

/// How an answer begins to be spoken.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Start {
    /// Whole sentences.
    #[default]
    Whole,
    /// Nothing was handed out yet, and a long first sentence may start with its first part.
    FirstPart,
    /// Pieces for a voice that can only be heard once a whole piece is worked out: a short one first, then as much as
    /// it works out while the pieces before are heard.
    Growing { first: usize, said: usize },
}

/// The least a voice can start with, so that it does not stop after a word.
const FIRST_PART: usize = 16;
/// The same where a sentence is also cut without a comma: long enough to sound like a group of words.
const FIRST_PIECE: usize = 24;
/// The least that is left for the piece after a cut.
const LAST_PART: usize = 12;
/// A sentence up to this length is said as a whole: its sound is ready soon enough.
const SHORT_SENTENCE: usize = 60;
/// Words of the phone's own voices, English and Spanish, that a new group of words begins with.
const GROUP_STARTS: &[&str] = &[
    "about", "al", "and", "at", "because", "between", "but", "by", "con", "de", "del", "desde",
    "en", "entre", "for", "from", "hasta", "if", "in", "of", "on", "or", "para", "pero", "por",
    "porque", "que", "sin", "than", "that", "to", "until", "when", "whether", "which", "who",
    "with", "y",
];

impl SentenceSplitter {
    /// For an answer somebody waits for: a long first sentence is handed out in two parts.
    pub fn starting_early() -> Self {
        Self {
            start: Start::FirstPart,
            ..Self::default()
        }
    }

    /// The same for the phone's own voice, which needs shorter pieces to be heard soon and without gaps.
    pub fn growing() -> Self {
        Self {
            start: Start::Growing { first: 0, said: 0 },
            ..Self::default()
        }
    }

    /// The sentences this piece completes.
    pub fn push(&mut self, piece: &ReplyText) -> Vec<String> {
        texts(self.pieces(piece))
    }

    /// The same, and whether each is a sentence or only the start of one.
    pub fn pieces(&mut self, piece: &ReplyText) -> Vec<Piece> {
        if !self.texts.contains_key(&piece.merge_key) {
            self.order.push(piece.merge_key.clone());
        }
        let (text, handed) = self.texts.entry(piece.merge_key.clone()).or_default();
        if piece.replaces {
            if !piece.text.starts_with(text.as_str()) {
                // A rewrite of what was already spoken: speak from where the new text differs.
                let same = text
                    .char_indices()
                    .zip(piece.text.chars())
                    .take_while(|((_, a), b)| a == b)
                    .last()
                    .map(|((index, a), _)| index + a.len_utf8())
                    .unwrap_or(0);
                // Say the changed sentence again from its start.
                *handed = (*handed).min(last_sentence_boundary(&piece.text, same));
            }
            *text = piece.text.clone();
        } else {
            text.push_str(&piece.text);
        }
        let mut sentences = Vec::new();
        while let Some((end, goes_on)) = self.start.next_end(&text[*handed..]) {
            let sentence = text[*handed..*handed + end].trim();
            if !sentence.is_empty() {
                self.start.said(sentence.len());
                sentences.push(Piece {
                    text: sentence.to_owned(),
                    goes_on,
                    mid_line: mid_line(text, *handed),
                });
            }
            *handed += end;
        }
        sentences
    }

    /// What is left unsaid once the reply went quiet, in the order the reply wrote it.
    pub fn flush(&mut self) -> Vec<String> {
        texts(self.last_pieces())
    }

    pub fn last_pieces(&mut self) -> Vec<Piece> {
        let mut rest = Vec::new();
        for key in &self.order {
            if let Some((text, handed)) = self.texts.get_mut(key) {
                let tail = text[*handed..].trim();
                if !tail.is_empty() {
                    rest.push(Piece {
                        text: tail.to_owned(),
                        goes_on: false,
                        mid_line: mid_line(text, *handed),
                    });
                }
                *handed = text.len();
            }
        }
        rest
    }
}

/// Whether words of the same line come before the first word after `handed`.
fn mid_line(text: &str, handed: usize) -> bool {
    let start = text.len() - text[handed..].trim_start().len();
    let line = text[..start].rsplit('\n').next().unwrap_or_default();
    !line.trim().is_empty()
}

fn texts(pieces: Vec<Piece>) -> Vec<String> {
    pieces.into_iter().map(|piece| piece.text).collect()
}

impl Start {
    /// Where the next piece of `rest` ends, once enough of it is written, and whether that is inside a sentence.
    fn next_end(self, rest: &str) -> Option<(usize, bool)> {
        let sentence = sentence_end(rest);
        let cut = self.cut(rest, sentence);
        cut.map(|end| (end, true))
            .or(sentence.map(|end| (end, false)))
    }

    fn cut(self, rest: &str, sentence: Option<usize>) -> Option<usize> {
        match self {
            Self::Whole => None,
            Self::FirstPart if sentence.is_some_and(|end| end <= SHORT_SENTENCE) => None,
            Self::FirstPart => first_part_end(&rest[..sentence.unwrap_or(rest.len())]),
            Self::Growing { first, said } => {
                // The phone's own voice works less than half as long as its sound lasts, so with every piece it gains
                // the time for at least one more of that length.
                let room = first + said;
                let begun = rest.len() - rest.trim_start().len();
                let length = sentence.unwrap_or(rest.len()).saturating_sub(begun);
                if length <= room {
                    return None;
                }
                let mut cut = None;
                for end in group_ends(&rest[begun..begun + length]) {
                    if cut.is_some() && end > room {
                        break;
                    }
                    cut = Some(begun + end);
                }
                cut
            }
        }
    }

    fn said(&mut self, length: usize) {
        match self {
            Self::Whole => {}
            Self::FirstPart => *self = Self::Whole,
            Self::Growing { first, said } => {
                if *first == 0 {
                    *first = length;
                }
                *said += length;
            }
        }
    }
}

/// Where a piece of this sentence may end: after a comma, semicolon or dash, and before a word that begins a new
/// group of words. Never so that only a word or two are left on one side, and never inside a link, code or emphasis.
fn group_ends(sentence: &str) -> impl Iterator<Item = usize> + '_ {
    let spaces = sentence
        .char_indices()
        .filter(|(_, ch)| ch.is_whitespace())
        .map(|(at, _)| at);
    spaces.filter(move |at| {
        let (before, after) = sentence.split_at(*at);
        if !may_cut(before, after) {
            return false;
        }
        let after = after.trim_start();
        let word = after.split_whitespace().next();
        let comma = before.ends_with([',', ';', '–', '—']);
        let group =
            || word.is_some_and(|word| GROUP_STARTS.contains(&word.to_lowercase().as_str()));
        after.len() >= LAST_PART
            && (comma && before.len() >= FIRST_PART || before.len() >= FIRST_PIECE && group())
    })
}

/// Whether a line may be cut between these two: only where every Markdown mark that began has ended, because a link or
/// code in two halves is no longer known as one, and not at the end of the line.
fn may_cut(before: &str, after: &str) -> bool {
    let ended = |mark: &str| before.matches(mark).count() % 2 == 0;
    let closed =
        |open: char, close: char| before.matches(open).count() == before.matches(close).count();
    let gap = &after[..after.len() - after.trim_start().len()];
    !gap.contains('\n')
        && !before.ends_with(char::is_whitespace)
        && closed('[', ']')
        && closed('(', ')')
        && ["`", "**", "*", "__", "_", "~~"].into_iter().all(ended)
}

/// Where the last sentence that ends at or before `limit` ends; 0 when none does.
fn last_sentence_boundary(text: &str, limit: usize) -> usize {
    let mut boundary = 0;
    while let Some(end) = sentence_end(&text[boundary..]) {
        if boundary + end > limit {
            break;
        }
        boundary += end;
    }
    boundary
}

/// The byte length of the first complete sentence: up to `.`, `!`, `?` or `:` followed by whitespace, or a blank line.
fn sentence_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        match (ch, next) {
            ('.' | '!' | '?' | ':', Some(next)) if next.is_whitespace() => {
                return Some(index + ch.len_utf8())
            }
            ('\n', Some('\n')) => return Some(index + 2),
            _ => {}
        }
    }
    None
}

/// The byte length of the first part of a sentence: up to a comma, semicolon or dash that whitespace follows.
fn first_part_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        if index >= FIRST_PART
            && matches!(ch, ',' | ';' | '–' | '—')
            && next.is_some_and(char::is_whitespace)
        {
            let end = index + ch.len_utf8();
            if may_cut(&text[..end], &text[end..]) {
                return Some(end);
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "replies_tests.rs"]
mod tests;
