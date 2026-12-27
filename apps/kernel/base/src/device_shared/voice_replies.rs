// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1248: an agent's reply text while it streams, for reading it aloud as it is written. The provider output
//! fan-out publishes every reply chunk here; with nobody listening, publishing costs one atomic load.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use tokio::sync::broadcast;

const LISTENER_BUFFER: usize = 1024;

/// Lifecycle signal carried on the live reply stream alongside text chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplySignal {
    #[default]
    Chunk,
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
    texts: HashMap<Option<String>, (String, usize)>,
    order: Vec<Option<String>>,
    /// Nothing was handed out yet, and the first sentence may start with its first part.
    starts_early: bool,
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

    /// The sentences this piece completes.
    pub fn push(&mut self, piece: &ReplyText) -> Vec<String> {
        if piece.signal != ReplySignal::Chunk {
            return Vec::new();
        }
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
        loop {
            let at_line_start = *handed == 0 || text.as_bytes()[*handed - 1] == b'\n';
            let rest = &text[*handed..];
            if rest.is_empty() {
                break;
            }
            if let Some((fence_start, fence_char, fence_len)) =
                find_opening_fence(rest, at_line_start)
            {
                let before = &rest[..fence_start];
                if !before.trim().is_empty() {
                    let sentence = sentence_end(before);
                    let part = (self.starts_early
                        && sentence.is_none_or(|end| end > SHORT_SENTENCE))
                    .then(|| first_part_end(&before[..sentence.unwrap_or(before.len())]))
                    .flatten();
                    let end = part.or(sentence).unwrap_or(fence_start);
                    let chunk = before[..end].trim();
                    if !chunk.is_empty() {
                        self.starts_early = false;
                        sentences.push(chunk.to_owned());
                    }
                    *handed += end;
                    continue;
                }
                // Advance past leading whitespace to the opening fence, then skip the entire block
                // once its closing fence line completes (or wait for more chunks while still open).
                let after_ws = &rest[fence_start..];
                if let Some(closed_len) =
                    find_closing_fence_end(after_ws, fence_char, fence_len, false)
                {
                    *handed += fence_start + closed_len;
                    continue;
                }
                break;
            }
            let scan_limit = incomplete_fence_tail_start(rest, at_line_start).unwrap_or(rest.len());
            let scannable = &rest[..scan_limit];
            let sentence = sentence_end(scannable);
            let part = (self.starts_early && sentence.is_none_or(|end| end > SHORT_SENTENCE))
                .then(|| first_part_end(&scannable[..sentence.unwrap_or(scannable.len())]))
                .flatten();
            let Some(end) = part.or(sentence) else {
                break;
            };
            let sentence = scannable[..end].trim();
            if !sentence.is_empty() {
                self.starts_early = false;
                sentences.push(sentence.to_owned());
            }
            *handed += end;
        }
        sentences
    }

    /// Flushes any unsaid tail when a turn completes normally and re-arms early start for the next reply.
    pub fn finish_turn(&mut self) -> Vec<String> {
        let rest = self.flush();
        self.starts_early = true;
        rest
    }

    /// Drops any unsaid tail when a turn is cancelled/interrupted so it is never spoken later.
    pub fn clear_unsaid(&mut self) {
        for (text, handed) in self.texts.values_mut() {
            *handed = text.len();
        }
        self.starts_early = true;
    }

    /// What is left unsaid once the reply went quiet, in the order the reply wrote it.
    pub fn flush(&mut self) -> Vec<String> {
        let mut rest = Vec::new();
        for key in &self.order {
            if let Some((text, handed)) = self.texts.get_mut(key) {
                loop {
                    let at_line_start = *handed == 0 || text.as_bytes()[*handed - 1] == b'\n';
                    let tail = &text[*handed..];
                    if tail.is_empty() {
                        break;
                    }
                    if let Some((fence_start, fence_char, fence_len)) =
                        find_opening_fence(tail, at_line_start)
                    {
                        let before = tail[..fence_start].trim();
                        if !before.is_empty() {
                            rest.push(before.to_owned());
                        }
                        let after_ws = &tail[fence_start..];
                        if let Some(closed_len) =
                            find_closing_fence_end(after_ws, fence_char, fence_len, true)
                        {
                            *handed += fence_start + closed_len;
                            continue;
                        }
                        // Unclosed code fence at EOF: drop it instead of reading raw code aloud.
                        *handed = text.len();
                        break;
                    }
                    let trimmed = tail.trim();
                    if !trimmed.is_empty() {
                        rest.push(trimmed.to_owned());
                    }
                    *handed = text.len();
                    break;
                }
            }
        }
        rest
    }
}

