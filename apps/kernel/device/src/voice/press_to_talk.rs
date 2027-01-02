// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: a double press of the power key makes a phone listen, also while it is locked. The machine records the
//! sound itself, so that listening does not wait for the page. The sound stays in memory: it is never written to a
//! file, and it is gone when listening ends.
use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::calls::caller_voice::{CallerVoiceCheck, VoiceMatch};
use crate::calls::CallTranscriber;
use crate::dictation::streaming::{
    BargeInDetector, BargeInEvent, CALL_MIN_UTTERANCE_SPEECH_FRAMES, VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::local::{LockTalk, LockTalkState};
use crate::runtime::bounded_process::AsyncChildOwner as _;

/// How listening decides when the person finished speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenMode {
    /// Double press of Power: only the person ends it (Power >= 0.3 s, Done tap, unlock/call),
    /// with one removable safety timeout (`DOUBLE_PRESS_LONG_SILENCE`) when no real speech arrives.
    ManualStop,
    /// Hands-free `"Hey phone"`: ends automatically on a real pause (`PAUSE` /
    /// `PAUSE_AFTER_SHORT_SENTENCE`) or manual Power/Done stop, matching `main`.
    AutoEnd,
}

impl ListenMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::ManualStop => "manual_stop",
            Self::AutoEnd => "auto_end",
        }
    }
}

/// Structured reason why listening ended (logged without spoken words).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenEndReason {
    Power,
    Stop,
    Pause,
    LongSilence,
    Limit,
    RecorderGone,
    Unlocked,
    Cancelled,
}

impl ListenEndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Power => "power",
            Self::Stop => "stop",
            Self::Pause => "pause",
            Self::LongSilence => "long_silence",
            Self::Limit => "limit",
            Self::RecorderGone => "recorder_gone",
            Self::Unlocked => "unlocked",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Double press: the one safety timeout — 2 minutes without any real speech. When it fires,
