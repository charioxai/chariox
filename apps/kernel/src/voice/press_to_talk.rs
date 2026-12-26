//! Row 1409: a double press of the power key makes a phone listen, also while it is locked. The machine records the
//! sound itself, so that listening does not wait for the page. The sound stays in memory: it is never written to a
//! file, and it is gone when listening ends.
use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::calls::caller_voice::{CallerVoiceCheck, VoiceMatch};
use crate::calls::CallTranscriber;
use crate::dictation::streaming::{
    pcm16_rms_dbfs, BargeInDetector, BargeInEvent, CALL_MIN_UTTERANCE_SPEECH_FRAMES,
    FOREGROUND_LEAD_FRAMES, FOREGROUND_RESUME_FRAMES, FOREGROUND_TAIL_FRAMES, VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::local::{LockTalk, LockTalkState};
use crate::runtime::bounded_process::AsyncChildOwner as _;

/// A press in a pocket: nobody speaks, and the microphone goes off again.
pub(crate) const NOBODY_SPEAKS: Duration = Duration::from_secs(6);
/// The longest recording, also in a loud place where the end of the sentence cannot be heard.
pub(crate) const LONGEST: Duration = Duration::from_secs(30);
/// If no sound piece arrives within this time, the microphone is tried once more automatically.
pub(crate) const FIRST_PIECE_WAIT: Duration = Duration::from_secs(1);
/// If a live microphone stops delivering pieces for this long, what was heard so far is kept.
pub(crate) const PIECE_STALL_WAIT: Duration = Duration::from_secs(1);
const SECOND_OF_SOUND: usize = 16_000 * 2;
/// Sound before the detector's onset that still belongs to the sentence.
const PRE_ROLL: usize = SECOND_OF_SOUND * 2 / 5;
/// The pause that ends what a person says, in frames of 20 ms. Measured on 600 open recordings of freely spoken
/// requests that these numbers were not chosen on: they cut off 39 people, and none of the 164 who said less than 3 s.
/// 600 ms for everybody cut off 118.
const PAUSE: usize = 60;
/// The pause while spelling a name (e.g. "Riikka, R I I" or "double K"), in frames of 20 ms.
const PAUSE_WHILE_SPELLING: usize = 100;
/// The same for a short request that reads as a finished sentence.
const PAUSE_AFTER_SHORT_SENTENCE: usize = 25;
const SHORT: usize = SECOND_OF_SOUND * 3;
/// Where working out the words is slow, as on a phone, it starts at a breath of this many frames. Such a machine works on
/// one piece of sound at a time and cannot drop it, so the same sound is not worked on again and again.
const BREATH: usize = 12;
/// After a breath, the words of a piece this long stay, and only what follows is worked out.
const KEPT: usize = SECOND_OF_SOUND * 2;
/// Without a breath, a piece this long is cut at its quietest place, and its words stay as well. On a phone that shows
/// new words within 9 s. Each cut costs words: on 64 open recordings of about 10 s, 2.3 of 100 were wrong with 5 s and
/// 4.6 with 3.5 s, whose words were there 1 s sooner. Neither 4, 4.5 nor 5.5 s had fewer wrong words there.
const NO_BREATH: usize = SECOND_OF_SOUND * 5;
/// The quietest place is looked for in this many frames at the end of the piece, and is itself this many long.
const LOOK_BACK: usize = 60;
const QUIET: usize = 5;
/// Silence added where a piece was cut without a breath, on both sides of the cut. The recogniser loses words, or the
/// whole piece, when speech begins or ends abruptly. On 48 open recordings of about 10 s, cut after 3.5 s, 16.4 of 100
/// words were wrong without it and 6.6 with it; 3.0 when a piece without words is also worked out again.
const AT_A_CUT: usize = VAD_FRAME_BYTES * 8;
/// The most sound that is worked out again because it came back without words. In a loud place there may be none.
const MOST_AGAIN: usize = NO_BREATH * 2;
/// Silence that belongs to the piece after the breath as well, for a soft first sound.
const SOFT_START: usize = VAD_FRAME_BYTES * 6;
/// The first speech that says whose voice it is; what is said later is not compared. On 800 questions of 10 s by 40 people
/// in open recordings, half of them hesitating and half with noise, other people passed as the owner in 266 of 31,200
/// tries instead of 359 with the first 10 s. The owner was refused 6 times instead of once, each time hesitating in noise.
/// The check is over sooner, too: on a phone it takes more than half as long as the sound.
const WHOSE: usize = SECOND_OF_SOUND * 5;
/// A pause counts as speech for this many frames only: the check leaves out the rest of it, so who thinks for a moment
/// is still judged on five seconds of voice.
const SHORT_GAP: usize = 10;
/// One bar of the level sign, short enough that it answers a voice within 100 ms.
const BAR: usize = VAD_FRAME_BYTES * 3;
/// As many bars as the level sign of dictation has.
const BARS: usize = 36;

/// PipeWire's recorder, writing raw sound to its output. The process ends when this is dropped.
pub(crate) struct Recorder {
    sound: tokio::process::ChildStdout,
    _process: tokio::process::Child,
}

impl AsyncRead for Recorder {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.sound).poll_read(context, buffer)
    }
}

pub(crate) fn record(recorder: &Path, runtime_dir: &Path) -> std::io::Result<Recorder> {
    record_with_target(recorder, runtime_dir, None)
}

