// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A call voice for tests: the caller's audio is 20 ms frames the test sends (silence when it sends none), each
//! finished utterance is transcribed from a script, and the agent's voice is recorded.
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::dictation::streaming::{
    CALL_HANGOVER_FRAMES, CALL_MIN_UTTERANCE_SPEECH_FRAMES, VAD_FRAME_BYTES,
};
use crate::error::DaemonError;
use crate::voice::catalog::VoiceSpec;
use crate::voice::engine::{SynthesizedAudio, TtsEngine};

use super::agent_call::{CallVoiceKit, CallVoiceParts};
use super::agent_loop::{BufferCallAudioSink, CallAudioSink, CallFuture, CallTranscriber};
use super::alsa_bridge::CallAudioCapture;
use super::bridge::BridgeHandle;
use super::caller_voice::CallerVoiceCheck;

/// Agent words become 0.4 s of tone per sentence at 16 kHz.
const TTS_SAMPLES: usize = 6_400;
/// The bytes of one spoken sentence on the call (16 kHz mono s16le).
pub const SENTENCE_BYTES: usize = TTS_SAMPLES * 2;

/// What the caller's side of the line does next.
enum Line {
    Frame(Vec<u8>),
    /// The caller goes on only once the agent's voice stopped more often than `stops` times, or after `HOLD_LIMIT`.
    HoldUntilStopped {
        stops: usize,
    },
}

/// Ends a hold on a voice that never stops, so its test fails instead of hanging.
const HOLD_LIMIT: Duration = Duration::from_secs(20);

/// What the caller heard at the end of a hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub stopped: bool,
    pub bytes_written: usize,
}

struct OpenScript {
    entered: Sender<()>,
    release: Receiver<()>,
    fail: Option<String>,
}

pub struct ScriptedVoiceKit {
    /// Each batch reaches the capture whole, so a pause of the test's thread never falls inside it.
    caller: Mutex<Option<Sender<Vec<Line>>>>,
    script: Arc<Mutex<VecDeque<String>>>,
    pub sink: Arc<BufferCallAudioSink>,
    sink_override: Mutex<Option<Arc<dyn CallAudioSink>>>,
    /// The phone's own output, for tests of what the person hears.
    pub person: Mutex<Option<Arc<dyn CallAudioSink>>>,
    pub tts: Arc<RecordingTts>,
    opened: Mutex<usize>,
    held: Arc<Mutex<Option<Held>>>,
    pub voice_check: Mutex<Option<Arc<dyn CallerVoiceCheck>>>,
    next_open: Mutex<Option<OpenScript>>,
    cascade_ready: AtomicBool,
}

impl Default for ScriptedVoiceKit {
    fn default() -> Self {
        Self {
            caller: Mutex::new(None),
            script: Arc::default(),
            sink: Arc::new(BufferCallAudioSink::new()),
            sink_override: Mutex::new(None),
            person: Mutex::new(None),
            tts: Arc::new(RecordingTts::default()),
            opened: Mutex::new(0),
            held: Arc::default(),
            voice_check: Mutex::new(None),
            next_open: Mutex::new(None),
            cascade_ready: AtomicBool::new(true),
        }
    }
}