/// words spoken so far are kept and sent; nothing said sends nothing. Set to `None` to remove.
pub const DOUBLE_PRESS_LONG_SILENCE: Option<Duration> = Some(Duration::from_secs(120));
/// Maximum wait for the first audio bytes from a slow-starting microphone before reporting NoMicrophone.
const FIRST_AUDIO_WAIT: Duration = Duration::from_secs(15);
/// A press in a pocket (`AutoEnd`): nobody speaks, and the microphone goes off again.
pub const NOBODY_SPEAKS: Duration = Duration::from_secs(6);
/// The longest `"Hey phone"` (`AutoEnd`) recording, also in a loud place where the end cannot be heard.
pub const LONGEST: Duration = Duration::from_secs(30);
const SECOND_OF_SOUND: usize = 16_000 * 2;
/// Sound before the detector's onset that still belongs to the sentence.
const PRE_ROLL: usize = SECOND_OF_SOUND * 2 / 5;
/// The pause that ends what a person says in `AutoEnd`, in frames of 20 ms. Measured on 600 open
/// recordings of freely spoken requests that these numbers were not chosen on: they cut off 39
/// people, and none of the 164 who said less than 3 s. 600 ms for everybody cut off 118.
const PAUSE: usize = 60;
/// The same for a short request that reads as a finished sentence (`AutoEnd`).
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
/// The most sound that is worked out again because it came back without words (`AutoEnd`).
const MOST_AGAIN: usize = NO_BREATH * 2;
/// Silence that belongs to the piece after the breath as well, for a soft first sound (`AutoEnd`).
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
pub struct Recorder {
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

pub fn record(recorder: &Path, runtime_dir: &Path) -> std::io::Result<Recorder> {
    record_with_target(recorder, runtime_dir, None)
}

/// Records strictly from one named PipeWire `Audio/Source` (`--target <node_name>` with
/// `node.dont-reconnect=true`) so PipeWire never silently falls back to another microphone
/// when the chosen source disappears.
pub fn record_pinned(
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
    let to = to.min(heard.len());
    let from = from.min(to);
    if from >= to {
        return Vec::new();
    }
    let silence = |at: usize| vec![0; if cuts.contains(&at) { AT_A_CUT } else { 0 }];
    [silence(from), heard[from..to].to_vec(), silence(to)].concat()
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
pub struct Speaker {
    sound: tokio::process::ChildStdin,
    process: tokio::process::Child,
    bytes_a_second: u32,
    /// When everything it was given so far is heard, if it plays without a break.
    heard_by: Instant,
}

/// A player that is this much late has stopped playing: its sound device is gone, or it hangs.
const PLAYER_LATE: Duration = Duration::from_secs(5);

impl Speaker {
    pub fn start(player: &Path, runtime_dir: &Path, rate: u32) -> std::io::Result<Self> {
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

    pub async fn say(&mut self, sound: &[u8]) -> std::io::Result<()> {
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
    pub async fn finish(mut self) {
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

/// Follows one sentence from the microphone (`AutoEnd`, matching `main`) and shows it as it is
/// understood. Returns what stays on the screen.
pub async fn listen<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    listen_with_owner_filter(recorder, transcriber, owner, None, show).await
}

/// Same as `listen`, with an optional owner-voice segment filter that drops clearly non-owner
/// (`VoiceMatch::AnotherVoice`) segments before final transcription while never cutting the owner.
pub async fn listen_with_owner_filter<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    listen_with_owner_filter_and_noise_floor(recorder, transcriber, owner, owner_filter, None, show)
        .await
}

/// Same as `listen_with_owner_filter`, optionally seeding the adaptive detector from the live
/// pre-wake room noise floor measured by `"Hey phone"` so post-wake speech starting at byte 0 is
/// detected immediately without startup warmup loss.
pub async fn listen_with_owner_filter_and_noise_floor<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    initial_noise_floor_dbfs: Option<f32>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    listen_with_mode(
        recorder,
        transcriber,
        owner,
        owner_filter,
        initial_noise_floor_dbfs,
        ListenMode::AutoEnd,
        None,
        show,
    )
    .await
}

/// Follows one spoken turn from the microphone with an explicit end policy (`ManualStop` for
/// double press, `AutoEnd` for `"Hey phone"`), logging structured `mode` and `end_reason` without
/// spoken words.
#[allow(clippy::too_many_arguments)]
pub async fn listen_with_mode<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    initial_noise_floor_dbfs: Option<f32>,
    mode: ListenMode,
    external_end_reason: Option<Arc<Mutex<Option<ListenEndReason>>>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    match mode {
        ListenMode::AutoEnd => {
            listen_auto_end(
                recorder,
                transcriber,
                owner,
                owner_filter,
                initial_noise_floor_dbfs,
                external_end_reason,
                show,
            )
            .await
        }
        ListenMode::ManualStop => {
            listen_manual_stop(
                recorder,
                transcriber,
                owner,
                owner_filter,
                external_end_reason,
                show,
            )
            .await
        }
    }
}

/// Half 1 (LISTENING) output of hands-free `"Hey phone"` (`AutoEnd`): owns only the captured PCM,
/// in-flight decode/voice futures, and detector stats; the microphone recorder is already dropped
/// so a manual press can take the microphone immediately while `"Hey phone"` finishes in the FIFO
/// queue (F5, `cal1` 1023255 Line 3).
pub struct CapturedAutoEnd {
    heard: Vec<u8>,
    cuts: Vec<usize>,
    kept: String,
    words: String,
    piece: usize,
    before: Option<(String, usize)>,
    decoded: usize,
    understood: usize,
    without_words: usize,
    voiced_until: usize,
    tried: bool,
    keep: Option<usize>,
    decode: Option<Early<String>>,
    recognise: Option<Early<(VoiceMatch, Option<Instant>)>>,
    compared: usize,
    whose: Option<usize>,
    microphone_works: bool,
    spoke: bool,
    end_reason: ListenEndReason,
    hit_longest: bool,
    started: Instant,
    first_sound: Option<Duration>,
    onset_at: Option<Instant>,
    voiced_at: Instant,
    noise_floor_dbfs: f32,
    floor_min_dbfs: f32,
    floor_max_dbfs: f32,
    onset_threshold_dbfs: f32,
    continue_threshold_dbfs: f32,
    speech_frames: usize,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
}

impl CapturedAutoEnd {
    pub fn shown_words(&self) -> &str {
        &self.words
    }

    pub fn spoke(&self) -> bool {
        self.spoke
    }

    pub fn end_reason(&self) -> ListenEndReason {
        self.end_reason
    }
}

/// Hands-free `"Hey phone"` (`AutoEnd`) Half 1 (LISTENING): drops the microphone recorder before
/// returning `CapturedAutoEnd` (`main`'s exact timing, detector, and early-decode path).
#[allow(clippy::too_many_arguments)]
pub async fn capture_auto_end<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    initial_noise_floor_dbfs: Option<f32>,
    external_end_reason: Option<Arc<Mutex<Option<ListenEndReason>>>>,
    show: impl Fn(LockTalk),
) -> CapturedAutoEnd {
    use LockTalkState::*;
    let started = Instant::now();
    let mut recorder = Some(recorder);
    let mut detector = BargeInDetector::for_phone_mic().ending_after(PAUSE);
    if let Some(floor) = initial_noise_floor_dbfs {
        detector = detector.with_initial_noise_floor(floor);
    }
    let mut heard: Vec<u8> = Vec::new();
    let mut chunk = [0u8; VAD_FRAME_BYTES];
    let (mut voiced_until, mut decoded, mut microphone_works) = (0, 0, false);
    // How much of the sound the words stand for; a failed try leaves the earlier words.
    let mut understood = 0;
    let mut words = String::new();
    let mut decode: Option<Early<String>> = None;
    let slow = transcriber.decodes_slowly();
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
    let (mut first_sound, mut onset_at, mut voiced_at) = (None, None, started);
    let (mut floor_min_dbfs, mut floor_max_dbfs) =
        (detector.noise_floor_dbfs(), detector.noise_floor_dbfs());
    let mut hit_longest = false;
    let mut end_reason = ListenEndReason::Pause;
    let mut levels = Levels::new();
    let listening = |words: &str, levels: &Levels| {
        show(LockTalk {
            levels: levels.shown(),
            ..talk(Listening, words)
        });
    };
    listening("", &levels);
    let spoke = loop {
        let Some(microphone) = recorder.as_mut() else {
            break true;
        };
        let speaking = detector.is_speaking();
        let limit = if speaking { LONGEST } else { NOBODY_SPEAKS };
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
                continue;
            }
            () = tokio::time::sleep_until(started + limit) => {
                hit_longest = speaking;
                end_reason = ListenEndReason::Limit;
                break speaking;
            }
        };
        if read == 0 {
            end_reason = external_end_reason
                .as_ref()
                .and_then(|slot| *slot.lock().unwrap_or_else(|e| e.into_inner()))
                .unwrap_or(ListenEndReason::RecorderGone);
            break speaking;
        }
        let sound = &chunk[..read];
        microphone_works |= sound.iter().any(|byte| *byte != 0);
        first_sound.get_or_insert_with(|| started.elapsed());
        heard.extend_from_slice(sound);
        if levels.feed(sound) {
            listening(&words, &levels);
        }
        for event in detector.feed_pcm_events(sound) {
            if event == BargeInEvent::SpeechOnset {
                onset_at.get_or_insert_with(Instant::now);
            }
            // A cough or a knock is no sentence.
            let long_enough = || {
                detector
                    .last_utterance_stats()
                    .is_some_and(|said| said.speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES)
            };
            if event == BargeInEvent::SpeechEnded && long_enough() {
                end_reason = ListenEndReason::Pause;
                recorder = None;
            }
        }
        let current_floor = detector.noise_floor_dbfs();
        floor_min_dbfs = floor_min_dbfs.min(current_floor);
        floor_max_dbfs = floor_max_dbfs.max(current_floor);
        if !detector.is_speaking() {
            if recorder.is_some() {
                onset_at = None;
            }
            if recorder.is_some() && heard.len() > PRE_ROLL {
                heard.drain(..heard.len() - PRE_ROLL);
                (voiced_until, decoded, compared, understood) = (0, 0, 0, 0);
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
        if understood > voiced_until
            && voiced_until < SHORT
            && detector.pause_frames() >= PAUSE_AFTER_SHORT_SENTENCE
            && is_sentence(&words)
        {
            end_reason = ListenEndReason::Pause;
            recorder = None;
            continue;
        }
        let pause = detector.ready_for_early_decode(CALL_MIN_UTTERANCE_SPEECH_FRAMES);
        // A check cannot be stopped, so the next one waits for it.
        let voice_is_due = voiced_until.min(whose.unwrap_or(usize::MAX)) > compared
            && (pause || whose.is_some())
            && recognise.as_ref().is_none_or(Early::is_over);
        if let Some(owner) = owner.as_ref().filter(|_| voice_is_due) {
            compared = heard.len();
            recognise = Some(compare_voice(owner, &heard[..whose.unwrap_or(compared)]));
        }
        let paused = pause && voiced_until > decoded && (!slow || silence >= BREATH);
        let in_between = !slow && heard.len() - decoded >= SECOND_OF_SOUND;
        if decode.is_none() && transcriber.early_decode() && (paused || in_between) {
            decoded = heard.len();
            decode = Some(decode_words(
                &transcriber,
                piece_of(&heard, piece, heard.len(), &cuts),
            ));
        } else if slow
            && transcriber.early_decode()
            && decode.is_none()
            && silence == 0
            && heard.len() - piece >= NO_BREATH
        {
            decoded = piece + quietest(&heard[piece..]);
            keep = Some(decoded);
            cuts.push(decoded);
            let sound = piece_of(&heard, piece, decoded, &cuts);
            decode = Some(decode_words(&transcriber, sound));
        }
    };
    drop(recorder);
    let speech_frames = if detector.is_speaking() {
        detector.utterance_speech_frames()
    } else {
        detector
            .last_utterance_stats()
            .map_or(0, |stats| stats.speech_frames)
    };
    CapturedAutoEnd {
        heard,
        cuts,
        kept,
        words,
        piece,
        before,
        decoded,
        understood,
        without_words,
        voiced_until,
        tried,
        keep,
        decode,
        recognise,
        compared,
        whose,
        microphone_works,
        spoke,
        end_reason,
        hit_longest,
        started,
        first_sound,
        onset_at,
        voiced_at,
        noise_floor_dbfs: detector.noise_floor_dbfs(),
        floor_min_dbfs,
        floor_max_dbfs,
        onset_threshold_dbfs: detector.onset_threshold_dbfs(),
        continue_threshold_dbfs: detector.continue_threshold_dbfs(),
        speech_frames,
        transcriber,
        owner,
        owner_filter,
    }
}

/// Hands-free `"Hey phone"` (`AutoEnd`) Half 2 (FINISHING): runs without holding the microphone,
/// bounded by `timeout` so a hung recogniser never blocks the shared FIFO finish worker.
pub async fn finish_auto_end(
    mut cap: CapturedAutoEnd,
    timeout: Duration,
    show: impl Fn(LockTalk),
) -> LockTalk {
    use LockTalkState::*;
    let end_noticed = cap.voiced_at.elapsed();
    let round_tenth = |db: f32| (f64::from(db) * 10.0).round() / 10.0;
    let measured = |words_ready: Option<Duration>, voice_known: Option<Duration>| {
        let ms = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        // Times and detector numbers only: never the words.
        crate::logging::info_with_fields(
            "voice.press_to_talk",
            "the locked phone listened",
            serde_json::json!({
                "mode": ListenMode::AutoEnd.as_str(),
                "end_reason": cap.end_reason.as_str(),
                "first_sound_ms": cap.first_sound.map(ms),
                "onset_ms": cap.onset_at.map(|at| ms(at.saturating_duration_since(cap.started))),
                "end_noticed_ms": cap.spoke.then(|| ms(end_noticed)),
                "words_ready_ms": words_ready.map(ms),
                "voice_known_ms": voice_known.map(ms),
                "noise_floor_dbfs": round_tenth(cap.noise_floor_dbfs),
                "noise_floor_min_dbfs": round_tenth(cap.floor_min_dbfs),
                "noise_floor_max_dbfs": round_tenth(cap.floor_max_dbfs),
                "onset_threshold_dbfs": round_tenth(cap.onset_threshold_dbfs),
                "continue_threshold_dbfs": round_tenth(cap.continue_threshold_dbfs),
                "speech_frames": cap.speech_frames,
                "hit_longest": cap.hit_longest,
            }),
        );
    };
    if !cap.spoke {
        measured(None, None);
        return talk(
            if cap.microphone_works {
                NothingHeard
            } else {
                NoMicrophone
            },
            "",
        );
    }
    show(talk(Understanding, &cap.words));
    let slow = cap.transcriber.decodes_slowly();
    let nothing_in =
        |words: &str, sound: usize, tried: bool| words.is_empty() && !tried && sound < MOST_AGAIN;
    let fallback_words = cap.words.clone();
    let has_owner = cap.owner.is_some();
    let heard = &cap.heard;
    let cuts = &cap.cuts;
    let transcriber = &cap.transcriber;
    let owner_filter = &cap.owner_filter;
    let owner = &cap.owner;
    let voiced_at = cap.voiced_at;
    let voiced_until = cap.voiced_until;
    let decoded = cap.decoded;
    let understood = cap.understood;
    let without_words = cap.without_words;
    let keep = cap.keep;
    let mut kept = cap.kept;
    let mut piece = cap.piece;
    let mut before = cap.before;
    let mut tried = cap.tried;
    let mut decode = cap.decode;
    let words = cap.words;
    let understand = async {
        // When an owner voice print filter is active on the locked phone, drop any segments that
        // are surely not the owner (e.g. a second person speaking at -6 dB). If nothing was
        // dropped, keep the fast early-decoded path unchanged with zero extra transcription
        // latency. If all segments were dropped, return `dropped_all_stranger = true` so the lock
        // panel shows the explicit AnotherVoice sentence instead of closing silently.
        if let Some(filter) = owner_filter.as_deref() {
            let filtered = super::owner_segment_filter::filter_pcm_for_owner(
                heard.clone(),
                Some(filter),
                super::owner_segment_filter::OwnerFilterMode::DropStrangerOnly,
            )
            .await;
            if filtered.segments_dropped > 0 {
                if filtered.pcm.is_empty() {
                    return (Ok(String::new()), voiced_at.elapsed(), true);
                }
                let clean = decode_words(transcriber, filtered.pcm).result().await;
                return (clean, voiced_at.elapsed(), false);
            }
        }
        let nothing_followed = decode.is_none() && without_words >= voiced_until;
        if !nothing_followed
            && (decoded < voiced_until || (decode.is_none() && understood < voiced_until))
        {
            if let (Some(last), Some(next)) = (decode.as_mut(), keep) {
                // Failed or without words: everything after the last kept words is worked out again.
                let last = last.result().await.ok();
                let empty = last.as_ref().is_some_and(String::is_empty);
                if let Some(last) = last.filter(|words| !nothing_in(words, decoded - piece, tried))
                {
                    let words = joined(&kept, &last);
                    before = (!empty).then_some((kept, piece));
                    (kept, piece) = (words, next);
                }
                tried = empty;
            }
            decode = Some(decode_words(
                transcriber,
                piece_of(heard, piece, heard.len(), cuts),
            ));
        }
        let said = match decode {
            Some(mut last) => last.result().await,
            None if nothing_followed => Ok(String::new()),
            None => return (Ok(words), voiced_at.elapsed(), false),
        };
        let first_try = nothing_followed || !tried;
        if slow && first_try && cuts.contains(&piece) && said.as_ref().is_ok_and(String::is_empty) {
            let short = |(_, from): &(String, usize)| voiced_until - from <= MOST_AGAIN;
            if let Some((earlier, from)) = before.filter(short) {
                let sound = piece_of(heard, from, heard.len(), cuts);
                let again = decode_words(transcriber, sound).result().await;
                // Without an answer, the words that were understood before stay.
                if let Some(again) = again.ok().filter(|words| !words.is_empty()) {
                    return (Ok(joined(&earlier, &again)), voiced_at.elapsed(), false);
                }
            }
        }
        let said = said.map(|last| joined(&kept, &last));
        (said, voiced_at.elapsed(), false)
    };
    let whose = cap.whose.unwrap_or(heard.len());
    let compared = cap.compared;
    let recognise = async {
        let Some(owner) = owner.as_ref() else {
            return Ok((VoiceMatch::Fits, None));
        };
        if let Some(last) = cap
            .recognise
            .as_mut()
            .filter(|_| compared >= voiced_until.min(whose))
        {
            if let Ok(known) = last.result().await {
                return Ok(known);
            }
        }
        // Nothing was compared yet, or it failed while the person spoke.
        compare_voice(owner, &heard[..whose]).result().await
    };
    let Ok(((words, words_ready, dropped_all_stranger), voice)) =
        tokio::time::timeout(timeout, async { tokio::join!(understand, recognise) }).await
    else {
        tracing::warn!(
            timeout_s = timeout.as_secs(),
            "timed out finishing auto-end speech recognition"
        );
        measured(Some(voiced_at.elapsed()), None);
        if has_owner || fallback_words.is_empty() {
            return talk(Failed, "");
        }
        return talk(Heard, &fallback_words);
    };
    let (words, (voice, known_at)) = match (words, voice) {
        (Ok(words), Ok(voice)) => (words, voice),
        (Err(error), _) | (_, Err(error)) => {
            // The failure only: never the words.
            tracing::warn!(%error, "could not understand what was said to the locked phone");
            return talk(Failed, "");
        }
    };
    measured(
        Some(words_ready),
        known_at.map(|at| at.saturating_duration_since(voiced_at)),
    );
    if dropped_all_stranger {
        talk(AnotherVoice, "")
    } else if words.is_empty() {
        talk(NothingHeard, "")
    } else if voice != VoiceMatch::Fits {
        talk(AnotherVoice, "")
    } else {
        talk(Heard, &words)
    }
}

#[allow(clippy::too_many_arguments)]
async fn listen_auto_end<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    initial_noise_floor_dbfs: Option<f32>,
    external_end_reason: Option<Arc<Mutex<Option<ListenEndReason>>>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    let captured = capture_auto_end(
        recorder,
        transcriber,
        owner,
        owner_filter,
        initial_noise_floor_dbfs,
        external_end_reason,
        &show,
    )
    .await;
    finish_auto_end(captured, MANUAL_FINISH_TIMEOUT, show).await
}