/// Records strictly from one named PipeWire `Audio/Source` (`--target <node_name>` with
/// `node.dont-reconnect=true`) so PipeWire never silently falls back to another microphone
/// when the chosen source disappears.
pub(crate) fn record_pinned(
    recorder: &Path,
    runtime_dir: &Path,
    target_node_name: &str,
) -> std::io::Result<Recorder> {
    record_with_target(recorder, runtime_dir, Some(target_node_name))
}

fn record_with_target(
    recorder: &Path,
    runtime_dir: &Path,
    target_node_name: Option<&str>,
) -> std::io::Result<Recorder> {
    let mut command = crate::process_spawn::async_command(recorder);
    command.args([
        "--raw",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "s16",
        "--latency",
        "20ms",
    ]);
    if let Some(target) = target_node_name {
        command.args(["--target", target, "-P", "node.dont-reconnect=true"]);
    }
    let mut process = command
        .arg("-")
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let sound = process
        .stdout
        .take()
        .ok_or(std::io::ErrorKind::BrokenPipe)?;
    Ok(Recorder {
        sound,
        _process: process,
    })
}

/// Work on the sound heard so far; dropping it stops the work.
struct Early<T> {
    work: JoinHandle<Result<T, DaemonError>>,
}

impl<T: Send + 'static> Early<T> {
    fn start(work: impl Future<Output = Result<T, DaemonError>> + Send + 'static) -> Self {
        Self {
            work: tokio::spawn(work),
        }
    }

    async fn result(&mut self) -> Result<T, DaemonError> {
        (&mut self.work)
            .await
            .unwrap_or_else(|error| Err(super::refuse("voice_stopped", &error.to_string(), true)))
    }

    fn is_over(&self) -> bool {
        self.work.is_finished()
    }
}

impl<T> Drop for Early<T> {
    fn drop(&mut self) {
        self.work.abort();
    }
}

fn decode_words(transcriber: &Arc<dyn CallTranscriber>, sound: Vec<u8>) -> Early<String> {
    let transcriber = Arc::clone(transcriber);
    Early::start(async move {
        let words = transcriber.transcribe_16khz_pcm(&sound).await?;
        Ok(words.trim().to_owned())
    })
}

/// A piece of what was heard, with silence where it begins or ends at a cut.
fn piece_of(heard: &[u8], from: usize, to: usize, cuts: &[usize]) -> Vec<u8> {
    let silence = |at: usize| vec![0; if cuts.contains(&at) { AT_A_CUT } else { 0 }];
    [silence(from), heard[from..to].to_vec(), silence(to)].concat()
}

/// Computes the byte range `[start, end)` containing the foreground speaker when `trim_threshold`
/// is active (leaving quiet / 1 m speakers completely untouched when `None`). Cuts both leading
/// pre-owner background chatter and trailing chatter captured during the end-of-sentence pause.
fn foreground_bounds(pcm: &[u8], trim_threshold: Option<f32>) -> (usize, usize) {
    let Some(threshold) = trim_threshold else {
        return (0, pcm.len());
    };
    let (frames, _) = pcm.as_chunks::<VAD_FRAME_BYTES>();
    if frames.len() < FOREGROUND_RESUME_FRAMES {
        return (0, pcm.len());
    }
    let mut first = None;
    let mut run = 0usize;
    for (idx, frame) in frames.iter().enumerate() {
        if pcm16_rms_dbfs(frame) >= threshold {
            run += 1;
            if run >= FOREGROUND_RESUME_FRAMES {
                first = Some(idx + 1 - FOREGROUND_RESUME_FRAMES);
                break;
            }
        } else {
            run = 0;
        }
    }
    let Some(first_fg) = first else {
        return (0, pcm.len());
    };
    let mut last = first_fg;
    run = 0;
    for (idx, frame) in frames.iter().enumerate().rev() {
        if pcm16_rms_dbfs(frame) >= threshold {
            run += 1;
            if run >= FOREGROUND_RESUME_FRAMES {
                last = idx + FOREGROUND_RESUME_FRAMES - 1;
                break;
            }
        } else {
            run = 0;
        }
    }
    let start = first_fg.saturating_sub(FOREGROUND_LEAD_FRAMES) * VAD_FRAME_BYTES;
    let end = ((last + 1 + FOREGROUND_TAIL_FRAMES) * VAD_FRAME_BYTES).min(pcm.len());
    if end <= start {
        (0, pcm.len())
    } else {
        (start, end)
    }
}

/// True when `pcm` contains at least one 20 ms frame above `base_continue_dbfs`, distinguishing
/// real background talkers from quiet room silence so quiet-room turns never trigger extra decodes.
fn has_background_energy(pcm: &[u8], base_continue_dbfs: f32) -> bool {
    pcm.as_chunks::<VAD_FRAME_BYTES>()
        .0
        .iter()
        .any(|frame| pcm16_rms_dbfs(frame) >= base_continue_dbfs)
}

/// Like [`piece_of`], trimming leading pre-owner chatter (when starting from 0) and trailing
/// background chatter once a louder foreground speaker has established `trim_threshold`.
fn foreground_piece_of(
    heard: &[u8],
    from: usize,
    to: usize,
    cuts: &[usize],
    trim_threshold: Option<f32>,
) -> Vec<u8> {
    let (fg_start, fg_end) = foreground_bounds(&heard[..to], trim_threshold);
    let effective_from = if from == 0 {
        fg_start.min(to)
    } else {
        from.min(to)
    };
    let effective_to = fg_end.max(effective_from).min(to);
    piece_of(heard, effective_from, effective_to, cuts)
}

