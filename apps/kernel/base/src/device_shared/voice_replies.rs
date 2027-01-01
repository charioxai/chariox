// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1248: an agent's reply text while it streams, for reading it aloud as it is written. The provider output
//! fan-out publishes every reply chunk here; with nobody listening, publishing costs one atomic load.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use tokio::sync::broadcast;

use super::voice_spoken::{self as spoken, Fence};

const LISTENER_BUFFER: usize = 1024;

/// Lifecycle signal carried on the live reply stream alongside text chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplySignal {
    #[default]
    Chunk,
    /// A tool call or separate reply step began: speak any finished sentence waiting at the end
    /// of an open text block now instead of waiting for more text or turn end.
    BlockBoundary,
    /// The agent's turn finished normally: speak whatever sentence tail remains now.
    TurnComplete,
    /// The person interrupted or stopped the turn: discard unsaid text and stop speaking it.
    TurnCancelled,
}

/// One piece of an agent's reply. `replaces` carries the whole text of its `merge_key` so far instead of an addition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyText {
    pub prompt_id: Option<String>,
    pub merge_key: Option<String>,
    pub text: String,
    pub replaces: bool,
    pub signal: ReplySignal,
}

impl ReplyText {
    pub fn chunk(merge_key: Option<String>, text: String, replaces: bool) -> Self {
        Self {
            prompt_id: None,
            merge_key,
            text,
            replaces,
            signal: ReplySignal::Chunk,
        }
    }

    pub fn block_boundary() -> Self {
        Self {
            prompt_id: None,
            merge_key: None,
            text: String::new(),
            replaces: false,
            signal: ReplySignal::BlockBoundary,
        }
    }

    pub fn turn_complete() -> Self {
        Self {
            prompt_id: None,
            merge_key: None,
            text: String::new(),
            replaces: false,
            signal: ReplySignal::TurnComplete,
        }
    }

    pub fn turn_cancelled() -> Self {
        Self {
            prompt_id: None,
            merge_key: None,
            text: String::new(),
            replaces: false,
            signal: ReplySignal::TurnCancelled,
        }
    }

    pub fn with_prompt_id(mut self, prompt_id: Option<String>) -> Self {
        self.prompt_id = prompt_id;
        self
    }
}

#[derive(Default)]
pub struct ReplyListeners {
    listeners: Mutex<HashMap<(String, String), broadcast::Sender<ReplyText>>>,
    /// Agents with at least one listener entry; zero lets publishing skip the lock.
    listened: AtomicUsize,
}

impl ReplyListeners {
    pub fn listeners(
        &self,
    ) -> MutexGuard<'_, HashMap<(String, String), broadcast::Sender<ReplyText>>> {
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

    fn send_event(&self, session_id: &str, agent_id: &str, event: ReplyText) {
        if self.listened.load(Ordering::SeqCst) == 0 {
            return;
        }
        let mut listeners = self.listeners();
        let key = (session_id.to_owned(), agent_id.to_owned());
        let Some(sender) = listeners.get(&key) else {
            return;
        };
        if sender.send(event).is_err() {
            // Every listener went away.
            listeners.remove(&key);
            self.listened.store(listeners.len(), Ordering::SeqCst);
        }
    }

    pub fn publish(
        &self,
        session_id: &str,
        agent_id: &str,
        merge_key: Option<&str>,
        bytes: &[u8],
        replaces: bool,
    ) {
        self.publish_for_prompt(session_id, agent_id, None, merge_key, bytes, replaces);
    }