// -----------------------------------------------------------------------------
// Double-press ManualStop: full-talk kept PCM + non-overlapping pieces + one
// ordered background decode worker + level-agnostic steady-noise 2-minute clock.
// -----------------------------------------------------------------------------

enum WorkerCommitResult {
    Words {
        text: String,
        segments_dropped: usize,
    },
    AllStranger {
        segments_dropped: usize,
    },
    Empty {
        segments_dropped: usize,
    },
    Failed {
        error: DaemonError,
        segments_dropped: usize,
    },
}

struct CommitJob {
    index: usize,
    pcm: Vec<u8>,
}

#[derive(Clone)]
struct PreviewJob {
    start: usize,
    end: usize,
    pcm: Vec<u8>,
}

enum WorkerEvent {
    Committed {
        index: usize,
        result: WorkerCommitResult,
    },
    Preview {
        start: usize,
        end: usize,
        text: String,
    },
}

enum PieceStatus {
    Pending,
    Ready(String),
    AllStranger,
    NeedsRetry(Option<String>),
}

fn best_candidate(shown: &str, first: Option<&str>, second: Option<&str>) -> String {
    let mut best = "";
    let mut best_words = 0usize;
    for candidate in [Some(shown), first, second].into_iter().flatten() {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        let wc = trimmed.split_whitespace().count();
        // Prefer more words; on equal word count prefer the later finalized STT over preview.
        if wc > best_words || (wc == best_words && !best.is_empty()) || best.is_empty() {
            best = trimmed;
            best_words = wc;
        }
    }
    best.to_owned()
}