/// Where the last sentence (or closed code fence) that ends at or before `limit` ends; 0 when none does.
fn last_sentence_boundary(text: &str, limit: usize) -> usize {
    let mut boundary = 0;
    loop {
        let at_line_start = boundary == 0 || text.as_bytes()[boundary - 1] == b'\n';
        let rest = &text[boundary..];
        if let Some((fence_start, fence_char, fence_len)) = find_opening_fence(rest, at_line_start)
        {
            if boundary + fence_start <= limit {
                if let Some(end) = sentence_end(&rest[..fence_start]) {
                    if boundary + end <= limit {
                        boundary += end;
                        continue;
                    }
                    break;
                }
                let after_ws = &rest[fence_start..];
                if let Some(closed_len) =
                    find_closing_fence_end(after_ws, fence_char, fence_len, false)
                {
                    if boundary + fence_start + closed_len <= limit {
                        boundary += fence_start + closed_len;
                        continue;
                    }
                }
                break;
            }
        }
        let Some(end) = sentence_end(rest) else {
            break;
        };
        if boundary + end > limit {
            break;
        }
        boundary += end;
    }
    boundary
}

/// Finds the byte offset and `(fence_char, fence_len)` of the first complete opening Markdown fence
/// line (` ``` ` or `~~~`) inside `text`. Only matches lines that have already received a newline
/// (or complete fence info) so streaming tokens cannot misclassify an inline backtick run.
fn find_opening_fence(text: &str, at_line_start: bool) -> Option<(usize, char, usize)> {
    let mut offset = 0;
    if !at_line_start {
        offset = text.find('\n').map(|idx| idx + 1)?;
    }
    while offset < text.len() {
        let line_end = text[offset..]
            .find('\n')
            .map_or(text.len(), |idx| offset + idx);
        let line = &text[offset..line_end];
        let has_newline = line_end < text.len();
        if let Some((ch, len)) = parse_opening_fence_line(line) {
            if has_newline {
                return Some((offset, ch, len));
            }
        }
        if !has_newline {
            break;
        }
        offset = line_end + 1;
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

fn parse_opening_fence_line(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        let rest = &trimmed[count..];
        if first == '`' && rest.contains('`') {
            return None;
        }
        Some((first, count))
    } else {
        None
    }
}

/// Given `text` starting at an opening fence line, returns the byte length through the matching
/// closing fence line (including its trailing `\n` if present). When `allow_eof` is false, a
/// closing fence at the very end without `\n` waits for the newline so a longer fence is not split.
fn find_closing_fence_end(
    text: &str,
    fence_char: char,
    fence_len: usize,
    allow_eof: bool,
) -> Option<usize> {
    let mut offset = text.find('\n').map(|idx| idx + 1)?;
    while offset < text.len() {
        let line_end = text[offset..]
            .find('\n')
            .map_or(text.len(), |idx| offset + idx);
        let has_newline = line_end < text.len();
        let trimmed = text[offset..line_end].trim();
        let count = trimmed.chars().take_while(|&c| c == fence_char).count();
        if count >= fence_len && trimmed[count..].trim().is_empty() && (has_newline || allow_eof) {
            return Some(if has_newline { line_end + 1 } else { line_end });
        }
        if !has_newline {
            break;
        }
        offset = line_end + 1;
    }
    None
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
            return Some(index + ch.len_utf8());
        }
    }
    None
}