fn joined(kept: &str, following: &str) -> String {
    [kept, following]
        .into_iter()
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where a piece without a breath is cut: between two words, if there is a place between them.
fn quietest(sound: &[u8]) -> usize {
    let (frames, _) = sound.as_chunks::<VAD_FRAME_BYTES>();
    let from = frames.len().saturating_sub(LOOK_BACK);
    let loudness: Vec<f64> = frames[from..]
        .iter()
        .map(|frame| {
            let (samples, _) = frame.as_chunks::<2>();
            samples
                .iter()
                .map(|sample| f64::from(i16::from_le_bytes(*sample)).powi(2))
                .sum()
        })
        .collect();
    let quiet = loudness
        .windows(QUIET)
        .map(|frames| frames.iter().sum::<f64>())
        .enumerate()
        .min_by(|(_, one), (_, other)| one.total_cmp(other))
        .map_or(loudness.len(), |(at, _)| at + QUIET / 2);
    (from + quiet) * VAD_FRAME_BYTES
}

/// Whose voice it is, and when that was known.
fn compare_voice(
    owner: &Arc<dyn CallerVoiceCheck>,
    heard: &[u8],
) -> Early<(VoiceMatch, Option<Instant>)> {
    let (owner, sound) = (Arc::clone(owner), heard.to_vec());
    Early::start(async move {
        let voice = owner.compare(sound).await?;
        Ok((voice, Some(Instant::now())))
    })
}

/// PipeWire's player, taking raw sound. It falls silent when this is dropped.
pub(crate) struct Speaker {
    sound: tokio::process::ChildStdin,
    process: tokio::process::Child,
    bytes_a_second: u32,
    /// When everything it was given so far is heard, if it plays without a break.
    heard_by: Instant,
}

/// A player that is this much late has stopped playing: its sound device is gone, or it hangs.
const PLAYER_LATE: Duration = Duration::from_secs(5);

impl Speaker {
    pub(crate) fn start(player: &Path, runtime_dir: &Path, rate: u32) -> std::io::Result<Self> {
        let mut process = crate::process_spawn::async_command(player)
            .args(["--raw", "--rate", &rate.to_string(), "--channels", "1"])
            .args(["--format", "s16", "--latency", "40ms", "-"])
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let sound = process.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
        Ok(Self {
            sound,
            process,
            bytes_a_second: rate * 2,
            heard_by: Instant::now(),
        })
    }

    pub(crate) async fn say(&mut self, sound: &[u8]) -> std::io::Result<()> {
        let lasts = sound.len() as f64 / f64::from(self.bytes_a_second.max(1));
        self.heard_by = self.heard_by.max(Instant::now()) + Duration::from_secs_f64(lasts);
        let give = async {
            self.sound.write_all(sound).await?;
            self.sound.flush().await
        };
        tokio::time::timeout_at(self.heard_by + PLAYER_LATE, give)
            .await
            .map_err(|_| std::io::ErrorKind::TimedOut)?
    }

    /// Waits until everything was heard, but not for a player that hangs: that one is ended.
    pub(crate) async fn finish(mut self) {
        drop(self.sound);
        // A failure: the answer is still on the screen.
        let _ =
            tokio::time::timeout_at(self.heard_by + PLAYER_LATE, self.process.supervised_wait())
                .await;
    }
}

/// Fewer than three words can be the start of something longer: "Well."
fn is_sentence(words: &str) -> bool {
    words.ends_with(['.', '!', '?']) && words.split_whitespace().count() >= 3
}

fn trim_word(token: &str) -> &str {
    token.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '-')
}

fn is_single_letter(word: &str) -> bool {
    let mut chars = word.chars();
    matches!((chars.next(), chars.next()), (Some(ch), None) if ch.is_alphabetic())
}

fn is_ambiguous_prose_letter(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    chars.next().is_none() && matches!(ch.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

fn is_multiplier(word: &str) -> bool {
    word.eq_ignore_ascii_case("double")
        || word.eq_ignore_ascii_case("doble")
        || word.eq_ignore_ascii_case("triple")
}

fn is_spelling_intro(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "spelled"
            | "spelt"
            | "spelling"
            | "deletreado"
            | "deletreada"
            | "letter"
            | "letters"
            | "letra"
            | "letras"
    )
}

fn is_unambiguous_spoken_letter(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "ay" | "aye"
            | "bee"
            | "cee"
            | "dee"
            | "ee"
            | "ef"
            | "eff"
            | "gee"
            | "aitch"
            | "jay"
            | "kay"
            | "ell"
            | "em"
            | "en"
            | "pee"
            | "cue"
            | "ess"
            | "tee"
            | "vee"
            | "ex"
            | "zee"
            | "zed"
            | "eme"
            | "ene"
            | "efe"
            | "ele"
            | "equis"
            | "jota"
            | "uve"
            | "zeta"
    )
}

fn is_homophone_spoken_letter(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "eye" | "key" | "pea" | "queue" | "sea" | "see" | "tea" | "are" | "you" | "why"
    )
}

fn is_non_letter_pronoun(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "it" | "that"
            | "this"
            | "them"
            | "him"
            | "her"
            | "you"
            | "me"
            | "us"
            | "what"
            | "here"
            | "eso"
            | "esto"
            | "lo"
            | "la"
    )
}