fn display_prefix(pieces: &[Piece]) -> String {
    pieces
        .iter()
        .filter_map(|p| match &p.status {
            PieceStatus::Ready(t) if !t.is_empty() => Some(t.as_str()),
            PieceStatus::NeedsRetry(Some(t)) if !t.is_empty() => Some(t.as_str()),
            PieceStatus::NeedsRetry(None) | PieceStatus::Pending if !p.shown.is_empty() => {
                Some(p.shown.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct Piece {
    start: usize,
    end: usize,
    has_speech: bool,
    min_words: usize,
    /// Preview words already shown on screen for this piece when it was cut (`cal1` 1022357 #2).
    shown: String,
    /// Whether this piece has passed `owner_segment_filter` with zero rejected segments (always
    /// true when no `owner_filter` is configured). Unfiltered `shown` previews are only eligible
    /// for delivery fallback when `preview_safe` is true.
    preview_safe: bool,
    /// True once this piece has already used its single allowed retry during listening so retries
    /// stay strictly bounded to <= 1 per piece and never pile up after Stop.
    retried: bool,
    /// Hard STT error from a final failed retry on this piece, preserved so a talk with no
    /// understood words still surfaces `LockTalkState::Failed` instead of `NothingHeard`.
    hard_err: Option<DaemonError>,
    status: PieceStatus,
}

async fn run_commit_job(
    job: CommitJob,
    transcriber: &Arc<dyn CallTranscriber>,
    owner_filter: Option<&Arc<dyn CallerVoiceCheck>>,
) -> WorkerEvent {
    let mut segments_dropped = 0usize;
    let pcm_to_decode = if let Some(filter) = owner_filter {
        let filtered = super::owner_segment_filter::filter_pcm_for_owner(
            job.pcm.clone(),
            Some(filter.as_ref()),
            super::owner_segment_filter::OwnerFilterMode::DropStrangerOnly,
        )
        .await;
        segments_dropped = filtered.segments_dropped;
        if segments_dropped > 0 {
            if filtered.pcm.is_empty() {
                return WorkerEvent::Committed {
                    index: job.index,
                    result: WorkerCommitResult::AllStranger { segments_dropped },
                };
            }
            filtered.pcm
        } else {
            job.pcm
        }
    } else {
        job.pcm
    };
    let result = match transcriber.transcribe_16khz_pcm(&pcm_to_decode).await {
        Ok(raw) => {
            let text = raw.trim().to_owned();
            if text.is_empty() {
                WorkerCommitResult::Empty { segments_dropped }
            } else {
                WorkerCommitResult::Words {
                    text,
                    segments_dropped,
                }
            }
        }
        Err(error) => WorkerCommitResult::Failed {
            error,
            segments_dropped,
        },
    };
    WorkerEvent::Committed {
        index: job.index,
        result,
    }
}

/// Spawns ONE ordered background worker so the ManualStop microphone read loop never blocks on
/// STT or owner-voice filtering. `CommitJob`s run strictly in FIFO order ahead of `PreviewJob`s.
fn spawn_decode_worker(
    transcriber: Arc<dyn CallTranscriber>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
) -> (
    tokio::sync::mpsc::UnboundedSender<CommitJob>,
    tokio::sync::watch::Sender<Option<PreviewJob>>,
    tokio::sync::mpsc::UnboundedReceiver<WorkerEvent>,
    JoinHandle<()>,
) {
    let (commit_tx, mut commit_rx) = tokio::sync::mpsc::unbounded_channel::<CommitJob>();
    let (preview_tx, mut preview_rx) = tokio::sync::watch::channel::<Option<PreviewJob>>(None);
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<WorkerEvent>();

    let handle = tokio::spawn(async move {
        let mut preview_open = true;
        loop {
            if let Ok(job) = commit_rx.try_recv() {
                let ev = run_commit_job(job, &transcriber, owner_filter.as_ref()).await;
                if event_tx.send(ev).is_err() {
                    break;
                }
                continue;
            }
            tokio::select! {
                biased;
                maybe_job = commit_rx.recv() => match maybe_job {
                    Some(job) => {
                        let ev = run_commit_job(job, &transcriber, owner_filter.as_ref()).await;
                        if event_tx.send(ev).is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                changed = preview_rx.changed(), if preview_open => {
                    if changed.is_err() {
                        preview_open = false;
                        continue;
                    }
                    let maybe_preview = preview_rx.borrow_and_update().clone();
                    if let Some(job) = maybe_preview {
                        if let Ok(raw) = transcriber.transcribe_16khz_pcm(&job.pcm).await {
                            let text = raw.trim().to_owned();
                            if event_tx.send(WorkerEvent::Preview {
                                start: job.start,
                                end: job.end,
                                text,
                            }).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    });

    (commit_tx, preview_tx, event_rx, handle)
}

/// Level-agnostic speech/breath tracker used ONLY by `ManualStop` (double press).
/// Learns steady room noise at any dBFS (including -30, -25, -20 dBFS) as background so flat
/// steady noise never resets the 2-minute safety clock, while modulated or above-floor speech
/// (soft -32 dBFS in quiet, normal -16 dBFS over -30 dBFS noise, or -14 dBFS over -25 dBFS noise)
/// always counts as speech and resets the clock.
struct ManualSpeechClock {
    hp_x1: f64,
    hp_y1: f64,
    hp_x2: f64,
    hp_y2: f64,
    warmup_left: usize,
    noise_floor_db: f32,
    floor_min_db: f32,
    floor_max_db: f32,
    observed_idle: bool,
    startup_min_db: f32,
    startup_max_db: f32,
    steady_ema_db: Option<f32>,
    steady_frames: usize,
    onset_run: usize,
    speaking: bool,
    voiced: bool,
    speech_frames: usize,
    silence_frames: usize,
    pending: Vec<u8>,
}

impl ManualSpeechClock {
    const HP_ALPHA: f64 = 0.92;
    const ONSET_MARGIN_DB: f32 = 6.5;
    const CONTINUE_MARGIN_DB: f32 = 4.5;
    const MIN_ONSET_FRAMES: usize = 4;
    const STARTUP_STEADY_FRAMES: usize = 25;
    const MID_TALK_STEADY_FRAMES: usize = 350;

    fn new() -> Self {
        Self {
            hp_x1: 0.0,
            hp_y1: 0.0,
            hp_x2: 0.0,
            hp_y2: 0.0,
            warmup_left: 5,
            noise_floor_db: -48.0,
            floor_min_db: -48.0,
            floor_max_db: -48.0,
            observed_idle: false,
            startup_min_db: f32::INFINITY,
            startup_max_db: f32::NEG_INFINITY,
            steady_ema_db: None,
            steady_frames: 0,
            onset_run: 0,
            speaking: false,
            voiced: false,
            speech_frames: 0,
            silence_frames: 0,
            pending: Vec::with_capacity(VAD_FRAME_BYTES),
        }
    }

    fn onset_threshold_db(&self) -> f32 {
        (self.noise_floor_db + Self::ONSET_MARGIN_DB).max(-68.0)
    }

    fn continue_threshold_db(&self) -> f32 {
        (self.noise_floor_db + Self::CONTINUE_MARGIN_DB).max(-72.0)
    }

    fn frame_rms_dbfs(&mut self, frame: &[u8]) -> f32 {
        let mut sum_sq = 0.0_f64;
        let mut count = 0usize;
        for pair in frame.as_chunks::<2>().0 {
            let x = f64::from(i16::from_le_bytes(*pair)) / 32_768.0;
            let y1 = Self::HP_ALPHA * (self.hp_y1 + x - self.hp_x1);
            self.hp_x1 = x;
            self.hp_y1 = y1;
            let y2 = Self::HP_ALPHA * (self.hp_y2 + y1 - self.hp_x2);
            self.hp_x2 = y1;
            self.hp_y2 = y2;
            sum_sq += y2 * y2;
            count += 1;
        }
        if count == 0 || sum_sq <= 1e-12 {
            return -96.0;
        }
        let rms = (sum_sq / count as f64).sqrt();
        (20.0 * rms.log10()).clamp(-96.0, 0.0) as f32
    }

    /// Feeds PCM bytes and returns `(any_voiced, any_established_speech)`.
    fn feed(&mut self, pcm: &[u8]) -> (bool, bool) {
        self.pending.extend_from_slice(pcm);
        let mut any_voiced = false;
        let mut any_established = false;
        while self.pending.len() >= VAD_FRAME_BYTES {
            let frame: Vec<u8> = self.pending.drain(..VAD_FRAME_BYTES).collect();
            let (v, e) = self.feed_frame(&frame);
            any_voiced |= v;
            any_established |= e;
        }
        (any_voiced, any_established)
    }

    fn feed_frame(&mut self, frame: &[u8]) -> (bool, bool) {
        let rms = self.frame_rms_dbfs(frame);
        if rms <= -95.5 {
            self.voiced = false;
            self.onset_run = 0;
            self.silence_frames = self.silence_frames.saturating_add(1);
            return (false, false);
        }
        if self.warmup_left > 0 {
            self.warmup_left -= 1;
            self.voiced = false;
            return (false, false);
        }

        // Update steady-level tracker (level-agnostic: detects flat noise at -40, -30, -25, -20 dBFS).
        let tolerance = if self.observed_idle { 2.5 } else { 3.5 };
        match self.steady_ema_db {
            Some(ema) if (rms - ema).abs() <= tolerance => {
                self.steady_ema_db = Some(ema * 0.9 + rms * 0.1);
                self.steady_frames += 1;
            }
            _ => {
                self.steady_ema_db = Some(rms);
                self.steady_frames = 1;
            }
        }

        if !self.observed_idle {
            self.startup_min_db = self.startup_min_db.min(rms);
            self.startup_max_db = self.startup_max_db.max(rms);
            if rms < self.noise_floor_db {
                self.noise_floor_db = rms.max(-82.0);
                self.observed_idle = true;
            } else if self.steady_frames >= Self::STARTUP_STEADY_FRAMES {
                // 0.5 s of flat steady noise from t=0 -> learn that level as room floor at any dBFS.
                self.noise_floor_db = self.steady_ema_db.unwrap_or(rms).clamp(-82.0, -5.0);
                self.observed_idle = true;
                self.onset_run = 0;
                self.speaking = false;
                self.speech_frames = 0;
            } else if (self.startup_max_db - self.startup_min_db) >= 6.0 {
                // Clear modulation right at startup -> real speech, seed floor from startup minimum.
                self.noise_floor_db = self.startup_min_db.clamp(-82.0, -48.0);
                self.observed_idle = true;
            } else {
                // Still inside the 0.5 s startup steady-noise observation window: do not false-trigger.
                self.voiced = false;
                return (false, false);
            }
        } else if self.steady_frames >= Self::MID_TALK_STEADY_FRAMES {
            // 7.0 s of flat unchanged room/fan noise (<= -22 dBFS) mid-talk -> learn as new steady
            // room floor so steady background noise turning on mid-talk never keeps the 2-minute
            // clock open forever, without cutting continuous speech.
            if let Some(ema) = self.steady_ema_db {
                if ema > self.noise_floor_db && ema <= -22.0 {
                    self.noise_floor_db = ema.clamp(-82.0, -22.0);
                    self.speaking = false;
                    self.voiced = false;
                    self.onset_run = 0;
                    self.speech_frames = 0;
                }
            }
        }

        let onset = self.onset_threshold_db();
        let cont = self.continue_threshold_db();
        if self.speaking {
            if rms >= cont {
                self.voiced = true;
                self.silence_frames = 0;
                self.speech_frames += 1;
            } else {
                self.voiced = false;
                self.silence_frames += 1;
                // Track downward quickly and gently adapt upward toward quiet room floor.
                let alpha = if rms < self.noise_floor_db {
                    0.08
                } else {
                    0.015
                };
                self.noise_floor_db =
                    (self.noise_floor_db * (1.0 - alpha) + rms * alpha).clamp(-82.0, -5.0);
                if self.silence_frames >= PAUSE {
                    self.speaking = false;
                    self.onset_run = 0;
                    self.speech_frames = 0;
                }
            }
        } else if rms >= onset {
            self.onset_run += 1;
            if self.onset_run >= Self::MIN_ONSET_FRAMES {
                self.speaking = true;
                self.voiced = true;
                self.silence_frames = 0;
                self.speech_frames = self.onset_run;
            } else {
                self.voiced = false;
            }
        } else {
            self.onset_run = 0;
            self.voiced = false;
            self.silence_frames = self.silence_frames.saturating_add(1);
            let alpha = if rms < self.noise_floor_db {
                0.15
            } else {
                0.02
            };
            self.noise_floor_db =
                (self.noise_floor_db * (1.0 - alpha) + rms * alpha).clamp(-82.0, -5.0);
        }

        self.floor_min_db = self.floor_min_db.min(self.noise_floor_db);
        self.floor_max_db = self.floor_max_db.max(self.noise_floor_db);
        let established = self.voiced && self.speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES;
        (self.voiced, established)
    }
}

/// Upper bound for end-of-turn recognition so a hung STT never blocks subsequent talks in the
/// shared FIFO finish queue (`cal1` 1014670 #1). On timeout, already-understood/shown words are sent.
pub const MANUAL_FINISH_TIMEOUT: Duration = Duration::from_secs(60);

/// Plain-word notice shown on screen and spoken aloud when `MANUAL_FINISH_TIMEOUT` ends
/// recognition early and sends only the already-understood start of the turn.
pub const PARTIAL_END_NOTICE: &str =
    "I sent what I understood. The end is missing, please say it again.";

struct ManualClockSnapshot {
    noise_floor_db: f32,
    floor_min_db: f32,
    floor_max_db: f32,
    onset_threshold_db: f32,
    continue_threshold_db: f32,
}

/// Half 1 (LISTENING) output of a manual-stop double-press talk: owns only the kept PCM, cut
/// pieces, background decode worker, and optional owner-voice check. The microphone recorder is
/// already dropped before this value is returned so the next talk can take the microphone at once.
pub struct CapturedManualTalk {
    heard: Vec<u8>,
    cuts: Vec<usize>,
    pieces: Vec<Piece>,
    queued_end: usize,
    last_voiced_end: usize,
    pending_commits: usize,
    drained_segments_dropped: usize,
    requires_owner_filter: bool,
    preview_start: usize,
    active_preview: String,
    active_preview_end: usize,
    saw_breath_since_preview: bool,
    last_shown: String,
    commit_tx: Option<tokio::sync::mpsc::UnboundedSender<CommitJob>>,
    worker_rx: tokio::sync::mpsc::UnboundedReceiver<WorkerEvent>,
    worker_handle: tokio::task::JoinHandle<()>,
    microphone_works: bool,
    spoke: bool,
    end_reason: ListenEndReason,
    started: Instant,
    first_sound: Option<Duration>,
    onset_at: Option<Instant>,
    voiced_at: Instant,
    total_speech_frames: usize,
    clock: ManualClockSnapshot,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    recognise: Option<Early<(VoiceMatch, Option<Instant>)>>,
    settled_voice: Option<(VoiceMatch, Option<Instant>)>,
    compared: usize,
    whose: Option<usize>,
}

impl CapturedManualTalk {
    /// Words already shown on screen during listening, kept as fallback if finishing fails.
    pub fn shown_words(&self) -> &str {
        &self.last_shown
    }

    pub fn spoke(&self) -> bool {
        self.spoke
    }
}

/// Double-press `ManualStop` Half 1 (LISTENING): owns the microphone and live screen preview,
/// drops the microphone recorder before returning `CapturedManualTalk`.
pub async fn capture_manual_stop<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    external_end_reason: Option<Arc<Mutex<Option<ListenEndReason>>>>,
    show: impl Fn(LockTalk),
) -> CapturedManualTalk {
    use LockTalkState::*;
    let started = Instant::now();
    let mut recorder = Some(recorder);
    let mut clock = ManualSpeechClock::new();

    // Rule 1: keep all PCM until handoff.
    let mut heard: Vec<u8> = Vec::new();
    let mut cuts: Vec<usize> = Vec::new();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut queued_end: usize = 0;
    let mut last_voiced_end: usize = 0;
    let mut continuous_voiced_bytes: usize = 0;
    let mut pending_commits: usize = 0;
    let mut drained_segments_dropped: usize = 0;

    // Rule 4: display frontier = end of contiguous resolved pieces[0..]; live preview stays
    // anchored at `frontier_end.max(queued_end)` so a NeedsRetry piece never makes previews grow
    // from byte 0 for the rest of the talk (`cal1` small #1).
    let mut frontier_end: usize = 0;
    let mut preview_start: usize = 0;
    let mut active_preview = String::new();
    let mut active_preview_end: usize = 0;
    let mut saw_breath_since_preview = false;
    let mut preview_sent_voiced_end: usize = 0;
    let mut last_preview_sent_at: usize = 0;
    let mut last_shown = String::new();

    let requires_owner_filter = owner_filter.is_some();
    let (commit_tx, preview_tx, mut worker_rx, worker_handle) =
        spawn_decode_worker(Arc::clone(&transcriber), owner_filter.clone());
    let commit_tx = Some(commit_tx);
    let mut preview_tx = Some(preview_tx);

    let mut chunk = [0u8; VAD_FRAME_BYTES];
    let mut microphone_works = false;
    let slow = transcriber.decodes_slowly();

    // 5 s owner voice check runs in parallel without blocking the read loop.
    let mut recognise: Option<Early<(VoiceMatch, Option<Instant>)>> = None;
    let mut settled_voice: Option<(VoiceMatch, Option<Instant>)> = None;
    let mut compared: usize = 0;
    let mut spoken_for_voice: usize = 0;
    let mut whose: Option<usize> = None;

    let (mut first_sound, mut onset_at, mut voiced_at) = (None, None, started);
    let mut last_speech_at = started;
    let mut consecutive_empty_commits: usize = 0;
    let mut spoke_any = false;
    let mut total_speech_frames: usize = 0;
    let mut end_reason = ListenEndReason::RecorderGone;
    let mut levels = Levels::new();

    // Monotonic live display: never shrinks in word count OR character length while listening.
    let show_listening = |candidate: &str, last_shown: &mut String, levels: &Levels| {
        let shrinks = !last_shown.is_empty()
            && (candidate.split_whitespace().count() < last_shown.split_whitespace().count()
                || candidate.len() < last_shown.len());
        let displayed = if shrinks {
            last_shown.as_str()
        } else {
            if last_shown != candidate {
                *last_shown = candidate.to_owned();
            }
            candidate
        };
        show(LockTalk {
            levels: levels.shown(),
            ..talk(Listening, displayed)
        });
    };

    let recompute_frontier = |pieces: &[Piece]| -> (String, usize) {
        let mut parts = Vec::new();
        let mut end = 0usize;
        for p in pieces {
            match &p.status {
                PieceStatus::Ready(text) => {
                    if !text.is_empty() {
                        parts.push(text.as_str());
                    }
                    end = p.end;
                }
                PieceStatus::AllStranger => {
                    end = p.end;
                }
                PieceStatus::Pending | PieceStatus::NeedsRetry(_) => break,
            }
        }
        (parts.join(" "), end)
    };

    let spoke = loop {
        let Some(microphone) = recorder.as_mut() else {
            break spoke_any;
        };
        let deadline = if first_sound.is_none() {
            Some(started + FIRST_AUDIO_WAIT)
        } else {
            DOUBLE_PRESS_LONG_SILENCE.map(|limit| last_speech_at + limit)
        };

        let read = tokio::select! {
            biased;
            read = microphone.read(&mut chunk) => read.unwrap_or(0),
            Some(event) = worker_rx.recv() => {
                match event {
                    WorkerEvent::Committed { index, result } => {
                        pending_commits = pending_commits.saturating_sub(1);
                        let mut retry_range: Option<(usize, usize)> = None;
                        if let Some(piece) = pieces.get_mut(index) {
                            let prev_first = match &mut piece.status {
                                PieceStatus::NeedsRetry(first) => first.take(),
                                _ => None,
                            };
                            match result {
                                WorkerCommitResult::AllStranger { segments_dropped } => {
                                    // F6: clear unfiltered preview so stranger words can never be re-injected.
                                    piece.shown.clear();
                                    piece.min_words = 0;
                                    piece.preview_safe = false;
                                    drained_segments_dropped += segments_dropped;
                                    piece.status = PieceStatus::AllStranger;
                                    consecutive_empty_commits =
                                        consecutive_empty_commits.saturating_add(1);
                                }
                                WorkerCommitResult::Words {
                                    text,
                                    segments_dropped,
                                } => {
                                    if segments_dropped > 0 {
                                        piece.shown.clear();
                                        piece.min_words = 0;
                                        piece.preview_safe = false;
                                    } else {
                                        piece.preview_safe = true;
                                    }
                                    let got_words = text.split_whitespace().count();
                                    if got_words < piece.min_words && !piece.retried {
                                        // Retry once during listening (1 decode at a time) so
                                        // retries never pile up after Stop on long holds.
                                        piece.retried = true;
                                        piece.status = PieceStatus::NeedsRetry(Some(text));
                                        retry_range = Some((piece.start, piece.end));
                                    } else {
                                        drained_segments_dropped += segments_dropped;
                                        let shown = if piece.preview_safe {
                                            piece.shown.as_str()
                                        } else {
                                            ""
                                        };
                                        let chosen = if piece.retried {
                                            best_candidate(
                                                shown,
                                                prev_first.as_deref(),
                                                Some(&text),
                                            )
                                        } else {
                                            text
                                        };
                                        piece.status = PieceStatus::Ready(chosen);
                                        spoke_any = true;
                                        consecutive_empty_commits = 0;
                                        last_speech_at = Instant::now();
                                    }
                                }
                                WorkerCommitResult::Empty { segments_dropped } => {
                                    consecutive_empty_commits =
                                        consecutive_empty_commits.saturating_add(1);
                                    if segments_dropped > 0 {
                                        piece.shown.clear();
                                        piece.min_words = 0;
                                        piece.preview_safe = false;
                                        drained_segments_dropped += segments_dropped;
                                        piece.status = PieceStatus::Ready(String::new());
                                    } else if piece.has_speech && !piece.retried {
                                        piece.preview_safe = true;
                                        piece.retried = true;
                                        piece.status = PieceStatus::NeedsRetry(prev_first);
                                        retry_range = Some((piece.start, piece.end));
                                    } else if piece.has_speech {
                                        piece.preview_safe = true;
                                        let chosen = best_candidate(
                                            piece.shown.as_str(),
                                            prev_first.as_deref(),
                                            None,
                                        );
                                        piece.status = PieceStatus::Ready(chosen);
                                    } else {
                                        piece.preview_safe = true;
                                        piece.status = PieceStatus::Ready(String::new());
                                    }
                                }
                                WorkerCommitResult::Failed {
                                    error,
                                    segments_dropped,
                                } => {
                                    // Preserve the segment-filter verdict independently of STT
                                    // failure so rejected stranger previews are dropped immediately.
                                    if segments_dropped > 0 {
                                        piece.shown.clear();
                                        piece.min_words = 0;
                                        piece.preview_safe = false;
                                        drained_segments_dropped += segments_dropped;
                                    } else {
                                        piece.preview_safe = true;
                                    }
                                    if !piece.retried {
                                        piece.retried = true;
                                        piece.status = PieceStatus::NeedsRetry(prev_first);
                                        retry_range = Some((piece.start, piece.end));
                                    } else {
                                        let shown = if piece.preview_safe {
                                            piece.shown.as_str()
                                        } else {
                                            ""
                                        };
                                        let chosen =
                                            best_candidate(shown, prev_first.as_deref(), None);
                                        if chosen.is_empty() {
                                            piece.hard_err = Some(error);
                                        }
                                        piece.status = PieceStatus::Ready(chosen);
                                    }
                                }
                            }
                        }
                        if let Some((start, end)) = retry_range {
                            let pcm = piece_of(&heard, start, end, &cuts);
                            if !pcm.is_empty() {
                                if let Some(tx) = commit_tx.as_ref() {
                                    let _ = tx.send(CommitJob { index, pcm });
                                    pending_commits += 1;
                                }
                            } else if let Some(piece) = pieces.get_mut(index) {
                                let shown = if piece.preview_safe {
                                    piece.shown.as_str()
                                } else {
                                    ""
                                };
                                let prev = match &piece.status {
                                    PieceStatus::NeedsRetry(first) => first.as_deref(),
                                    _ => None,
                                };
                                piece.status =
                                    PieceStatus::Ready(best_candidate(shown, prev, None));
                            }
                        }
                        let (_new_prefix, new_frontier) = recompute_frontier(&pieces);
                        if new_frontier > frontier_end {
                            frontier_end = new_frontier;
                        }
                        let next_preview_start = frontier_end.max(queued_end);
                        if next_preview_start > preview_start {
                            preview_start = next_preview_start;
                            active_preview.clear();
                            active_preview_end = preview_start;
                            saw_breath_since_preview = false;
                            preview_sent_voiced_end = preview_sent_voiced_end.max(preview_start);
                        }
                        let prefix = display_prefix(&pieces);
                        let display = joined(&prefix, &active_preview);
                        if first_sound.is_some() && !display.is_empty() {
                            show_listening(&display, &mut last_shown, &levels);
                        }
                    }
                    WorkerEvent::Preview { start, end, text } => {
                        // Rule 4 & cal1 small #1: accept preview ONLY when it begins at the current
                        // active tail anchor (`preview_start`), keeping previews bounded even if an
                        // earlier piece is `NeedsRetry`.
                        if start == preview_start && !text.is_empty() {
                            let grows = text.split_whitespace().count()
                                >= active_preview.split_whitespace().count()
                                && text.len() >= active_preview.len();
                            if grows {
                                if text != active_preview {
                                    spoke_any = true;
                                    consecutive_empty_commits = 0;
                                    last_speech_at = Instant::now();
                                }
                                active_preview = text;
                                active_preview_end = end;
                                saw_breath_since_preview = false;
                                let prefix = display_prefix(&pieces);
                                let display = joined(&prefix, &active_preview);
                                if display != last_shown && first_sound.is_some() {
                                    show_listening(&display, &mut last_shown, &levels);
                                }
                            }
                        }
                    }
                }
                continue;
            }
            voice_res = async { recognise.as_mut().expect("checked below").result().await },
                if recognise.is_some() && settled_voice.is_none() && whose.is_some_and(|w| compared >= w) =>
            {
                recognise = None;
                if let Ok(known) = voice_res {
                    settled_voice = Some(known);
                }
                continue;
            }
            () = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                if first_sound.is_none() {
                    end_reason = ListenEndReason::RecorderGone;
                    break false;
                }
                end_reason = ListenEndReason::LongSilence;
                break spoke_any;
            }
        };

        if read == 0 {
            end_reason = external_end_reason
                .as_ref()
                .and_then(|slot| *slot.lock().unwrap_or_else(|e| e.into_inner()))
                .unwrap_or(ListenEndReason::RecorderGone);
            break spoke_any || last_voiced_end > 0;
        }

        let sound = &chunk[..read];
        microphone_works |= sound.iter().any(|byte| *byte != 0);
        if first_sound.is_none() {
            let now = Instant::now();
            first_sound = Some(now.saturating_duration_since(started));
            last_speech_at = now;
            // Only announce Listening once the microphone actually delivers audio (Row 3150).
            let current = last_shown.clone();
            show_listening(&current, &mut last_shown, &levels);
        }
        heard.extend_from_slice(sound);
        if levels.feed(sound) {
            let current = last_shown.clone();
            show_listening(&current, &mut last_shown, &levels);
        }

        let (voiced, established) = clock.feed(sound);
        if voiced {
            onset_at.get_or_insert_with(Instant::now);
            last_voiced_end = heard.len();
            continuous_voiced_bytes += sound.len();
            voiced_at = Instant::now();
            total_speech_frames += 1;
        } else if clock.silence_frames >= BREATH {
            continuous_voiced_bytes = 0;
            if !active_preview.is_empty() && heard.len() > active_preview_end {
                saw_breath_since_preview = true;
            }
        }
        if established {
            spoke_any = true;
            // cal1 1023255 Line 4 + live-kit C5: keep the -22 dB floor cap untouched so speech
            // over loud noise stays voiced, and stop resetting the 2-minute safety clock once
            // steady_frames reaches MID_TALK_STEADY_FRAMES OR >= 2 consecutive pieces decoded to
            // empty/stranger (e.g. room noise with periodic door bumps); newly recognized words
            // still reset both `consecutive_empty_commits` and `last_speech_at`.
            if clock.steady_frames < ManualSpeechClock::MID_TALK_STEADY_FRAMES
                && consecutive_empty_commits < 2
            {
                last_speech_at = Instant::now();
            }
        }
        if clock.speaking && clock.silence_frames <= SHORT_GAP && whose.is_none() {
            spoken_for_voice += sound.len();
            whose = (spoken_for_voice >= WHOSE).then_some(heard.len());
        }

        // Parallel 5 s owner voice verification (never blocks microphone reads).
        let voice_is_due = settled_voice.is_none()
            && last_voiced_end.min(whose.unwrap_or(usize::MAX)) > compared
            && (whose.is_some()
                || (clock.silence_frames >= BREATH
                    && total_speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES))
            && recognise.as_ref().is_none_or(Early::is_over);
        if let Some(owner_check) = owner.as_ref().filter(|_| voice_is_due) {
            let target_end = whose.unwrap_or(heard.len()).min(heard.len());
            compared = target_end;
            recognise = Some(compare_voice(owner_check, &heard[..target_end]));
        }

        // Rule 2: Cut non-overlapping pieces at clean breaths or quietest point after NO_BREATH.
        let at_clean_breath = clock.silence_frames >= BREATH
            && last_voiced_end > queued_end
            && heard.len().saturating_sub(last_voiced_end) >= BREATH * VAD_FRAME_BYTES
            && heard.len().saturating_sub(queued_end) >= KEPT;
        let needs_no_breath_cut = clock.voiced
            && continuous_voiced_bytes >= NO_BREATH
            && heard.len().saturating_sub(queued_end) >= NO_BREATH;

        if transcriber.early_decode() && at_clean_breath {
            // cal1 #5: cut in the middle of the breath pause (last_voiced_end + 6 frames = +120 ms)
            // so the next piece starts with ~120 ms of quiet leading room (matching main's
            // SOFT_START) with zero overlap between adjacent pieces.
            let split_at = (last_voiced_end + (BREATH / 2) * VAD_FRAME_BYTES)
                .max(queued_end)
                .min(heard.len());
            if split_at > queued_end {
                let same_tail = queued_end == preview_start && !active_preview.is_empty();
                let covers_preview =
                    same_tail && split_at >= active_preview_end.min(last_voiced_end);
                let shown = if covers_preview {
                    active_preview.clone()
                } else {
                    String::new()
                };
                let min_words = if covers_preview {
                    let prev_words = active_preview.split_whitespace().count();
                    if saw_breath_since_preview
                        && last_voiced_end > active_preview_end + 20 * VAD_FRAME_BYTES
                    {
                        prev_words + 1
                    } else {
                        prev_words
                    }
                } else {
                    0
                };
                let index = pieces.len();
                pieces.push(Piece {
                    start: queued_end,
                    end: split_at,
                    has_speech: true,
                    min_words,
                    shown,
                    preview_safe: !requires_owner_filter,
                    retried: false,
                    hard_err: None,
                    status: PieceStatus::Pending,
                });
                let pcm = piece_of(&heard, queued_end, split_at, &cuts);
                if let Some(tx) = commit_tx.as_ref() {
                    let _ = tx.send(CommitJob { index, pcm });
                    pending_commits += 1;
                }
                queued_end = split_at;
                continuous_voiced_bytes = 0;
                if queued_end > preview_start {
                    preview_start = queued_end;
                    active_preview.clear();
                    active_preview_end = preview_start;
                    saw_breath_since_preview = false;
                    preview_sent_voiced_end = preview_sent_voiced_end.max(preview_start);
                }
            }
        } else if transcriber.early_decode() && needs_no_breath_cut {
            let cut_at = (queued_end + quietest(&heard[queued_end..])).min(heard.len());
            if cut_at > queued_end {
                cuts.push(cut_at);
                let same_tail = queued_end == preview_start && !active_preview.is_empty();
                // F6: attach preview words only when this cut covers the preview end so boundary
                // words belonging to the next piece are never duplicated across the cut.
                let covers_preview = same_tail && cut_at >= active_preview_end;
                let shown = if covers_preview {
                    active_preview.clone()
                } else {
                    String::new()
                };
                let min_words = if covers_preview {
                    let prev_words = active_preview.split_whitespace().count();
                    if saw_breath_since_preview
                        && last_voiced_end > active_preview_end + 20 * VAD_FRAME_BYTES
                    {
                        prev_words + 1
                    } else {
                        prev_words
                    }
                } else {
                    0
                };
                let index = pieces.len();
                pieces.push(Piece {
                    start: queued_end,
                    end: cut_at,
                    has_speech: true,
                    min_words,
                    shown,
                    preview_safe: !requires_owner_filter,
                    retried: false,
                    hard_err: None,
                    status: PieceStatus::Pending,
                });
                let pcm = piece_of(&heard, queued_end, cut_at, &cuts);
                if let Some(tx) = commit_tx.as_ref() {
                    let _ = tx.send(CommitJob { index, pcm });
                    pending_commits += 1;
                }
                queued_end = cut_at;
                continuous_voiced_bytes = 0;
                if queued_end > preview_start {
                    preview_start = queued_end;
                    active_preview.clear();
                    active_preview_end = preview_start;
                    saw_breath_since_preview = false;
                    preview_sent_voiced_end = preview_sent_voiced_end.max(preview_start);
                }
            }
        } else if transcriber.early_decode()
            && pending_commits == 0
            && last_voiced_end > preview_start
            && last_voiced_end > queued_end
            && heard.len() > preview_start
        {
            // Rule 4 & cal1 small #1: live preview ONLY on `[preview_start .. heard.len()]`,
            // and ONLY when new voiced audio arrived since the last preview (never spam during silence).
            let paused_preview =
                clock.silence_frames >= BREATH && last_voiced_end > preview_sent_voiced_end;
            let live_preview = !slow
                && last_voiced_end > preview_sent_voiced_end
                && heard.len().saturating_sub(last_preview_sent_at) >= SECOND_OF_SOUND;
            if paused_preview || live_preview {
                let pcm = piece_of(&heard, preview_start, heard.len(), &cuts);
                if !pcm.is_empty() {
                    last_preview_sent_at = heard.len();
                    preview_sent_voiced_end = last_voiced_end;
                    if let Some(tx) = preview_tx.as_ref() {
                        let _ = tx.send_replace(Some(PreviewJob {
                            start: preview_start,
                            end: heard.len(),
                            pcm,
                        }));
                    }
                }
            }
        }
    };

    drop(recorder);
    if let Some(tx) = preview_tx.take() {
        let _ = tx.send_replace(None);
    }
    let clock_stats = ManualClockSnapshot {
        noise_floor_db: clock.noise_floor_db,
        floor_min_db: clock.floor_min_db,
        floor_max_db: clock.floor_max_db,
        onset_threshold_db: clock.onset_threshold_db(),
        continue_threshold_db: clock.continue_threshold_db(),
    };
    CapturedManualTalk {
        heard,
        cuts,
        pieces,
        queued_end,
        last_voiced_end,
        pending_commits,
        drained_segments_dropped,
        requires_owner_filter,
        preview_start,
        active_preview,
        active_preview_end,
        saw_breath_since_preview,
        last_shown,
        commit_tx,
        worker_rx,
        worker_handle,
        microphone_works,
        spoke,
        end_reason,
        started,
        first_sound,
        onset_at,
        voiced_at,
        total_speech_frames,
        clock: clock_stats,
        owner,
        recognise,
        settled_voice,
        compared,
        whose,
    }
}

/// Double-press `ManualStop` Half 2 (FINISHING): owns only the captured PCM, pieces, decode
/// worker, and optional owner voice check — never holds a microphone. Enforces `timeout` so a
/// hung recogniser falls back to already-understood/shown words instead of stalling the FIFO queue.
pub async fn finish_manual_stop(
    mut cap: CapturedManualTalk,
    timeout: Duration,
    show: impl Fn(LockTalk),
) -> LockTalk {
    use LockTalkState::*;
    let end_noticed = cap.voiced_at.elapsed();
    let round_tenth = |db: f32| (f64::from(db) * 10.0).round() / 10.0;
    let measured = |words_ready: Option<Duration>, voice_known: Option<Duration>| {
        let ms = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        // Times and detector numbers only: never the words.
        crate::logging::info_with_fields(
            "voice.press_to_talk",
            "the locked phone listened",
            serde_json::json!({
                "mode": ListenMode::ManualStop.as_str(),
                "end_reason": cap.end_reason.as_str(),
                "first_sound_ms": cap.first_sound.map(ms),
                "onset_ms": cap.onset_at.map(|at| ms(at.saturating_duration_since(cap.started))),
                "end_noticed_ms": cap.spoke.then(|| ms(end_noticed)),
                "words_ready_ms": words_ready.map(ms),
                "voice_known_ms": voice_known.map(ms),
                "noise_floor_dbfs": round_tenth(cap.clock.noise_floor_db),
                "noise_floor_min_dbfs": round_tenth(cap.clock.floor_min_db),
                "noise_floor_max_dbfs": round_tenth(cap.clock.floor_max_db),
                "onset_threshold_dbfs": round_tenth(cap.clock.onset_threshold_db),
                "continue_threshold_dbfs": round_tenth(cap.clock.continue_threshold_db),
                "speech_frames": cap.total_speech_frames,
                "hit_longest": false,
            }),
        );
    };

    if !cap.spoke {
        drop(cap.commit_tx.take());
        cap.worker_handle.abort();
        measured(None, None);
        return talk(
            if cap.microphone_works {
                NothingHeard
            } else {
                NoMicrophone
            },
            "",
        );
    }

    show(talk(Understanding, &cap.last_shown));

    let heard_ref = &cap.heard;
    let cuts_ref = &cap.cuts;
    let pieces_ref = &mut cap.pieces;
    let commit_tx_ref = &cap.commit_tx;
    let worker_rx_ref = &mut cap.worker_rx;
    let drained_dropped_ref = &mut cap.drained_segments_dropped;
    let requires_owner_filter = cap.requires_owner_filter;
    let pending_ref = &mut cap.pending_commits;
    let voiced_at = cap.voiced_at;
    let queued_end = cap.queued_end;
    let last_voiced_end = cap.last_voiced_end;
    let preview_start = cap.preview_start;
    let active_preview = &cap.active_preview;
    let active_preview_end = cap.active_preview_end;
    let saw_breath_since_preview = cap.saw_breath_since_preview;
    let last_shown = &cap.last_shown;

    let understand = async {
        // 1. Enqueue the final uncommitted tail `[queued_end .. heard.len()]` once, keeping its
        //    already-shown preview words (`cal1` 1022357 #2) and checking `min_words`.
        if heard_ref.len() > queued_end && (last_voiced_end > queued_end || pieces_ref.is_empty()) {
            let same_tail = queued_end == preview_start && !active_preview.is_empty();
            let shown = if same_tail {
                active_preview.clone()
            } else {
                String::new()
            };
            let min_words = if same_tail && heard_ref.len() >= active_preview_end {
                let prev_words = active_preview.split_whitespace().count();
                if saw_breath_since_preview
                    && last_voiced_end > active_preview_end + 20 * VAD_FRAME_BYTES
                {
                    prev_words + 1
                } else {
                    prev_words
                }
            } else {
                0
            };
            let index = pieces_ref.len();
            pieces_ref.push(Piece {
                start: queued_end,
                end: heard_ref.len(),
                has_speech: last_voiced_end > queued_end,
                min_words,
                shown,
                preview_safe: !requires_owner_filter,
                retried: false,
                hard_err: None,
                status: PieceStatus::Pending,
            });
            let pcm = piece_of(heard_ref, queued_end, heard_ref.len(), cuts_ref);
            if !pcm.is_empty() {
                if let Some(tx) = commit_tx_ref.as_ref() {
                    let _ = tx.send(CommitJob { index, pcm });
                    *pending_ref += 1;
                }
            } else {
                pieces_ref[index].status = PieceStatus::Ready(String::new());
            }
        }

        // 2. Drain all pending commits from the background worker.
        while *pending_ref > 0 {
            let Some(ev) = worker_rx_ref.recv().await else {
                break;
            };
            if let WorkerEvent::Committed { index, result } = ev {
                *pending_ref = pending_ref.saturating_sub(1);
                if let Some(piece) = pieces_ref.get_mut(index) {
                    let prev_first = match &mut piece.status {
                        PieceStatus::NeedsRetry(first) => first.take(),
                        _ => None,
                    };
                    match result {
                        WorkerCommitResult::AllStranger { segments_dropped } => {
                            piece.shown.clear();
                            piece.min_words = 0;
                            piece.preview_safe = false;
                            *drained_dropped_ref += segments_dropped;
                            piece.status = PieceStatus::AllStranger;
                        }
                        WorkerCommitResult::Words {
                            text,
                            segments_dropped,
                        } => {
                            if segments_dropped > 0 {
                                piece.shown.clear();
                                piece.min_words = 0;
                                piece.preview_safe = false;
                            } else {
                                piece.preview_safe = true;
                            }
                            if text.split_whitespace().count() < piece.min_words && !piece.retried {
                                piece.status = PieceStatus::NeedsRetry(Some(text));
                            } else {
                                *drained_dropped_ref += segments_dropped;
                                let chosen =
                                    if piece.retried && segments_dropped == 0 && piece.preview_safe
                                    {
                                        best_candidate(
                                            piece.shown.as_str(),
                                            prev_first.as_deref(),
                                            Some(&text),
                                        )
                                    } else {
                                        text
                                    };
                                piece.status = PieceStatus::Ready(chosen);
                            }
                        }
                        WorkerCommitResult::Empty { segments_dropped } => {
                            if segments_dropped > 0 {
                                piece.shown.clear();
                                piece.min_words = 0;
                                piece.preview_safe = false;
                                *drained_dropped_ref += segments_dropped;
                                piece.status = PieceStatus::Ready(String::new());
                            } else if piece.has_speech && !piece.retried {
                                piece.preview_safe = true;
                                piece.status = PieceStatus::NeedsRetry(prev_first);
                            } else if piece.has_speech {
                                piece.preview_safe = true;
                                let chosen = best_candidate(
                                    piece.shown.as_str(),
                                    prev_first.as_deref(),
                                    None,
                                );
                                piece.status = PieceStatus::Ready(chosen);
                            } else {
                                piece.preview_safe = true;
                                piece.status = PieceStatus::Ready(String::new());
                            }
                        }
                        WorkerCommitResult::Failed {
                            error,
                            segments_dropped,
                        } => {
                            if segments_dropped > 0 {
                                piece.shown.clear();
                                piece.min_words = 0;
                                piece.preview_safe = false;
                                *drained_dropped_ref += segments_dropped;
                            } else {
                                piece.preview_safe = true;
                            }
                            if !piece.retried {
                                piece.status = PieceStatus::NeedsRetry(prev_first);
                            } else {
                                let shown = if piece.preview_safe {
                                    piece.shown.as_str()
                                } else {
                                    ""
                                };
                                let chosen = best_candidate(shown, prev_first.as_deref(), None);
                                if chosen.is_empty() {
                                    piece.hard_err = Some(error);
                                }
                                piece.status = PieceStatus::Ready(chosen);
                            }
                        }
                    }
                }
            }
        }

        // 3. Rule 2 & cal1 #3: retry each `NeedsRetry` piece ONCE from the kept sound.
        //    First text is only replaced by a better one; Empty/Failed retry keeps the first text.
        let mut last_hard_err: Option<DaemonError> = None;
        for (index, piece) in pieces_ref.iter_mut().enumerate() {
            let fallback = match &mut piece.status {
                PieceStatus::NeedsRetry(first) => first.take(),
                _ => continue,
            };
            let pcm = piece_of(heard_ref, piece.start, piece.end, cuts_ref);
            if pcm.is_empty() {
                let shown = if piece.preview_safe {
                    piece.shown.as_str()
                } else {
                    ""
                };
                piece.status = PieceStatus::Ready(best_candidate(shown, fallback.as_deref(), None));
                continue;
            }
            if let Some(tx) = commit_tx_ref.as_ref() {
                let _ = tx.send(CommitJob { index, pcm });
            }
            while let Some(ev) = worker_rx_ref.recv().await {
                if let WorkerEvent::Committed { index: got, result } = ev {
                    if got == index {
                        match result {
                            WorkerCommitResult::AllStranger { segments_dropped } => {
                                piece.shown.clear();
                                piece.min_words = 0;
                                piece.preview_safe = false;
                                *drained_dropped_ref += segments_dropped;
                                piece.status = PieceStatus::AllStranger;
                            }
                            WorkerCommitResult::Words {
                                text,
                                segments_dropped,
                            } => {
                                if segments_dropped > 0 {
                                    piece.shown.clear();
                                    piece.min_words = 0;
                                    piece.preview_safe = false;
                                } else {
                                    piece.preview_safe = true;
                                }
                                *drained_dropped_ref += segments_dropped;
                                let chosen = if segments_dropped > 0 || !piece.preview_safe {
                                    text
                                } else {
                                    best_candidate(&piece.shown, fallback.as_deref(), Some(&text))
                                };
                                piece.status = PieceStatus::Ready(chosen);
                            }
                            WorkerCommitResult::Empty { segments_dropped } => {
                                if segments_dropped > 0 {
                                    piece.shown.clear();
                                    piece.min_words = 0;
                                    piece.preview_safe = false;
                                } else {
                                    piece.preview_safe = true;
                                }
                                *drained_dropped_ref += segments_dropped;
                                let chosen = if segments_dropped > 0 || !piece.preview_safe {
                                    String::new()
                                } else {
                                    best_candidate(&piece.shown, fallback.as_deref(), None)
                                };
                                piece.status = PieceStatus::Ready(chosen);
                            }
                            WorkerCommitResult::Failed {
                                error,
                                segments_dropped,
                            } => {
                                if segments_dropped > 0 {
                                    piece.shown.clear();
                                    piece.min_words = 0;
                                    piece.preview_safe = false;
                                    *drained_dropped_ref += segments_dropped;
                                } else {
                                    piece.preview_safe = true;
                                }
                                let shown = if piece.preview_safe {
                                    piece.shown.as_str()
                                } else {
                                    ""
                                };
                                let chosen = best_candidate(shown, fallback.as_deref(), None);
                                if !chosen.is_empty() {
                                    piece.status = PieceStatus::Ready(chosen);
                                } else {
                                    last_hard_err = Some(error);
                                    piece.status = PieceStatus::Ready(String::new());
                                }
                            }
                        }
                        break;
                    }
                }
            }
        }

        // 4. Rule 3 & cal1 #3: send pieces in order; if a late piece failed with no text, still
        //    keep all understood/shown words ("Failed" with "" is only for a talk with no words).
        let all = pieces_ref
            .iter()
            .filter_map(|p| match &p.status {
                PieceStatus::Ready(t) if !t.is_empty() => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        if all.is_empty() {
            if !requires_owner_filter && *drained_dropped_ref == 0 && !last_shown.trim().is_empty()
            {
                return (Ok(last_shown.clone()), voiced_at.elapsed(), false);
            }
            if let Some(err) = last_hard_err
                .or_else(|| pieces_ref.iter_mut().rev().find_map(|p| p.hard_err.take()))
            {
                return (Err(err), voiced_at.elapsed(), false);
            }
        }
        let all_stranger = all.is_empty() && *drained_dropped_ref > 0;
        (Ok(all), voiced_at.elapsed(), all_stranger)
    };

    let whose_end = cap.whose.unwrap_or(heard_ref.len()).min(heard_ref.len());
    let owner_ref = &cap.owner;
    let recognise_ref = &mut cap.recognise;
    let settled_voice = cap.settled_voice;
    let compared = cap.compared;
    let recognise_fut = async {
        if let Some(known) = settled_voice {
            return Ok(known);
        }
        let Some(owner_check) = owner_ref.as_ref() else {
            return Ok((VoiceMatch::Fits, None));
        };
        if let Some(last) = recognise_ref
            .as_mut()
            .filter(|_| compared >= last_voiced_end.min(whose_end))
        {
            if let Ok(known) = last.result().await {
                return Ok(known);
            }
        }
        compare_voice(owner_check, &heard_ref[..whose_end])
            .result()
            .await
    };

    let joined_res =
        tokio::time::timeout(timeout, async { tokio::join!(understand, recognise_fut) }).await;

    // F10 (`cal1` 1023255 Line 4): drop commit_tx and abort the decode worker AFTER step 3 retries
    // have completed inside `timeout`, so `finish_manual_stop` never blocks on an unbounded join.
    drop(cap.commit_tx.take());
    cap.worker_handle.abort();
    match joined_res {
        Ok(((words, words_ready, dropped_all_stranger), voice)) => {
            let (words, (voice, known_at)) = match (words, voice) {
                (Ok(words), Ok(voice)) => (words, voice),
                (Err(error), _) | (_, Err(error)) => {
                    tracing::warn!(%error, "could not understand what was said to the locked phone");
                    return talk(Failed, "");
                }
            };
            measured(
                Some(words_ready),
                known_at.map(|at| at.saturating_duration_since(voiced_at)),
            );
            if dropped_all_stranger {
                talk(AnotherVoice, "")
            } else if words.is_empty() {
                talk(NothingHeard, "")
            } else if voice != VoiceMatch::Fits {
                talk(AnotherVoice, "")
            } else {
                talk(Heard, &words)
            }
        }
        Err(_) => {
            let fallback = {
                // Keep every already-filtered owner piece, and only reuse unfiltered `shown` /
                // tail previews per piece when that piece passed `owner_segment_filter`
                // (`preview_safe`) or no `owner_filter` is configured.
                let from_pieces = cap
                    .pieces
                    .iter()
                    .filter_map(|p| match &p.status {
                        PieceStatus::AllStranger => None,
                        PieceStatus::Ready(t) if !t.is_empty() => Some(t.clone()),
                        PieceStatus::NeedsRetry(first) => {
                            let shown = if p.preview_safe { p.shown.as_str() } else { "" };
                            let best = best_candidate(shown, first.as_deref(), None);
                            (!best.is_empty()).then_some(best)
                        }
                        PieceStatus::Pending | PieceStatus::Ready(_)
                            if p.preview_safe && !p.shown.is_empty() =>
                        {
                            Some(p.shown.clone())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let tail_already_pushed =
                    cap.pieces.last().is_some_and(|p| p.end >= cap.heard.len());
                let with_tail = if !tail_already_pushed
                    && !cap.requires_owner_filter
                    && cap.drained_segments_dropped == 0
                    && !cap.active_preview.is_empty()
                {
                    joined(&from_pieces, &cap.active_preview)
                } else {
                    from_pieces
                };
                if !with_tail.is_empty() {
                    with_tail
                } else if !cap.requires_owner_filter && cap.drained_segments_dropped == 0 {
                    cap.last_shown.clone()
                } else {
                    String::new()
                }
            };
            tracing::warn!(
                timeout_s = timeout.as_secs(),
                has_fallback = !fallback.is_empty(),
                "timed out finishing manual-stop speech recognition"
            );
            measured(Some(voiced_at.elapsed()), None);
            if cap.owner.is_some() && !matches!(settled_voice, Some((VoiceMatch::Fits, _))) {
                talk(Failed, "")
            } else if !fallback.is_empty() {
                LockTalk {
                    answer: PARTIAL_END_NOTICE.to_owned(),
                    ..talk(Heard, &fallback)
                }
            } else {
                talk(Failed, "")
            }
        }
    }
}

async fn listen_manual_stop<S: AsyncRead + Unpin>(
    recorder: S,
    transcriber: Arc<dyn CallTranscriber>,
    owner: Option<Arc<dyn CallerVoiceCheck>>,
    owner_filter: Option<Arc<dyn CallerVoiceCheck>>,
    external_end_reason: Option<Arc<Mutex<Option<ListenEndReason>>>>,
    show: impl Fn(LockTalk),
) -> LockTalk {
    let captured = capture_manual_stop(
        recorder,
        transcriber,
        owner,
        owner_filter,
        external_end_reason,
        &show,
    )
    .await;
    finish_manual_stop(captured, MANUAL_FINISH_TIMEOUT, show).await
}

#[cfg(test)]
#[path = "press_to_talk_tests.rs"]
mod tests;