    pub fn publish_for_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
        merge_key: Option<&str>,
        bytes: &[u8],
        replaces: bool,
    ) {
        if self.listened.load(Ordering::SeqCst) == 0 {
            return;
        }
        self.send_event(
            session_id,
            agent_id,
            ReplyText::chunk(
                merge_key.map(str::to_owned),
                String::from_utf8_lossy(bytes).into_owned(),
                replaces,
            )
            .with_prompt_id(prompt_id.map(str::to_owned)),
        );
    }

    /// Announces that a tool or separate reply step began so any finished sentence waiting at the
    /// end of the preceding text block is spoken immediately.
    pub fn publish_block_boundary(&self, session_id: &str, agent_id: &str) {
        self.publish_block_boundary_for_prompt(session_id, agent_id, None);
    }

    pub fn publish_block_boundary_for_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
    ) {
        if self.listened.load(Ordering::SeqCst) == 0 {
            return;
        }
        self.send_event(
            session_id,
            agent_id,
            ReplyText::block_boundary().with_prompt_id(prompt_id.map(str::to_owned)),
        );
    }

    /// Announces normal turn completion so read-aloud flushes the last sentence immediately.
    pub fn publish_turn_complete(&self, session_id: &str, agent_id: &str) {
        self.publish_turn_complete_for_prompt(session_id, agent_id, None);
    }

    pub fn publish_turn_complete_for_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
    ) {
        self.send_event(
            session_id,
            agent_id,
            ReplyText::turn_complete().with_prompt_id(prompt_id.map(str::to_owned)),
        );
    }

    /// Announces turn cancellation/interruption so read-aloud drops unsaid text immediately.
    pub fn publish_turn_cancelled(&self, session_id: &str, agent_id: &str) {
        self.publish_turn_cancelled_for_prompt(session_id, agent_id, None);
    }

    pub fn publish_turn_cancelled_for_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
    ) {
        self.send_event(
            session_id,
            agent_id,
            ReplyText::turn_cancelled().with_prompt_id(prompt_id.map(str::to_owned)),
        );
    }
}

/// Splits a reply into sentences to speak as soon as each is complete. It remembers how far each merge key has been
/// handed out, so a replacement only yields what is new.
#[derive(Default)]
pub struct SentenceSplitter {
    texts: HashMap<Option<String>, Written>,
    order: Vec<Option<String>>,
    /// Nothing was handed out yet, and the first sentence may start with its first part.
    starts_early: bool,
}

/// One text of the reply, and how far it was handed out.
#[derive(Default)]
struct Written {
    text: String,
    handed: usize,
}

impl Written {
    fn at_line_start(&self) -> bool {
        self.handed == 0 || self.text.as_bytes()[self.handed - 1] == b'\n'
    }

    /// Passes over complete code blocks that come next. False while a code block or an incomplete
    /// line-start fence opener (` `` `) is still open, so a quiet pause never breaks fence sync.
    fn pass_code(&mut self) -> bool {
        loop {
            let rest = &self.text[self.handed..];
            let at_line_start = self.at_line_start();
            if let Some((fence, from)) = code_start(rest) {
                match code_end(&rest[from..], fence) {
                    Some(end) => {
                        self.handed += from + end;
                        continue;
                    }
                    None => return false,
                }
            }
            if starts_with_incomplete_fence(rest, at_line_start) {
                return false;
            }
            return true;
        }
    }

    /// What is written up to `end`, counted from where it was handed out.
    fn hand_out(&mut self, end: usize) -> Option<Piece> {
        let after = After::of(&self.text, self.handed);
        let text = self.text[self.handed..self.handed + end].trim().to_owned();
        self.handed += end;
        if text.is_empty() {
            return None;
        }
        Some(Piece { text, after })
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
}

/// The least a voice can start with, so that it does not stop after a word.
const FIRST_PART: usize = 16;
/// A sentence up to this length is said as a whole: its sound is ready soon enough.
const SHORT_SENTENCE: usize = 60;

impl SentenceSplitter {
    /// For an answer somebody waits for: a long first sentence is handed out in two parts.
    pub fn starting_early() -> Self {
        Self {
            starts_early: true,
            ..Self::default()
        }
    }