fn is_hyphenated_letters(word: &str) -> bool {
    if !word.contains('-') {
        return false;
    }
    let parts: Vec<&str> = word.split('-').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return false;
    }
    let single_count = parts
        .iter()
        .filter(|part| part.chars().count() == 1)
        .count();
    let valid_parts = parts.iter().all(|part| {
        let len = part.chars().count();
        part.chars().all(char::is_alphabetic)
            && (len == 1
                || len == 2
                || (len == 3 && single_count >= 2 && part.chars().all(char::is_uppercase)))
    });
    valid_parts && single_count >= 1
}

fn is_uppercase_letter_pair(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(a), Some(b), None) if a.is_uppercase() && b.is_uppercase()
    )
}

fn is_hesitation_or_m_sound(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(lower.as_str(), "um" | "uh" | "uhm" | "mm" | "hmm" | "eh")
}

fn is_spell_verb(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "spell" | "spelled" | "spelt" | "spelling" | "deletreado" | "deletreada"
    )
}

fn is_article_or_determiner(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "a" | "an" | "the" | "un" | "una" | "el" | "la" | "my" | "this" | "that" | "your" | "mi"
    )
}

/// True when the last words look like a person spelling a name aloud (a single letter,
/// a name followed by letters, "double K", hyphenated letters, or "M as in Mike"), so
/// listening waits [`PAUSE_WHILE_SPELLING`] (2.0 s) before closing.
pub(crate) fn looks_like_spelling(words: &str) -> bool {
    let raw: Vec<&str> = words.split_whitespace().collect();
    let trimmed: Vec<&str> = raw.iter().map(|tok| trim_word(tok)).collect();
    let Some((&last_raw, prev_raws)) = raw.split_last() else {
        return false;
    };
    let last = trim_word(last_raw);
    if last.is_empty() {
        return false;
    }
    let prev = trimmed.len().checked_sub(2).map(|i| trimmed[i]);
    let prev_raw = prev_raws.last().copied();

    if is_hyphenated_letters(last) {
        return true;
    }
    if is_multiplier(last) {
        return !prev.is_some_and(is_article_or_determiner);
    }
    if prev.is_some_and(is_multiplier) {
        return is_single_letter(last)
            || is_uppercase_letter_pair(last)
            || is_unambiguous_spoken_letter(last)
            || is_homophone_spoken_letter(last);
    }
    let has_prior_spelling_cue = trimmed[..trimmed.len() - 1].iter().any(|w| {
        is_spelling_intro(w)
            || is_multiplier(w)
            || is_hyphenated_letters(w)
            || (is_single_letter(w) && !is_ambiguous_prose_letter(w))
    });
    if is_uppercase_letter_pair(last)
        && prev.is_some_and(|p| {
            (is_single_letter(p) && !is_ambiguous_prose_letter(p))
                || is_hyphenated_letters(p)
                || (has_prior_spelling_cue && is_single_letter(p))
        })
    {
        return true;
    }
    if is_unambiguous_spoken_letter(last)
        && prev.is_some_and(|p| {
            is_single_letter(p) || is_spelling_intro(p) || is_unambiguous_spoken_letter(p)
        })
    {
        return true;
    }
    if is_homophone_spoken_letter(last)
        && prev.is_some_and(|p| {
            (is_single_letter(p) && !is_ambiguous_prose_letter(p))
                || is_spelling_intro(p)
                || (has_prior_spelling_cue
                    && (is_single_letter(p)
                        || is_unambiguous_spoken_letter(p)
                        || is_homophone_spoken_letter(p)))
        })
    {
        return true;
    }
    if is_hesitation_or_m_sound(last) {
        return true;
    }
    if prev.is_some_and(is_spell_verb) && last.chars().count() <= 4 && !is_non_letter_pronoun(last)
    {
        return true;
    }
    if trimmed.len() >= 4
        && trimmed[trimmed.len() - 3].eq_ignore_ascii_case("as")
        && trimmed[trimmed.len() - 2].eq_ignore_ascii_case("in")
        && is_single_letter(trimmed[trimmed.len() - 4])
    {
        return true;
    }
    if trimmed.len() >= 3
        && trimmed[trimmed.len() - 2].eq_ignore_ascii_case("for")
        && is_single_letter(trimmed[trimmed.len() - 3])
    {
        return true;
    }
    if is_single_letter(last) {
        if !is_ambiguous_prose_letter(last) {
            return true;
        }
        let Some(prev_word) = prev else {
            return true;
        };
        let prev_ends_punct =
            prev_raw.is_some_and(|r| r.ends_with([',', ':', ';', '-', '—', '.', '?', '!']));
        let prev_capitalized_name = prev_word.chars().next().is_some_and(char::is_uppercase)
            && !is_article_or_determiner(prev_word)
            && trimmed.len() >= 3;
        if is_single_letter(prev_word)
            || is_hyphenated_letters(prev_word)
            || is_uppercase_letter_pair(prev_word)
            || is_spelling_intro(prev_word)
            || prev_ends_punct
            || prev_capitalized_name
        {
            return true;
        }
        if last.chars().all(char::is_uppercase) && last != "I" {
            return true;
        }
        return false;
    }
    false
}

fn pause_ended(
    has_speech: bool,
    silence: usize,
    voiced_until: usize,
    understood: usize,
    decoding_tail: bool,
    words: &str,
) -> bool {
    if !has_speech || decoding_tail {
        return false;
    }
    if looks_like_spelling(words) {
        return silence >= PAUSE_WHILE_SPELLING;
    }
    if understood > voiced_until
        && voiced_until < SHORT
        && silence >= PAUSE_AFTER_SHORT_SENTENCE
        && is_sentence(words)
    {
        return true;
    }
    silence >= PAUSE
}