pub fn speech_frame() -> Vec<u8> {
    // Voiced harmonic speech-like tone (160 Hz F0 + 320 Hz + 480 Hz harmonics) at ~-12.2 dBFS RMS
    // so both energy VAD and voiced-speech periodicity detectors recognise it as human speech.
    let mut pcm = Vec::with_capacity(VAD_FRAME_BYTES);
    let sr = 16_000.0f32;
    let f0 = 160.0f32;
    for idx in 0..(VAD_FRAME_BYTES / 2) {
        let t = idx as f32 / sr;
        let w = 2.0 * std::f32::consts::PI * f0 * t;
        let v = 0.55 * w.sin() + 0.30 * (2.0 * w).sin() + 0.15 * (3.0 * w).sin();
        let sample = (v * 17_560.0).round().clamp(-32767.0, 32767.0) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    pcm
}

fn speech_lines(frames: usize) -> impl Iterator<Item = Line> {
    (0..frames).map(|_| Line::Frame(speech_frame()))
}

fn silent_lines(frames: usize) -> impl Iterator<Item = Line> {
    (0..frames).map(|_| Line::Frame(vec![0; VAD_FRAME_BYTES]))
}

/// The speech frames of one utterance, then the silence that ends it.
fn utterance_lines() -> impl Iterator<Item = Line> {
    speech_lines(CALL_MIN_UTTERANCE_SPEECH_FRAMES + 16)
        .chain(silent_lines(CALL_HANGOVER_FRAMES + 5))
}

impl ScriptedVoiceKit {
    fn send(&self, lines: impl Iterator<Item = Line>) {
        let caller = self.caller.lock().unwrap();
        let caller = caller.as_ref().expect("the call's voice is open");
        let _ = caller.send(lines.collect());
    }

    pub fn opened(&self) -> usize {
        *self.opened.lock().unwrap()
    }

    /// Replaces the sink passed to `CallVoiceParts` (for testing real sink warm/stop behavior).
    pub fn set_sink_override(&self, sink: Arc<dyn CallAudioSink>) {
        *self.sink_override.lock().unwrap() = Some(sink);
    }

    /// The caller says `text`: speech frames, then the silence that ends an utterance.
    pub fn caller_says(&self, text: &str) {
        self.script.lock().unwrap().push_back(text.to_string());
        self.send(utterance_lines());
    }

    /// As `caller_says`, but after `frames` of speech the caller says no more until the agent's voice has stopped.
    pub fn caller_interrupts(&self, text: &str, frames: usize) {
        self.script.lock().unwrap().push_back(text.to_string());
        // Read before the first frame can stop the voice.
        let hold = Line::HoldUntilStopped {
            stops: self.sink.stop_count(),
        };
        self.send(speech_lines(frames).chain([hold]).chain(utterance_lines()));
    }

    /// How the caller's last hold ended (`caller_interrupts`).
    pub fn held(&self) -> Option<Held> {
        *self.held.lock().unwrap()
    }

    /// The caller talks without a pause for `talking`, in real time, then stops and the utterance is `text`.
    pub fn caller_talks(&self, text: &str, talking: Duration) -> std::thread::JoinHandle<()> {
        self.script.lock().unwrap().push_back(text.to_string());
        let caller = self
            .caller
            .lock()
            .unwrap()
            .clone()
            .expect("the call's voice is open");
        std::thread::spawn(move || {
            let until = std::time::Instant::now() + talking;
            // Faster than the capture's 5 ms silence fill, so no silent frame gets in between.
            while std::time::Instant::now() < until {
                let _ = caller.send(speech_lines(1).collect());
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = caller.send(silent_lines(CALL_HANGOVER_FRAMES + 5).collect());
        })
    }

    /// What the agent's voice said, in order (the TTS input).
    pub fn spoken(&self) -> Vec<String> {
        self.tts.calls.lock().unwrap().clone()
    }

    /// `frames` of caller speech, as fast as the loop reads them.
    pub fn speech(&self, frames: usize) {
        self.send(speech_lines(frames));
    }

    /// Raw 16 kHz mono s16le caller frames, as fast as the loop reads them.
    pub fn pcm_frames(&self, frames: Vec<Vec<u8>>) {
        self.send(frames.into_iter().map(Line::Frame));
    }

    /// `frames` of caller silence, as fast as the loop reads them.
    pub fn silence(&self, frames: usize) {
        self.send(silent_lines(frames));
    }

    /// Ends the caller's audio stream (the call's capture stops).
    pub fn close(&self) {
        self.caller.lock().unwrap().take();
    }

    /// Pauses the next `open()` call until the returned sender drops or sends, signalling `entered`
    /// once `open()` has begun (after `answer_ringing` accepted on the modem).
    pub fn pause_next_open(&self) -> (Receiver<()>, Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.next_open.lock().unwrap() = Some(OpenScript {
            entered: entered_tx,
            release: release_rx,
            fail: None,
        });
        (entered_rx, release_tx)
    }

    /// Pauses the next `open()` call and then fails it with `reason`.
    pub fn pause_and_fail_next_open(&self, reason: &str) -> (Receiver<()>, Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.next_open.lock().unwrap() = Some(OpenScript {
            entered: entered_tx,
            release: release_rx,
            fail: Some(reason.to_string()),
        });
        (entered_rx, release_tx)
    }
    /// Controls whether the test kit reports the phone's local cascade voice as downloaded and ready.
    pub fn set_cascade_ready(&self, ready: bool) {
        self.cascade_ready.store(ready, Ordering::Release);
    }
}

impl CallVoiceKit for ScriptedVoiceKit {
    fn cascade_ready(&self) -> bool {
        self.cascade_ready.load(Ordering::Acquire)
    }

    fn open(&self, _handle: &BridgeHandle, _owner: &str) -> Result<CallVoiceParts, DaemonError> {
        if let Some(script) = self.next_open.lock().unwrap().take() {
            let _ = script.entered.send(());
            let _ = script.release.recv_timeout(Duration::from_secs(10));
            if let Some(reason) = script.fail {
                return Err(super::refuse("calls_voice_unavailable", reason, true));
            }
        }
        let (caller, frames) = std::sync::mpsc::channel();
        *self.caller.lock().unwrap() = Some(caller);
        *self.opened.lock().unwrap() += 1;
        let sink: Arc<dyn CallAudioSink> = self
            .sink_override
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| self.sink.clone());
        Ok(CallVoiceParts {
            capture: Box::new(FrameCapture {
                frames,
                next: VecDeque::new(),
                sink: self.sink.clone(),
                held: self.held.clone(),
            }),
            sink,
            person: self.person.lock().unwrap().clone(),
            transcriber: Arc::new(ScriptedTranscriber(self.script.clone(), self.tts.clone())),
            tts: self.tts.clone(),
            voice_dir: PathBuf::from("/nonexistent/voice"),
            voice_check: self.voice_check.lock().unwrap().clone(),
        })
    }
}

struct FrameCapture {
    frames: Receiver<Vec<Line>>,
    next: VecDeque<Line>,
    sink: Arc<BufferCallAudioSink>,
    held: Arc<Mutex<Option<Held>>>,
}

impl FrameCapture {
    fn hold(&self, stops: usize) {
        let limit = std::time::Instant::now() + HOLD_LIMIT;
        let stopped = || self.sink.stop_count() > stops;
        while !stopped() && std::time::Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(1));
        }
        *self.held.lock().unwrap() = Some(Held {
            stopped: stopped(),
            bytes_written: self.sink.total_bytes_written(),
        });
    }
}

