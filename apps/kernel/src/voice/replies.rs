//! Row 1248: an agent's reply text while it streams, for reading it aloud as it is written. The provider output
//! fan-out publishes every reply chunk here; with nobody listening, publishing costs one atomic load.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use tokio::sync::broadcast;

use super::spoken::{self, Fence};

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
    texts: HashMap<Option<String>, Written>,
    order: Vec<Option<String>>,
    start: Start,
}

/// One text of the reply, and how far it was handed out.
#[derive(Default)]
struct Written {
    text: String,
    handed: usize,
    /// The code block that was still open when the reply went quiet.
    code: Option<Fence>,
    /// Code was left out and nothing was handed out yet.
    only_code: bool,
}

impl Written {
    /// Passes over code blocks that come next. False while one of them is still being written.
    fn pass_code(&mut self, all_written: bool) -> bool {
        loop {
            let rest = &self.text[self.handed..];
            let (fence, from) = match self.code {
                Some(fence) => (fence, 0),
                None => match code_start(rest) {
                    Some(code) => code,
                    None => return true,
                },
            };
            self.only_code |= self.text[..self.handed].trim().is_empty();
            match code_end(&rest[from..], fence, self.code.is_none(), all_written) {
                Some(end) => {
                    self.code = None;
                    self.handed += from + end;
                }
                None if all_written => {
                    self.code = Some(fence);
                    self.handed = self.text.len();
                    return true;
                }
                None => return false,
            }
        }
    }

    /// What is written up to `end`, counted from where it was handed out.
    fn hand_out(&mut self, end: usize, goes_on: bool) -> Option<Piece> {
        let after = After::of(&self.text, self.handed);
        let text = self.text[self.handed..self.handed + end].trim().to_owned();
        self.handed += end;
        if text.is_empty() {
            return None;
        }
        self.only_code = false;
        Some(Piece {
            text,
            goes_on,
            after,
        })
    }
}

/// What the same text of the reply already had before a piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    Nothing,
    /// Whole lines: words or code.
    Lines,
    /// Words of the same line.
    Words,
}

impl After {
    fn of(text: &str, handed: usize) -> Self {
        let start = text.len() - text[handed..].trim_start().len();
        let before = &text[..start];
        let line = before.rsplit('\n').next().unwrap_or_default();
        if !line.trim().is_empty() {
            Self::Words
        } else if before.trim().is_empty() {
            Self::Nothing
        } else {
            Self::Lines
        }
    }
}

/// What is said in one go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    /// The rest of the same sentence follows.
    pub goes_on: bool,
    pub after: After,
}

impl Piece {
    /// Its words without Markdown and code, at most `max_chars`. Empty when it has none to say.
    pub fn words(&self, max_chars: usize) -> String {
        let words = match self.after {
            After::Nothing => spoken::prepare_spoken_text(&self.text, max_chars),
            After::Lines => spoken::prepare_spoken_rest(&self.text, max_chars, false),
            After::Words => spoken::prepare_spoken_rest(&self.text, max_chars, true),
        }
        .text;
        if words.contains(char::is_alphanumeric) {
            words
        } else {
            String::new()
        }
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

    /// What this piece completes: sentences, or the start of one.
    pub fn pieces(&mut self, piece: &ReplyText) -> Vec<Piece> {
        if !self.texts.contains_key(&piece.merge_key) {
            self.order.push(piece.merge_key.clone());
        }
        let written = self.texts.entry(piece.merge_key.clone()).or_default();
        if piece.replaces {
            if !piece.text.starts_with(written.text.as_str()) {
                // A rewrite of what was already spoken: speak from where the new text differs.
                let same = written
                    .text
                    .char_indices()
                    .zip(piece.text.chars())
                    .take_while(|((_, a), b)| a == b)
                    .last()
                    .map(|((index, a), _)| index + a.len_utf8())
                    .unwrap_or(0);
                // Say the changed sentence again from its start.
                let start = last_sentence_boundary(&piece.text, same);
                if start < written.handed {
                    written.handed = start;
                    written.code = None;
                }
            }
            written.text = piece.text.clone();
        } else {
            written.text.push_str(&piece.text);
        }
        let mut sentences = Vec::new();
        while written.pass_code(false) {
            let Some((end, goes_on)) = self.start.next_end(&written.text[written.handed..]) else {
                break;
            };
            if let Some(piece) = written.hand_out(end, goes_on) {
                self.start.said(piece.text.len());
                sentences.push(piece);
            }
        }
        sentences
    }

    /// What is left unsaid once the reply went quiet, in the order the reply wrote it.
    pub fn last_pieces(&mut self) -> Vec<Piece> {
        let mut rest = Vec::new();
        for key in &self.order {
            if let Some(written) = self.texts.get_mut(key) {
                written.pass_code(true);
                let end = written.text.len() - written.handed;
                rest.extend(written.hand_out(end, false));
                if std::mem::take(&mut written.only_code) {
                    rest.push(Piece {
                        text: written.text.trim().to_owned(),
                        goes_on: false,
                        after: After::Nothing,
                    });
                }
            }
        }
        rest
    }
}

/// The code block `rest` begins with, and where it begins.
fn code_start(rest: &str) -> Option<(Fence, usize)> {
    let begun = rest.trim_start();
    let line = begun.lines().next()?;
    Some((
        spoken::opening_fence(line.trim_end())?,
        rest.len() - begun.len(),
    ))
}

/// The byte length of the code block up to and with the line that ends it. Until `all_written`, that line has to be
/// complete, because more could follow in it. The first line opens the block if `code` holds it from its beginning.
fn code_end(code: &str, fence: Fence, from_beginning: bool, all_written: bool) -> Option<usize> {
    let mut end = 0;
    for (index, line) in code.split_inclusive('\n').enumerate() {
        end += line.len();
        if (index > 0 || !from_beginning)
            && spoken::is_closing_fence(line.trim(), fence.0, fence.1)
            && (all_written || line.ends_with('\n'))
        {
            return Some(end);
        }
    }
    None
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
    loop {
        let rest = &text[boundary..];
        let end = match code_start(rest) {
            Some((fence, from)) => {
                code_end(&rest[from..], fence, true, false).map(|end| from + end)
            }
            None => sentence_end(rest),
        };
        match end {
            Some(end) if boundary + end <= limit => boundary += end,
            _ => break,
        }
    }
    boundary
}

/// The byte length of the first complete sentence: up to `.`, `!`, `?` or `:` followed by whitespace, a blank line,
/// or the start of a code block.
fn sentence_end(text: &str) -> Option<usize> {
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        match (ch, next) {
            ('.' | '!' | '?' | ':', Some(next)) if next.is_whitespace() => {
                return Some(index + ch.len_utf8())
            }
            ('\n', Some('\n')) => return Some(index + 2),
            ('\n', _) if code_start(&text[index + 1..]).is_some() => return Some(index + 1),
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