fn talk(state: LockTalkState, words: &str) -> LockTalk {
    LockTalk {
        words: words.to_owned(),
        ..LockTalk::new(state)
    }
}

/// The level sign: how loud the last two seconds were.
struct Levels {
    bars: VecDeque<u8>,
    energy: f64,
    bytes: usize,
}

impl Levels {
    fn new() -> Self {
        Self {
            bars: VecDeque::from([0; BARS]),
            energy: 0.0,
            bytes: 0,
        }
    }

    /// Returns whether the sign changed.
    fn feed(&mut self, sound: &[u8]) -> bool {
        let (samples, _) = sound.as_chunks::<2>();
        self.energy += samples
            .iter()
            .map(|sample| (f64::from(i16::from_le_bytes(*sample)) / 32_768.0).powi(2))
            .sum::<f64>();
        self.bytes += sound.len();
        if self.bytes < BAR {
            return false;
        }
        // The scale of the page's own level sign: from -48 dB to -10 dB.
        let decibels = 10.0 * (self.energy / (self.bytes / 2) as f64).log10();
        let level = ((decibels + 48.0) / 38.0).clamp(0.0, 1.0).powf(0.75);
        (self.energy, self.bytes) = (0.0, 0);
        let before = self.shown();
        self.bars.pop_front();
        self.bars.push_back((level * 100.0).round() as u8);
        self.shown() != before
    }

    fn shown(&self) -> Vec<u8> {
        if self.bars.iter().all(|level| *level == 0) {
            return Vec::new();
        }
        self.bars.iter().copied().collect()
    }
}

enum ListenAttempt {
    Done(LockTalk),
    RetryNoAudio,
}

/// Follows one sentence from the microphone and shows it as it is understood. Returns what stays on the screen.
pub(crate) async fn listen<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    listen_with_noise_floor(recorder, transcriber, owner, None, show).await
}

/// Like [`listen`], optionally seeding the detector with a room noise floor measured before wake.
pub(crate) async fn listen_with_noise_floor<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    initial_noise_floor_dbfs: Option<f32>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    match listen_once(
        recorder,
        transcriber,
        owner,
        initial_noise_floor_dbfs,
        &show,
        false,
    )
    .await
    {
        ListenAttempt::Done(result) => result,
        ListenAttempt::RetryNoAudio => talk(LockTalkState::NoMicrophone, ""),
    }
}

/// Follows one sentence from the microphone, retrying once automatically if no sound piece arrives within
/// [`FIRST_PIECE_WAIT`] or the recorder ends immediately without delivering audio.
pub(crate) async fn listen_with_retry<S, F>(
    mut open: F,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    show: impl Fn(LockTalk),
) -> LockTalk
where
    S: AsyncRead + Unpin,
    F: FnMut() -> std::io::Result<S>,
{
    for attempt in 0..2 {
        let retry = attempt == 0;
        let Ok(recorder) = open() else {
            if retry {
                continue;
            }
            return talk(LockTalkState::NoMicrophone, "");
        };
        match listen_once(
            recorder,
            Arc::clone(&transcriber),
            owner.clone(),
            None,
            &show,
            retry,
        )
        .await
        {
            ListenAttempt::Done(result) => return result,
            ListenAttempt::RetryNoAudio => continue,
        }
    }
    talk(LockTalkState::NoMicrophone, "")
}