    /// What this piece completes: sentences, or the first part of a long first sentence.
    pub fn pieces(&mut self, piece: &ReplyText) -> Vec<Piece> {
        match piece.signal {
            ReplySignal::Chunk => {}
            ReplySignal::BlockBoundary => return self.flush_finished_sentences(),
            ReplySignal::TurnComplete | ReplySignal::TurnCancelled => return Vec::new(),
        }
        let mut sentences = Vec::new();
        if let Some(pos) = self.order.iter().position(|key| key == &piece.merge_key) {
            if !piece.text.is_empty() {
                sentences.extend(self.flush_keys_before(pos));
            }
        } else {
            if !piece.text.is_empty() {
                let prev_len = self.order.len();
                sentences.extend(self.flush_keys_before(prev_len));
            }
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
                }
            }
            written.text = piece.text.clone();
        } else {
            written.text.push_str(&piece.text);
        }
        while written.pass_code() {
            let rest = &written.text[written.handed..];
            let scan_limit =
                incomplete_fence_tail_start(rest, written.at_line_start()).unwrap_or(rest.len());
            let scannable = &rest[..scan_limit];
            let sentence = sentence_end(scannable);
            let part = (self.starts_early && sentence.is_none_or(|end| end > SHORT_SENTENCE))
                .then(|| first_part_end(&scannable[..sentence.unwrap_or(scannable.len())]))
                .flatten();
            let Some(end) = part.or(sentence) else {
                break;
            };
            if let Some(piece) = written.hand_out(end) {
                self.starts_early = false;
                sentences.push(piece);
            }
        }
        sentences
    }

    /// Flushes any complete sentence waiting at the end of an open text block (for example right
    /// before a tool starts, where no trailing space or following sentence has arrived yet).
    pub fn flush_finished_sentences(&mut self) -> Vec<Piece> {
        let mut out = Vec::new();
        for key in &self.order {
            let Some(written) = self.texts.get_mut(key) else {
                continue;
            };
            while written.pass_code() {
                let rest = &written.text[written.handed..];
                let scan_limit = incomplete_fence_tail_start(rest, written.at_line_start())
                    .unwrap_or(rest.len());
                let scannable = &rest[..scan_limit];
                if let Some(end) = sentence_end(scannable) {
                    if let Some(piece) = written.hand_out(end) {
                        self.starts_early = false;
                        out.push(piece);
                    }
                    continue;
                }
                if ends_with_finished_sentence(scannable) {
                    if let Some(piece) = written.hand_out(scan_limit) {
                        self.starts_early = false;
                        out.push(piece);
                    }
                }
                break;
            }
        }
        out
    }

    fn flush_keys_before(&mut self, count: usize) -> Vec<Piece> {
        let mut out = Vec::new();
        for key in &self.order[..count] {
            if let Some(written) = self.texts.get_mut(key) {
                out.extend(flush_written(written, &mut self.starts_early));
            }
        }
        out
    }

    /// Finish the current turn immediately and allow the next reply to start early.
    /// After extracting any prose before an open/EOF fence, retires remaining turn buffers so an
    /// unclosed block or closing fence without a trailing newline cannot swallow or skew the next turn.
    pub fn finish_turn(&mut self) -> Vec<Piece> {
        let rest = self.last_pieces();
        self.texts.clear();
        self.order.clear();
        self.starts_early = true;
        rest
    }

    /// Discard the unsaid tail after cancellation or mute without replaying older chunks.
    pub fn clear_unsaid(&mut self) {
        for written in self.texts.values_mut() {
            written.handed = written.text.len();
        }
        self.starts_early = true;
    }

    /// What is left unsaid once the reply paused or ended, in the order the reply wrote it.
    pub fn last_pieces(&mut self) -> Vec<Piece> {
        let mut rest = Vec::new();
        for key in &self.order {
            if let Some(written) = self.texts.get_mut(key) {
                rest.extend(flush_written(written, &mut self.starts_early));
            }
        }
        rest
    }
}