impl CallAudioCapture for FrameCapture {
    fn read_16khz_frame(&mut self, buf: &mut [u8]) -> Result<usize, DaemonError> {
        let frame = loop {
            match self.next.pop_front() {
                Some(Line::Frame(frame)) => break frame,
                Some(Line::HoldUntilStopped { stops }) => self.hold(stops),
                None => match self.frames.recv_timeout(Duration::from_millis(5)) {
                    Ok(lines) => self.next.extend(lines),
                    Err(RecvTimeoutError::Timeout) => break vec![0; VAD_FRAME_BYTES],
                    Err(RecvTimeoutError::Disconnected) => return Ok(0),
                },
            }
        };
        let len = frame.len().min(buf.len());
        buf[..len].copy_from_slice(&frame[..len]);
        Ok(len)
    }

    fn stop_capture(&mut self) -> Result<(), DaemonError> {
        Ok(())
    }
}

struct ScriptedTranscriber(Arc<Mutex<VecDeque<String>>>, Arc<RecordingTts>);

impl CallTranscriber for ScriptedTranscriber {
    fn warm(&self) {
        self.1.loads.lock().unwrap().push("recogniser");
    }

    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
        let text = self.0.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { Ok(text) })
    }
}

#[derive(Default)]
pub struct RecordingTts {
    pub calls: Mutex<Vec<String>>,
    /// Clips attempted while [`Self::broken`] was set.
    pub failed_calls: Mutex<Vec<String>>,
    /// What the call has loaded, in order.
    pub loads: Mutex<Vec<&'static str>>,
    /// Synthesis fails transiently (retryable outage) while set.
    pub broken: std::sync::atomic::AtomicBool,
    /// Synthesis fails permanently (non-retryable, no voice can come back) while set.
    pub permanent_broken: std::sync::atomic::AtomicBool,
    held: Mutex<Option<(String, Receiver<()>)>>,
}

impl RecordingTts {
    /// Synthesis of `text` does not finish until the returned sender drops, so the agent is still
    /// speaking (the gap between two sentences) for as long as the test needs.
    pub fn hold(&self, text: &str) -> Sender<()> {
        let (release, held) = std::sync::mpsc::channel();
        *self.held.lock().unwrap() = Some((text.to_string(), held));
        release
    }
}

impl TtsEngine for RecordingTts {
    fn prepare(&self, _dir: &Path, _voice: &VoiceSpec) {
        // A load that takes its time: the next one must not have begun meanwhile.
        std::thread::sleep(Duration::from_millis(50));
        self.loads.lock().unwrap().push("voice");
    }

    fn synthesize(
        &self,
        _dir: &Path,
        _voice: &VoiceSpec,
        text: &str,
    ) -> Result<SynthesizedAudio, DaemonError> {
        if self
            .permanent_broken
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            self.failed_calls.lock().unwrap().push(text.to_string());
            return Err(super::refuse(
                "voice_model_missing",
                "The local voice model is not downloaded. Download it, then try again.",
                false,
            ));
        }
        if self.broken.load(std::sync::atomic::Ordering::SeqCst) {
            self.failed_calls.lock().unwrap().push(text.to_string());
            return Err(super::refuse(
                "calls_tts_failed",
                "the voice is temporarily unavailable",
                true,
            ));
        }
        self.calls.lock().unwrap().push(text.to_string());
        let held = self.held.lock().unwrap().take_if(|(held, _)| held == text);
        if let Some((_, release)) = held {
            let _ = release.recv();
        }
        let mut pcm = Vec::with_capacity(TTS_SAMPLES * 2);
        for i in 0..TTS_SAMPLES {
            let sample = ((i as i32 * 131) % 8000 - 4000) as i16;
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
        Ok(SynthesizedAudio {
            pcm,
            sample_rate_hz: 16_000,
        })
    }

    fn release(&self) {}
}

/// Writes 16 kHz mono s16le PCM as a WAV file, so a test keeps what the caller heard as a recording.
pub fn write_wav(path: &Path, pcm: &[u8]) {
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&32_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(pcm);
    std::fs::write(path, wav).unwrap();
}