async fn listen_once<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    initial_noise_floor_dbfs: Option<f32>,
    show: &impl Fn(LockTalk),
    retry_on_no_audio: bool,
) -> ListenAttempt {
    use LockTalkState::*;
    let started = Instant::now();
    let mut recorder = Some(recorder);
    let mut detector = BargeInDetector::for_phone_call()
        .ending_after(PAUSE_WHILE_SPELLING)
        .tracking_foreground_voice();
    if let Some(floor) = initial_noise_floor_dbfs {
        detector = detector.with_initial_noise_floor(floor);
    }
    let mut heard: Vec<u8> = Vec::new();
    let mut chunk = [0u8; VAD_FRAME_BYTES];
    let (mut voiced_until, mut decoded, mut microphone_works) = (0, 0, false);
    let (mut got_piece, mut last_piece_at, mut stream_lost) = (false, started, false);
    // The exact `(start, end)` byte range of `heard` represented by `words` when early decode ran.
    let mut decoded_from = 0usize;
    let mut understood = 0;
    let mut words = String::new();
    let mut decode: Option<Early<String>> = None;
    let slow = transcriber.decodes_slowly();
    // When a PIN and voice check are active and speech may leave the phone, finish the on-phone
    // voice check before sending any audio to a remote speech service.
    let check_voice_first = owner.is_some() && transcriber.leaves_phone();
    // The words that stay, and where the sound begins that they do not stand for. `keep`: those being worked out stay
    // too, and the next piece begins there.
    let (mut kept, mut piece, mut keep) = (String::new(), 0, None);
    // The places that were cut without a breath.
    let mut cuts = Vec::new();
    // `kept` and `piece` before the last piece that was kept, if that had words: for when what follows a cut has none.
    let mut before: Option<(String, usize)> = None;
    // Up to here the sound after a cut came back without words. `tried`: the last
    // piece had none, and the next one, with more sound, is the only other try. A loud place may have no words at all.
    let (mut without_words, mut tried) = (0, false);
    // Somebody spoke in every piece, so one without words is worked out once more, with more sound.
    let nothing_in =
        |words: &str, sound: usize, tried: bool| words.is_empty() && !tried && sound < MOST_AGAIN;
    let after_the_breath = |decoded: usize| (decoded - SOFT_START) & !1;
    let mut silence = 0;
    // Started with each pause, like the words, so that the answer does not wait for it.
    let mut recognise: Option<Early<(VoiceMatch, Option<Instant>)>> = None;
    // `whose`: where the sound ends that says whose voice it is, once so much was spoken.
    let (mut compared, mut spoken, mut whose) = (0, 0, None);
    let (mut first_sound, mut voiced_at) = (None, started);
    let mut levels = Levels::new();
    let listening = |words: &str, levels: &Levels| {
        show(LockTalk {
            levels: levels.shown(),
            ..talk(Listening, words)
        });
    };
    let spoke = loop {
        let Some(microphone) = recorder.as_mut() else {
            break true;
        };
        let speaking = detector.is_speaking();
        let limit = if speaking { LONGEST } else { NOBODY_SPEAKS };
        let piece_deadline = if got_piece {
            last_piece_at + PIECE_STALL_WAIT
        } else {
            started + FIRST_PIECE_WAIT
        };
        let deadline = (started + limit).min(piece_deadline);
        let read = tokio::select! {
            read = microphone.read(&mut chunk) => read.unwrap_or(0),
            result = async { decode.as_mut().expect("checked below").result().await }, if decode.is_some() => {
                decode = None;
                let after_a_cut = cuts.contains(&piece) && before.is_some();
                let again = slow && (keep.is_some() || after_a_cut);
                let result = result.ok();
                let empty = result.as_ref().is_some_and(String::is_empty);
                let result = result.filter(|words| !again || !nothing_in(words, decoded - piece, tried));
                tried = empty;
                if result.is_none() && keep.is_none() && after_a_cut {
                    without_words = decoded;
                }
                if let Some(so_far) = result {
                    understood = decoded;
                    let so_far = joined(&kept, &so_far);
                    if let Some(next) = keep {
                        before = (!empty).then_some((kept, piece));
                        (kept, piece) = (so_far.clone(), next);
                    }
                    if so_far != words {
                        words = so_far;
                        listening(&words, &levels);
                    }
                }
                keep = None;
                let decoding_tail =
                    !check_voice_first && transcriber.early_decode() && decoded < voiced_until;
                if pause_ended(
                    detector.ready_for_early_decode(CALL_MIN_UTTERANCE_SPEECH_FRAMES),
                    silence,
                    voiced_until,
                    understood,
                    decoding_tail,
                    &words,
                ) {
                    recorder = None;
                }
                continue;
            }
            () = tokio::time::sleep_until(deadline) => {
                if piece_deadline <= started + limit {
                    stream_lost = true;
                }
                break speaking;
            }
        };
        if read == 0 {
            stream_lost = true;
            break speaking;
        }
        let first_piece = !got_piece;
        got_piece = true;
        last_piece_at = Instant::now();
        let sound = &chunk[..read];
        microphone_works |= sound.iter().any(|byte| *byte != 0);
        first_sound.get_or_insert_with(|| started.elapsed());
        heard.extend_from_slice(sound);
        if levels.feed(sound) || first_piece {
            listening(&words, &levels);
        }
        for event in detector.feed_pcm_events(sound) {
            // A cough or a knock is no sentence.
            let long_enough = || {
                detector
                    .last_utterance_stats()
                    .is_some_and(|said| said.speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES)
            };
            if event == BargeInEvent::SpeechEnded && long_enough() {
                recorder = None;
            }
        }
        if !detector.is_speaking() {
            if recorder.is_some() && heard.len() > PRE_ROLL {
                heard.drain(..heard.len() - PRE_ROLL);
                (voiced_until, decoded, compared, understood) = (0, 0, 0, 0);
                decoded_from = 0;
                (decode, recognise) = (None, None);
                (spoken, whose) = (0, None);
                cuts.clear();
                (before, without_words, tried) = (None, 0, false);
                (kept, piece, keep, silence) = (String::new(), 0, None, 0);
                if !words.is_empty() {
                    words.clear();
                    listening("", &levels);
                }
            }
            continue;
        }
        if detector.voiced_frame() {
            let at_a_breath = silence >= BREATH && decoded > voiced_until;
            if slow && at_a_breath && decoded - piece >= KEPT {
                let next = after_the_breath(decoded);
                keep = decode.is_some().then_some(next);
                if understood == decoded {
                    (kept, piece) = (words.clone(), next);
                }
            }
            voiced_until = heard.len();
            voiced_at = Instant::now();
        }
        silence = detector.pause_frames();
        if silence <= SHORT_GAP && whose.is_none() {
            spoken += sound.len();
            whose = (spoken >= WHOSE).then_some(heard.len());
        }
        let pause = detector.ready_for_early_decode(CALL_MIN_UTTERANCE_SPEECH_FRAMES);
        let decoding_tail = decode.is_some()
            || (!check_voice_first && transcriber.early_decode() && decoded < voiced_until);
        if pause_ended(
            pause,
            silence,
            voiced_until,
            understood,
            decoding_tail,
            &words,
        ) {
            recorder = None;
            continue;
        }
        let trim_threshold = detector.foreground_trim_threshold_dbfs();
        // A check cannot be stopped, so the next one waits for it.
        let voice_is_due = voiced_until.min(whose.unwrap_or(usize::MAX)) > compared
            && (pause || whose.is_some())
            && recognise.as_ref().is_none_or(Early::is_over);
        if let Some(owner) = owner.as_ref().filter(|_| voice_is_due) {
            compared = heard.len();
            let voice_end = whose.unwrap_or(compared);
            let (fg_start, fg_end) = foreground_bounds(&heard[..voice_end], trim_threshold);
            recognise = Some(compare_voice(owner, &heard[fg_start..fg_end]));
        }
        let paused = pause && voiced_until > decoded && (!slow || silence >= BREATH);
        let in_between = !slow && silence == 0 && heard.len() - decoded >= SECOND_OF_SOUND;
        if !check_voice_first
            && decode.is_none()
            && transcriber.early_decode()
            && (paused || in_between)
        {
            let end = heard.len().min(voiced_until + PAUSE * VAD_FRAME_BYTES);
            decoded = end;
            let (fg_start, _) = foreground_bounds(&heard[..end], trim_threshold);
            decoded_from = if piece == 0 { fg_start } else { piece };
            decode = Some(decode_words(
                &transcriber,
                foreground_piece_of(&heard, piece, end, &cuts, trim_threshold),
            ));
        } else if !check_voice_first
            && slow
            && transcriber.early_decode()
            && decode.is_none()
            && silence == 0
            && heard.len() - piece >= NO_BREATH
        {
            decoded = piece + quietest(&heard[piece..]);
            keep = Some(decoded);
            cuts.push(decoded);
            let sound = foreground_piece_of(&heard, piece, decoded, &cuts, trim_threshold);
            decode = Some(decode_words(&transcriber, sound));
        }
    };
    drop(recorder);
    let end_noticed = voiced_at.elapsed();
    let measured = |words_ready: Option<Duration>, voice_known: Option<Duration>| {
        let ms = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        // Times only: never the words.
        crate::logging::info_with_fields(
            "voice.press_to_talk",
            "the locked phone listened",
            serde_json::json!({
                "first_sound_ms": first_sound.map(ms),
                "end_noticed_ms": spoke.then(|| ms(end_noticed)),
                "words_ready_ms": words_ready.map(ms),
                "voice_known_ms": voice_known.map(ms),
            }),
        );
    };
    if !spoke {
        if !got_piece && retry_on_no_audio {
            return ListenAttempt::RetryNoAudio;
        }
        measured(None, None);
        return ListenAttempt::Done(talk(
            if got_piece && !stream_lost && microphone_works {
                NothingHeard
            } else {
                NoMicrophone
            },
            "",
        ));
    }
    let final_trim = detector
        .foreground_trim_threshold_dbfs()
        .or_else(|| detector.last_foreground_trim_threshold_dbfs());
    let base_continue = detector.base_continue_threshold_dbfs();
    let end = heard.len().min(voiced_until + PAUSE * VAD_FRAME_BYTES);
    let (final_fg_start, final_fg_end) = foreground_bounds(&heard[..end], final_trim);
    let leading_chatter_was_included = final_trim.is_some()
        && final_fg_start > decoded_from
        && final_fg_start < final_fg_end
        && has_background_energy(&heard[decoded_from..final_fg_start], base_continue);
    let trailing_chatter_was_included = final_trim.is_some()
        && decoded > final_fg_end
        && final_fg_end > final_fg_start
        && has_background_energy(&heard[final_fg_end..decoded.min(end)], base_continue);
    if leading_chatter_was_included {
        kept.clear();
        before = None;
        piece = 0;
        cuts.clear();
        without_words = 0;
        tried = false;
    }
    show(talk(Understanding, &words));
    let understand = async {
        let nothing_followed = decode.is_none() && without_words >= voiced_until;
        let needs_final_decode = leading_chatter_was_included
            || trailing_chatter_was_included
            || (!nothing_followed
                && (decoded < voiced_until || (decode.is_none() && understood < voiced_until)));
        if needs_final_decode {
            if let (Some(last), Some(next)) = (decode.as_mut(), keep) {
                if !leading_chatter_was_included {
                    // Failed or without words: everything after the last kept words is worked out again.
                    let last = last.result().await.ok();
                    let empty = last.as_ref().is_some_and(String::is_empty);
                    if let Some(last) =
                        last.filter(|words| !nothing_in(words, decoded - piece, tried))
                    {
                        let words = joined(&kept, &last);
                        before = (!empty).then_some((kept, piece));
                        (kept, piece) = (words, next);
                    }
                    tried = empty;
                }
            }
            decode = Some(decode_words(
                &transcriber,
                foreground_piece_of(&heard, piece, end, &cuts, final_trim),
            ));
        }
        let said = match decode {
            Some(mut last) => last.result().await,
            None if nothing_followed => Ok(String::new()),
            None => return (Ok(words), voiced_at.elapsed()),
        };
        let first_try = nothing_followed || !tried;
        if slow && first_try && cuts.contains(&piece) && said.as_ref().is_ok_and(String::is_empty) {
            let short = |(_, from): &(String, usize)| voiced_until - from <= MOST_AGAIN;
            if let Some((earlier, from)) = before.filter(short) {
                let sound = foreground_piece_of(&heard, from, end, &cuts, final_trim);
                let again = decode_words(&transcriber, sound).result().await;
                // Without an answer, the words that were understood before stay.
                if let Some(again) = again.ok().filter(|words| !words.is_empty()) {
                    return (Ok(joined(&earlier, &again)), voiced_at.elapsed());
                }
            }
        }
        let said = said.map(|last| joined(&kept, &last));
        (said, voiced_at.elapsed())
    };
    let whose = whose.unwrap_or(heard.len());
    let recognise = async {
        let Some(owner) = owner.as_ref() else {
            return Ok((VoiceMatch::Fits, None));
        };
        if !leading_chatter_was_included {
            if let Some(last) = recognise
                .as_mut()
                .filter(|_| compared >= voiced_until.min(whose))
            {
                if let Ok(known) = last.result().await {
                    return Ok(known);
                }
            }
        }
        // Nothing was compared yet, or leading chatter was trimmed out.
        let voice_end = whose.min(final_fg_end);
        let voice_start = final_fg_start.min(voice_end);
        compare_voice(owner, &heard[voice_start..voice_end])
            .result()
            .await
    };
    let ((words, words_ready), voice) = if check_voice_first {
        let (voice, known_at) = match recognise.await {
            Ok(voice) => voice,
            Err(error) => {
                tracing::warn!(%error, "could not verify voice on the locked phone");
                return ListenAttempt::Done(talk(Failed, ""));
            }
        };
        if voice != VoiceMatch::Fits {
            measured(
                None,
                known_at.map(|at| at.saturating_duration_since(voiced_at)),
            );
            return ListenAttempt::Done(talk(AnotherVoice, ""));
        }
        (understand.await, Ok((voice, known_at)))
    } else {
        tokio::join!(understand, recognise)
    };
    let (words, (voice, known_at)) = match (words, voice) {
        (Ok(words), Ok(voice)) => (words, voice),
        (Err(error), _) | (_, Err(error)) => {
            // The failure only: never the words.
            tracing::warn!(%error, "could not understand what was said to the locked phone");
            return ListenAttempt::Done(talk(Failed, ""));
        }
    };
    measured(
        Some(words_ready),
        known_at.map(|at| at.saturating_duration_since(voiced_at)),
    );
    ListenAttempt::Done(if words.is_empty() {
        talk(NothingHeard, "")
    } else if voice != VoiceMatch::Fits {
        talk(AnotherVoice, "")
    } else {
        talk(Heard, &words)
    })
}