fn flush_written(written: &mut Written, starts_early: &mut bool) -> Vec<Piece> {
    let mut rest = Vec::new();
    while written.pass_code() {
        let tail = &written.text[written.handed..];
        if tail.is_empty() {
            break;
        }
        let at_line_start = written.at_line_start();
        if let Some(code_line_start) = next_code_line_start(tail) {
            if let Some(piece) = written.hand_out(code_line_start) {
                *starts_early = false;
                rest.push(piece);
            }
            continue;
        }
        if let Some(limit) = incomplete_fence_tail_start(tail, at_line_start) {
            if limit > 0 {
                if let Some(piece) = written.hand_out(limit) {
                    *starts_early = false;
                    rest.push(piece);
                }
            }
            break;
        }
        let end = tail.len();
        if let Some(piece) = written.hand_out(end) {
            *starts_early = false;
            rest.push(piece);
        }
        break;
    }
    rest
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

/// True when `rest` begins (after optional whitespace at line start) with 1-2 fence characters
/// (`` ` ``, ``` `` ```, `~`, `~~`) and no newline yet, which may grow into a fenced block opener.
fn starts_with_incomplete_fence(rest: &str, at_line_start: bool) -> bool {
    let begun = rest.trim_start();
    let from = rest.len() - begun.len();
    if (!at_line_start && !rest[..from].contains('\n')) || begun.is_empty() || begun.contains('\n')
    {
        return false;
    }
    let Some(first) = begun.chars().next() else {
        return false;
    };
    if first != '`' && first != '~' {
        return false;
    }
    let count = begun.chars().take_while(|&c| c == first).count();
    count < 3 && begun[count..].is_empty()
}

/// Byte offset right after the newline preceding the first opening fence inside `tail`.
fn next_code_line_start(tail: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(nl) = tail[offset..].find('\n') {
        let next = offset + nl + 1;
        if code_start(&tail[next..]).is_some() {
            return Some(next);
        }
        offset = next;
    }
    None
}

/// If the trailing unterminated line of `text` could become a fenced code opener once more tokens
/// arrive (e.g. `` ` ``, ``` `` ```, or ```` ```python ```` without `\n` yet), returns its start byte.
fn incomplete_fence_tail_start(text: &str, at_line_start: bool) -> Option<usize> {
    let line_start = match text.rfind('\n') {
        Some(idx) => idx + 1,
        None if at_line_start => 0,
        None => return None,
    };
    let tail = text[line_start..].trim_start();
    if tail.is_empty() {
        return None;
    }
    let first = tail.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = tail.chars().take_while(|&c| c == first).count();
    let rest = &tail[count..];
    if (count < 3 && rest.is_empty()) || (count >= 3 && (first != '`' || !rest.contains('`'))) {
        return Some(line_start);
    }
    None
}

/// The byte length of the code block up to and including the newline-terminated line that closes
/// it. Returns `None` while the opening or closing fence line is still incomplete so a quiet pause
/// never locks in a partial fence or consumes an incomplete line.
fn code_end(code: &str, fence: Fence) -> Option<usize> {
    let mut end = 0;
    for (index, line) in code.split_inclusive('\n').enumerate() {
        end += line.len();
        if index > 0
            && line.ends_with('\n')
            && spoken::is_closing_fence(line.trim(), fence.0, fence.1)
        {
            return Some(end);
        }
    }
    None
}

/// Whether a line may be cut between these two: only where every Markdown mark that began has ended, because a link or
/// code in two halves is no longer known as one, and not at the end of the line.
fn may_cut(before: &str, after: &str) -> bool {
    let ended = |mark: &str| before.matches(mark).count().is_multiple_of(2);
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
            Some((fence, from)) => code_end(&rest[from..], fence).map(|end| from + end),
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
            ('.', Some(next)) if next.is_whitespace() && is_line_leading_number(&text[..index]) => {
                // Keep ordered list markers ("1. ") and line-leading ordinals ("25. ") attached to their line.
            }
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

/// True when `text` ends with a full stop, question mark, or exclamation mark (optionally followed
/// by closing quotes, brackets or Markdown emphasis and whitespace), excluding line-leading list
/// numbers like `"1."`. Unfinished clauses and colons stay buffered.
fn ends_with_finished_sentence(text: &str) -> bool {
    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return false;
    }
    let core = trimmed.trim_end_matches(|c: char| {
        matches!(c, '"' | '\'' | '”' | '’' | '»' | ')' | ']' | '*' | '_')
    });
    let Some((punct_idx, ch)) = core.char_indices().next_back() else {
        return false;
    };
    if !matches!(ch, '.' | '!' | '?' | '。' | '！' | '？') {
        return false;
    }
    if ch == '.' && (core[..punct_idx].ends_with('.') || is_line_leading_number(&core[..punct_idx]))
    {
        return false;
    }
    core[..punct_idx].chars().any(char::is_alphanumeric)
}

fn is_line_leading_number(before_dot: &str) -> bool {
    let line = before_dot
        .rsplit('\n')
        .next()
        .unwrap_or(before_dot)
        .trim_start();
    !line.is_empty() && line.len() <= 4 && line.bytes().all(|b| b.is_ascii_digit())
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