/// How long the locked phone waits for the agent's first spoken sentence before announcing that
/// there is no connection when speech recognition already confirmed the phone is offline.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) const OFFLINE_FIRST_SENTENCE_WAIT: Duration = Duration::from_secs(4);

/// Short offline reply spoken on the locked phone when the agent cannot be reached.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) fn offline_spoken_reply(language: &str) -> &'static str {
    match language
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "es" => "Ahora mismo no hay conexión.",
        "fr" => "Pas de connexion pour le moment.",
        "de" => "Gerade keine Verbindung.",
        "it" => "Nessuna connessione al momento.",
        "pt" => "Sem conexão no momento.",
        _ => "No connection right now.",
    }
}

/// What to speak aloud when `ask_spoken` fails locally before a turn starts: only announce no
/// connection when speech recognition already confirmed the phone is offline; otherwise keep the
/// failure accurate and never falsely claim no connection.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) fn ask_error_spoken_line(stt_offline: bool, language: &str) -> Option<&'static str> {
    stt_offline.then(|| offline_spoken_reply(language))
}

/// Stream of agent reply pieces consumed by the locked-phone speaker.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) trait SpokenSentenceFeed {
    fn next_sentence(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Option<crate::voice::replies::Piece>> + Send + '_>>;
}

/// Forwards prepared sentences to `on_sentence`.
///
/// - When `offline_fallback` is `Some((first_wait, phrase))` (the turn is known to be offline),
///   waits at most `first_wait` for the first non-empty sentence and emits `phrase` once if none
///   arrives or the feed ends empty, so the person hears a short spoken result instead of silence.
/// - When `offline_fallback` is `None` (online turn), waits for the turn to answer or settle as
///   before without imposing a 30 s cutoff or falsely announcing no connection.
#[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
pub(crate) async fn collect_spoken_answer<F: SpokenSentenceFeed>(
    feed: &mut F,
    offline_fallback: Option<(Duration, &str)>,
    max_chars: usize,
    mut on_sentence: impl FnMut(String, &str),
) -> (String, bool) {
    let first = match offline_fallback {
        Some((first_sentence_wait, _)) => {
            let deadline = Instant::now() + first_sentence_wait;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break None;
                }
                match tokio::time::timeout(remaining, feed.next_sentence()).await {
                    Ok(Some(piece)) => {
                        let spoken = piece.words(max_chars);
                        if !spoken.is_empty() {
                            break Some(spoken);
                        }
                    }
                    Ok(None) | Err(_) => break None,
                }
            }
        }
        None => loop {
            match feed.next_sentence().await {
                Some(piece) => {
                    let spoken = piece.words(max_chars);
                    if !spoken.is_empty() {
                        break Some(spoken);
                    }
                }
                None => break None,
            }
        },
    };
    let Some(first) = first else {
        if let Some((_, phrase)) = offline_fallback {
            let spoken = phrase.to_owned();
            on_sentence(spoken.clone(), &spoken);
            return (spoken, true);
        }
        return (String::new(), false);
    };
    let mut answer = first.clone();
    on_sentence(first, &answer);
    while let Some(piece) = feed.next_sentence().await {
        let spoken = piece.words(max_chars);
        if spoken.is_empty() {
            continue;
        }
        if answer.chars().count() < max_chars {
            answer = format!("{answer} {spoken}").trim_start().to_owned();
        }
        on_sentence(spoken, &answer);
    }
    (answer, false)
}

#[cfg(test)]
#[path = "press_to_talk_tests.rs"]
mod tests;
