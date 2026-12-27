// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: the owner's voice print, off until the owner records one. It is personal data: one private file per
//! owner in this machine's own state, never copied to another machine, never in an answer, a log or a diagnostic
//! file, and deleting it removes the file. Speech is only ever held in memory.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{ZeroizeOnDrop, Zeroizing};

use super::agent_loop::CallFuture;
use super::caller_voice::{CallerVoiceCheck, VoiceCheckDetailed, VoiceCheckMetrics, VoiceMatch};
use super::refuse;
use crate::error::DaemonError;
use crate::phone_cores::SpeechCores;
use crate::runtime::bounded_process::BoundedChildExt as _;
use crate::voice::catalog::FileSpec;

const SCHEMA: u32 = 1;
const VECTOR: usize = 192;
const SAMPLE_RATE: usize = 16_000;
/// Speech a print is made of, in 5 s pieces (same length a call compares).
/// Settings records 30 s of wall time (`ENOUGH_SECONDS = 30`): `MIN_PIECES = 4` (20 s active speech)
/// preserves the 10 s pause buffer so natural pauses never fail enrollment, while `MAX_PIECES = 6`
/// uses every full 5 s piece that fits in the recording (4, 5, or 6) instead of discarding seconds 20..30.
const PIECE: usize = 5 * SAMPLE_RATE;
const MIN_PIECES: usize = 4;
const MAX_PIECES: usize = 6;
/// How similar other people's voices on a call are to a print (mean, spread), and the two lines in spreads above that
/// mean. All four were chosen on one set of open recordings. On another set, with 10 s of speech, the owner was called
/// another voice in 1 of 879 tries. Speech from another day did not fit in 32 of 219 tries, so "not sure" is normal.
/// Another voice was noticed in 83 of 100 tries and fitted in 149 of 107,287.
const CALL: Lines = Lines {
    others_mean: 0.233_43,
    others_spread: 0.116_405,
    fits_from: 3.602,
    another_below: 1.359,
};
/// The same for one sentence into this machine's own microphone, which can be shorter than 2 s. Only "fits" counts there.
/// Chosen on open recordings; to be set again by the owner's own numbers from the phone before this goes out.
const MICROPHONE: Lines = Lines {
    others_mean: 0.163_4,
    others_spread: 0.118_7,
    fits_from: 3.0,
    another_below: 3.0,
};
/// Wake-word-only ("Hey phone") gate calibrated on 226 real speakers (`REAL_100SPK_PROOF.md`).
/// Scores in `[another_below, fits_from)` return `NotSure` so `wake_word.rs` checks up to `0.5 s`
/// of immediately following speech in memory. Dictation (`MICROPHONE`) and calls (`CALL`) stay untouched.
const WAKE_WORD: Lines = Lines {
    others_mean: 0.163_4,
    others_spread: 0.118_7,
    fits_from: 2.8,
    another_below: 1.0,
};
/// The model takes 10 s at once.
const LONGEST: usize = 10 * SAMPLE_RATE;
/// Less than this says nothing about a voice.
const SHORTEST: usize = SAMPLE_RATE / 2;

/// 3D-Speaker CAM++ (Apache-2.0), as published for sherpa-onnx.
fn model_spec() -> FileSpec {
    FileSpec {
        file_name: "campplus-zh-en-16k.onnx".into(),
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/\
              3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx"
            .into(),
        sha256: "53cab20ba8f2eb2f6e2d89ecc18e88ef3222169b61b4419cbc13666744a4574b".into(),
        size_bytes: 28_281_165,
    }
}

#[derive(Clone, Copy)]
struct Lines {
    others_mean: f32,
    others_spread: f32,
    fits_from: f32,
    another_below: f32,
}

/// Turns up to 10 s of speech into a voice print, on this machine.
pub trait VoiceModel: Send + Sync {
    /// Loads it, so that the first check does not wait. A failure shows with that check.
    fn prepare(&self, _model: &Path) {}
    /// `microphone`: the speech comes from this machine's own microphone and is to be recognised on calls.
    fn vector(
        &self,
        model: &Path,
        speech: &[f32],
        microphone: bool,
    ) -> Result<Zeroizing<Vec<f32>>, String>;
    /// Enrollment vector averaging dry microphone speech with far-field room responses (near + far print).
    fn vector_for_enrollment(
        &self,
        model: &Path,
        speech: &[f32],
    ) -> Result<Zeroizing<Vec<f32>>, String> {
        self.vector(model, speech, true)
    }
    fn release(&self);
}

/// The stored print. It has no `Debug`, so it cannot end up in a log line.
#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
struct Print {
    schema: u32,
    model_sha256: String,
    recorded_at_ms: u64,
    call: Vec<f32>,
}

pub struct OwnerVoice {
    dir: PathBuf,
    model: Arc<dyn VoiceModel>,
    model_file: FileSpec,
    /// Recording and deleting never overlap, so a print cannot come back after its deletion.
    writing: Mutex<()>,
    uses: AtomicU64,
    rest: crate::speech_rest::ModelRest,
}

impl OwnerVoice {
    /// `state_root` is the kernel's private state. `None` without the phone's speech runtime.
    pub fn for_phone(state_root: &Path) -> Option<Arc<Self>> {
        let runtime = crate::dictation::phone_runtime(state_root)?;
        Some(Self::with_model(
            state_root,
            Arc::new(LocalModel {
                runtime,
                cores: SpeechCores::default(),
                worker: Mutex::new(None),
            }),
            model_spec(),
        ))
    }

    pub fn with_model(
        state_root: &Path,
        model: Arc<dyn VoiceModel>,
        model_file: FileSpec,
    ) -> Arc<Self> {
        Arc::new(Self {
            dir: state_root.join("owner-voice"),
            model,
            model_file,
            writing: Mutex::new(()),
            uses: AtomicU64::new(0),
            rest: Default::default(),
        })
    }

    /// How long the model stays loaded.
    #[cfg(any(
        any(test, feature = "test-support"),
        all(target_os = "linux", not(chariox_device_unsupported))
    ))]
    pub fn rest(&self) -> &crate::speech_rest::ModelRest {
        &self.rest
    }

    fn model_path(&self) -> PathBuf {
        self.dir.join(&self.model_file.file_name)
    }

    fn prints(&self) -> PathBuf {
        self.dir.join("prints")
    }

    fn print_path(&self, owner: &str) -> PathBuf {
        let name = format!("{:x}.json", Sha256::digest(owner.as_bytes()));
        self.prints().join(name)
    }

    fn write_lock(&self) -> MutexGuard<'_, ()> {
        self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn model_ready(&self) -> bool {
        std::fs::metadata(self.model_path())
            .is_ok_and(|file| file.is_file() && file.len() == self.model_file.size_bytes)
    }

    pub fn model_size_bytes(&self) -> u64 {
        self.model_file.size_bytes
    }

    /// Fetches the 28 MB model once; the file is checked before it is used.
    pub fn install_model(&self) -> Result<(), DaemonError> {
        self.install_model_with_progress(&AtomicU64::new(0))
    }

    /// Fetches the 28 MB model once, advancing cumulative downloaded bytes in `downloaded`.
    pub fn install_model_with_progress(&self, downloaded: &AtomicU64) -> Result<(), DaemonError> {
        let base = downloaded.load(Ordering::Relaxed);
        if self.model_ready() {
            downloaded.store(
                base.saturating_add(self.model_file.size_bytes),
                Ordering::Relaxed,
            );
            return Ok(());
        }
        crate::voice::download::download_file(
            &self.model_file,
            &self.model_path(),
            downloaded,
            base,
        )
        .map_err(|message| refuse("owner_voice_download_failed", message, true))?;
        downloaded.store(
            base.saturating_add(self.model_file.size_bytes),
            Ordering::Relaxed,
        );
        Ok(())
    }

    pub fn has_print(&self, owner: &str) -> bool {
        self.load(owner).is_some()
    }

    pub fn status(&self, owner: &str) -> crate::voice::OwnerVoiceStatus {
        crate::voice::OwnerVoiceStatus {
            recorded_at_ms: self.load(owner).map(|print| print.recorded_at_ms),
        }
    }

    /// Records the owner's voice from the machine's own microphone, off the async threads; fetches the model first.
    pub async fn set_up(
        self: &Arc<Self>,
        owner: &str,
        recording: Vec<u8>,
    ) -> Result<(), DaemonError> {
        let (voice, owner) = (Arc::clone(self), owner.to_string());
        let recorded = tokio::task::spawn_blocking(move || {
            let recording = Zeroizing::new(recording);
            voice.install_model()?;
            voice.record(&owner, &recording)
        })
        .await
        .map_err(|error| refuse("owner_voice_check_failed", error.to_string(), true))?;
        self.release_when_idle();
        recorded
    }

    /// A print of another model or a damaged one counts as none: the owner records again.
    fn load(&self, owner: &str) -> Option<Print> {
        let bytes = Zeroizing::new(std::fs::read(self.print_path(owner)).ok()?);
        serde_json::from_slice::<Print>(&bytes).ok().filter(|p| {
            p.schema == SCHEMA && p.model_sha256 == self.model_file.sha256 && p.call.len() == VECTOR
        })
    }

    /// Records the owner's voice print from 16 kHz mono s16le speech of the machine's own microphone.
    pub fn record(&self, owner: &str, recording: &[u8]) -> Result<(), DaemonError> {
        let speech = spoken(recording);
        if speech.len() < MIN_PIECES * PIECE {
            return Err(refuse(
                "owner_voice_too_short",
                format!(
                    "Only {} seconds of speech were heard; {} are needed. Read the text again, close to the microphone.",
                    speech.len() / SAMPLE_RATE,
                    MIN_PIECES * PIECE / SAMPLE_RATE
                ),
                true,
            ));
        }
        let _writing = self.write_lock();
        let pieces = speech
            .as_chunks::<PIECE>()
            .0
            .iter()
            .take(MAX_PIECES)
            .map(|piece| self.vector_for_enrollment(piece))
            .collect::<Result<Vec<_>, _>>()?;
        for (at, piece) in pieces.iter().enumerate() {
            let rest = pieces.iter().enumerate().filter(|(i, _)| *i != at);
            if compare(&mean(rest.map(|(_, p)| p)), piece, &CALL) != VoiceMatch::Fits {
                return Err(refuse(
                    "owner_voice_unclear",
                    "The recording does not sound like one person all the way. Record it again in a quiet place, alone.",
                    true,
                ));
            }
        }
        let print = Print {
            schema: SCHEMA,
            model_sha256: self.model_file.sha256.clone(),
            recorded_at_ms: crate::session::unix_epoch_ms(),
            call: mean(pieces.iter()).to_vec(),
        };
        let bytes = serde_json::to_vec(&print).map(Zeroizing::new);
        bytes
            .map_err(std::io::Error::other)
            .and_then(|bytes| crate::config::write_private_file(&self.print_path(owner), &bytes))
            .map_err(|error| {
                refuse(
                    "owner_voice_not_saved",
                    format!("Your voice could not be saved: {error}."),
                    true,
                )
            })
    }

    /// Removes the owner's print; calls that run already stop comparing. The last one takes the model with it.
    pub fn delete(&self, owner: &str) -> Result<(), DaemonError> {
        let _writing = self.write_lock();
        self.remove(owner).map_err(|error| {
            refuse(
                "owner_voice_not_deleted",
                format!("Your voice could not be deleted: {error}. Try again."),
                true,
            )
        })
    }

    fn remove(&self, owner: &str) -> std::io::Result<()> {
        let path = self.print_path(owner);
        let entries = match std::fs::read_dir(self.prints()) {
            Ok(entries) => entries.collect::<Result<Vec<_>, _>>()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        let mut others = false;
        for entry in entries {
            // Also what an interrupted save left behind, whoever's it was: no save runs now.
            let leftover = entry.path().extension().is_some_and(|end| end == "tmp");
            if leftover || entry.path() == path {
                std::fs::remove_file(entry.path())?;
            } else {
                others = true;
            }
        }
        if others {
            return std::fs::File::open(self.prints())?.sync_all();
        }
        self.model.release();
        match std::fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        match self.dir.parent().map(std::fs::File::open) {
            Some(Ok(parent)) => parent.sync_all(),
            _ => Ok(()),
        }
    }

    /// The check for a call from this owner's number; `None` keeps the check off.
    pub fn check_for(self: &Arc<Self>, owner: &str) -> Option<Arc<dyn CallerVoiceCheck>> {
        (self.model_ready() && self.has_print(owner)).then(|| {
            Arc::new(OwnerCheck {
                voice: Arc::clone(self),
                owner: owner.to_string(),
                mode: CheckMode::Call,
            }) as Arc<dyn CallerVoiceCheck>
        })
    }

    /// The check for what this machine's own microphone hears (dictation / double-press);
    /// `None` until the owner recorded their voice. It loads nothing: the words come first (`load_in_order`).
    pub fn check_for_microphone(
        self: &Arc<Self>,
        owner: &str,
    ) -> Option<Arc<dyn CallerVoiceCheck>> {
        if !self.model_ready() || !self.has_print(owner) {
            return None;
        }
        Some(Arc::new(OwnerCheck {
            voice: Arc::clone(self),
            owner: owner.to_string(),
            mode: CheckMode::Microphone,
        }))
    }

    /// Wake-word-only check ("Hey phone", `WAKE_WORD` 2.8 / 1.0) so `NotSure` triggers an in-memory
    /// `0.5 s` follow-up check without touching dictation (`MICROPHONE`) or calls (`CALL`).
    pub fn check_for_wake_word(self: &Arc<Self>, owner: &str) -> Option<Arc<dyn CallerVoiceCheck>> {
        if !self.model_ready() || !self.has_print(owner) {
            return None;
        }
        Some(Arc::new(OwnerCheck {
            voice: Arc::clone(self),
            owner: owner.to_string(),
            mode: CheckMode::WakeWord,
        }))
    }

    /// Segment-level dictation filter check (`another_below = 1.0` spreads above strangers):
    /// returns `VoiceMatch::AnotherVoice` only for speech that is surely not the owner while
    /// returning `Fits` / `NotSure` for the owner so the owner's sentence is never cut.
    pub fn check_for_dictation_filter(
        self: &Arc<Self>,
        owner: &str,
    ) -> Option<Arc<dyn CallerVoiceCheck>> {
        self.check_for_wake_word(owner)
    }

    fn vector(&self, speech: &[f32], microphone: bool) -> Result<Zeroizing<Vec<f32>>, DaemonError> {
        self.uses.fetch_add(1, Ordering::SeqCst);
        let vector = self
            .model
            .vector(&self.model_path(), speech, microphone)
            .and_then(|vector| {
                let usable = vector.len() == VECTOR && vector.iter().all(|value| value.is_finite());
                usable
                    .then_some(vector)
                    .ok_or_else(|| "The voice check gave no usable answer.".to_string())
            });
        vector.map_err(|message| refuse("owner_voice_check_failed", message, true))
    }

    fn vector_for_enrollment(&self, speech: &[f32]) -> Result<Zeroizing<Vec<f32>>, DaemonError> {
        self.uses.fetch_add(1, Ordering::SeqCst);
        let vector = self
            .model
            .vector_for_enrollment(&self.model_path(), speech)
            .and_then(|vector| {
                let usable = vector.len() == VECTOR && vector.iter().all(|value| value.is_finite());
                usable
                    .then_some(vector)
                    .ok_or_else(|| "The voice check gave no usable answer.".to_string())
            });
        vector.map_err(|message| refuse("owner_voice_check_failed", message, true))
    }

    /// Gives the model's memory back once no call used it for a while.
    fn release_when_idle(self: &Arc<Self>) {
        let latest = self.uses.load(Ordering::SeqCst);
        let voice = Arc::clone(self);
        tokio::spawn(async move {
            let unused = || voice.uses.load(Ordering::SeqCst) == latest;
            if voice.rest.is_over(unused).await {
                let _ = tokio::task::spawn_blocking(move || voice.model.release()).await;
            }
        });
    }
}

#[derive(Clone, Copy)]
enum CheckMode {
    Call,
    Microphone,
    WakeWord,
}

impl CheckMode {
    fn is_microphone(self) -> bool {
        matches!(self, Self::Microphone | Self::WakeWord)
    }

    fn lines(self) -> &'static Lines {
        match self {
            Self::Call => &CALL,
            Self::Microphone => &MICROPHONE,
            Self::WakeWord => &WAKE_WORD,
        }
    }
}

struct OwnerCheck {
    voice: Arc<OwnerVoice>,
    owner: String,
    mode: CheckMode,
}

impl CallerVoiceCheck for OwnerCheck {
    fn prepare(&self) {
        if self.voice.has_print(&self.owner) {
            self.voice.uses.fetch_add(1, Ordering::SeqCst);
            self.voice.model.prepare(&self.voice.model_path());
            // Perhaps nobody speaks, and nothing is compared.
            self.voice.release_when_idle();
        }
    }

    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        let fut = self.compare_detailed(speech);
        Box::pin(async move { Ok(fut.await?.verdict) })
    }

    fn compare_detailed(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceCheckDetailed> {
        let (voice, owner) = (Arc::clone(&self.voice), self.owner.clone());
        let mode = self.mode;
        let microphone = mode.is_microphone();
        Box::pin(async move {
            let checked = Arc::clone(&voice);
            let result = tokio::task::spawn_blocking(move || {
                let lines = mode.lines();
                if !checked.has_print(&owner) {
                    return Ok(VoiceCheckDetailed {
                        verdict: VoiceMatch::NotSure,
                        metrics: Some(VoiceCheckMetrics {
                            cosine: None,
                            score: None,
                            fits_from: lines.fits_from,
                            another_below: lines.another_below,
                            spoken_ms: 0,
                        }),
                    });
                }
                let speech = Zeroizing::new(speech);
                let said = if microphone {
                    spoken(&speech)
                } else {
                    samples(&speech)
                };
                let spoken_ms = (said.len() as u64).saturating_mul(1000) / (SAMPLE_RATE as u64);
                if microphone && said.len() < SHORTEST {
                    return Ok(VoiceCheckDetailed {
                        verdict: VoiceMatch::NotSure,
                        metrics: Some(VoiceCheckMetrics {
                            cosine: None,
                            score: None,
                            fits_from: lines.fits_from,
                            another_below: lines.another_below,
                            spoken_ms,
                        }),
                    });
                }
                let heard = checked.vector(&said[..said.len().min(LONGEST)], microphone)?;
                // Read only now: a print deleted meanwhile decides nothing any more.
                Ok(match checked.load(&owner) {
                    None => VoiceCheckDetailed {
                        verdict: VoiceMatch::NotSure,
                        metrics: Some(VoiceCheckMetrics {
                            cosine: None,
                            score: None,
                            fits_from: lines.fits_from,
                            another_below: lines.another_below,
                            spoken_ms,
                        }),
                    },
                    Some(print) => {
                        let (verdict, cosine, score) =
                            compare_with_scores(&print.call, &heard, lines);
                        VoiceCheckDetailed {
                            verdict,
                            metrics: Some(VoiceCheckMetrics {
                                cosine: Some(cosine),
                                score: Some(score),
                                fits_from: lines.fits_from,
                                another_below: lines.another_below,
                                spoken_ms,
                            }),
                        }
                    }
                })
            })
            .await
            .map_err(|error| refuse("owner_voice_check_failed", error.to_string(), true))?;
            voice.release_when_idle();
            result
        })
    }
}

fn compare_with_scores(print: &[f32], heard: &[f32], lines: &Lines) -> (VoiceMatch, f32, f32) {
    let similarity: f32 = print.iter().zip(heard).map(|(a, b)| a * b).sum();
    let above_others = (similarity - lines.others_mean) / lines.others_spread;
    let verdict = if above_others >= lines.fits_from {
        VoiceMatch::Fits
    } else if above_others < lines.another_below {
        VoiceMatch::AnotherVoice
    } else {
        VoiceMatch::NotSure
    };
    (verdict, similarity, above_others)
}

fn compare(print: &[f32], heard: &[f32], lines: &Lines) -> VoiceMatch {
    compare_with_scores(print, heard, lines).0
}

/// The direction the pieces have in common, of length 1.
fn mean<'a>(pieces: impl Iterator<Item = &'a Zeroizing<Vec<f32>>>) -> Zeroizing<Vec<f32>> {
    let mut sum = Zeroizing::new(vec![0.0_f32; VECTOR]);
    for piece in pieces {
        for (total, value) in sum.iter_mut().zip(piece.iter()) {
            *total += value;
        }
    }
    let length = sum.iter().map(|value| value * value).sum::<f32>().sqrt();
    for value in sum.iter_mut() {
        *value /= length.max(f32::EPSILON);
    }
    sum
}

fn samples(pcm: &[u8]) -> Zeroizing<Vec<f32>> {
    let to_f32 = |pair: &[u8; 2]| f32::from(i16::from_le_bytes(*pair)) / 32768.0;
    Zeroizing::new(pcm.as_chunks().0.iter().map(to_f32).collect())
}

/// The recording without its pauses: 20 ms pieces within 35 dB of its loud parts, and 100 ms around them.
fn spoken(pcm: &[u8]) -> Zeroizing<Vec<f32>> {
    const FRAME: usize = SAMPLE_RATE / 50;
    const AROUND: usize = 5;
    let all = samples(pcm);
    let levels: Vec<f32> = all
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|frame| {
            let power = frame.iter().map(|s| s * s).sum::<f32>() / FRAME as f32;
            10.0 * (power + 1e-9).log10()
        })
        .collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted.get(sorted.len() * 95 / 100).copied().unwrap_or(0.0);
    let line = (loud - 35.0).max(-60.0);
    let kept = levels.iter().enumerate().filter(|(at, _)| {
        let near = at.saturating_sub(AROUND)..(at + AROUND + 1).min(levels.len());
        levels[near].iter().any(|level| *level > line)
    });
    Zeroizing::new(
        kept.flat_map(|(at, _)| all[at * FRAME..(at + 1) * FRAME].iter().copied())
            .collect(),
    )
}

/// The model in its own process on the phone's speech runtime.
struct LocalModel {
    runtime: PathBuf,
    cores: SpeechCores,
    worker: Mutex<Option<Worker>>,
}

struct Worker {
    child: Child,
    answers: ChildStdout,
}

impl Worker {
    /// Returns once the model is loaded.
    fn start(runtime: &Path, model: &Path, cores: &SpeechCores) -> std::io::Result<Self> {
        let _turn = cores.loading_turn();
        let mut command: Command = crate::process_spawn::command("/usr/bin/python3");
        let mut child = command
            .env_clear()
            .env("OPENBLAS_NUM_THREADS", "1")
            .env("LD_LIBRARY_PATH", runtime.join("sherpa_onnx/lib"))
            .args(["-I", "-S", "-B", "-c", include_str!("owner_voice.py")])
            .arg(model)
            .arg(runtime)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        cores.hold(child.id());
        let answers = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no answer pipe"))?;
        let mut worker = Self { child, answers };
        worker.answers.read_exact(&mut [0])?;
        Ok(worker)
    }

    fn vector_mode(&mut self, speech: &[f32], mode: u32) -> std::io::Result<Zeroizing<Vec<f32>>> {
        let requests = self
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| std::io::Error::other("no request pipe"))?;
        let audio: Zeroizing<Vec<u8>> =
            Zeroizing::new(speech.iter().flat_map(|s| s.to_le_bytes()).collect());
        requests.write_all(&(audio.len() as u32).to_le_bytes())?;
        requests.write_all(&mode.to_le_bytes())?;
        requests.write_all(&audio)?;
        requests.flush()?;
        let mut answer = Zeroizing::new([0_u8; VECTOR * 4]);
        self.answers.read_exact(&mut *answer)?;
        let value = |bytes: &[u8; 4]| f32::from_le_bytes(*bytes);
        Ok(Zeroizing::new(
            answer.as_chunks().0.iter().map(value).collect(),
        ))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.bounded_wait();
    }
}

impl LocalModel {
    fn vector_with_mode(
        &self,
        model: &Path,
        speech: &[f32],
        mode: u32,
    ) -> Result<Zeroizing<Vec<f32>>, String> {
        let mut slot = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        // Taken out while it works: a worker that failed once is not used again.
        let worker = slot
            .take()
            .map_or_else(|| Worker::start(&self.runtime, model, &self.cores), Ok);
        let answered = worker.and_then(|mut worker| {
            let vector = worker.vector_mode(speech, mode)?;
            Ok((worker, vector))
        });
        let (worker, vector) =
            answered.map_err(|error| format!("The voice check stopped ({error})."))?;
        *slot = Some(worker);
        Ok(vector)
    }
}

impl VoiceModel for LocalModel {
    fn prepare(&self, model: &Path) {
        let mut slot = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Worker::start(&self.runtime, model, &self.cores).ok();
        }
    }

    fn vector(
        &self,
        model: &Path,
        speech: &[f32],
        microphone: bool,
    ) -> Result<Zeroizing<Vec<f32>>, String> {
        self.vector_with_mode(model, speech, u32::from(microphone))
    }

    fn vector_for_enrollment(
        &self,
        model: &Path,
        speech: &[f32],
    ) -> Result<Zeroizing<Vec<f32>>, String> {
        self.vector_with_mode(model, speech, 2)
    }

    fn release(&self) {
        self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

#[cfg(test)]
mod row_1409_wake_word_lines_tests {
    use super::*;

    fn vector_with_cosine(cos: f32) -> Vec<f32> {
        let mut v = vec![0.0_f32; VECTOR];
        v[0] = cos;
        v[1] = (1.0 - cos * cos).max(0.0).sqrt();
        v
    }

    #[test]
    fn row_1409_wake_word_lines_leave_dictation_and_calls_untouched() {
        // Dictation (MICROPHONE) and calls (CALL) thresholds stay strictly unchanged.
        assert_eq!(CALL.others_mean, 0.233_43);
        assert_eq!(CALL.others_spread, 0.116_405);
        assert_eq!(CALL.fits_from, 3.602);
        assert_eq!(CALL.another_below, 1.359);

        assert_eq!(MICROPHONE.others_mean, 0.163_4);
        assert_eq!(MICROPHONE.others_spread, 0.118_7);
        assert_eq!(MICROPHONE.fits_from, 3.0);
        assert_eq!(MICROPHONE.another_below, 3.0);

        // Wake-word-only gate: fits_from 2.8, another_below 1.0.
        assert_eq!(WAKE_WORD.others_mean, 0.163_4);
        assert_eq!(WAKE_WORD.others_spread, 0.118_7);
        assert_eq!(WAKE_WORD.fits_from, 2.8);
        assert_eq!(WAKE_WORD.another_below, 1.0);

        let print = vector_with_cosine(1.0);

        // z = 2.85 -> Fits for WAKE_WORD, still AnotherVoice for dictation (MICROPHONE).
        let at_285 = vector_with_cosine(WAKE_WORD.others_mean + 2.85 * WAKE_WORD.others_spread);
        assert_eq!(compare(&print, &at_285, &WAKE_WORD), VoiceMatch::Fits);
        assert_eq!(
            compare(&print, &at_285, &MICROPHONE),
            VoiceMatch::AnotherVoice
        );

        // z = 2.0 -> NotSure for WAKE_WORD (triggers 0.5 s follow-up), AnotherVoice for dictation.
        let at_200 = vector_with_cosine(WAKE_WORD.others_mean + 2.0 * WAKE_WORD.others_spread);
        assert_eq!(compare(&print, &at_200, &WAKE_WORD), VoiceMatch::NotSure);
        assert_eq!(
            compare(&print, &at_200, &MICROPHONE),
            VoiceMatch::AnotherVoice
        );

        // z = 0.8 -> AnotherVoice for WAKE_WORD (rejected immediately without follow-up).
        let at_080 = vector_with_cosine(WAKE_WORD.others_mean + 0.8 * WAKE_WORD.others_spread);
        assert_eq!(
            compare(&print, &at_080, &WAKE_WORD),
            VoiceMatch::AnotherVoice
        );
    }

    #[test]
    fn row_1409_enrollment_uses_all_pieces_that_fit_up_to_six() {
        use super::super::owner_voice_fixture::{put_model, speech, test_service};
        let state = tempfile::tempdir().unwrap();
        put_model(state.path());
        let (voice, model) = test_service(state.path());

        // Under 20 s of active speech is still rejected (preserves the 10 s pause buffer in 30 s Settings).
        let short_err = voice
            .record("owner-30s", &speech(19, false))
            .unwrap_err()
            .to_string();
        assert!(
            short_err.contains("20 are needed"),
            "expected 20 s active-speech minimum, got: {short_err}"
        );

        // Piece 5 (seconds 20..25) must be embedded and verified when present, not dropped.
        let mut mixed = speech(20, false);
        mixed.extend(speech(5, true));
        let mixed_err = voice.record("owner-30s", &mixed).unwrap_err().to_string();
        assert!(
            mixed_err.contains("one person"),
            "piece 5 must be checked when present, got: {mixed_err}"
        );
        assert!(!voice.has_print("owner-30s"));

        // Clean 21 s embeds 4 pieces (typical 30 s wall-clock with pauses).
        let before = model.loaded.load(Ordering::SeqCst);
        voice.record("owner-21s", &speech(21, false)).unwrap();
        assert_eq!(model.loaded.load(Ordering::SeqCst) - before, 4);

        // Clean 26 s embeds all 5 pieces that fit in 30 s wall-clock.
        let before = model.loaded.load(Ordering::SeqCst);
        voice.record("owner-26s", &speech(26, false)).unwrap();
        assert_eq!(model.loaded.load(Ordering::SeqCst) - before, 5);

        // Clean 31 s embeds up to MAX_PIECES = 6 pieces.
        let before = model.loaded.load(Ordering::SeqCst);
        voice.record("owner-31s", &speech(31, false)).unwrap();
        assert_eq!(model.loaded.load(Ordering::SeqCst) - before, 6);
        assert!(voice.has_print("owner-31s"));
    }

    #[tokio::test]
    async fn row_2593_compare_detailed_reports_numeric_score_thresholds_and_spoken_ms() {
        use super::super::owner_voice_fixture::{put_model, speech, test_service};
        let state = tempfile::tempdir().unwrap();
        put_model(state.path());
        let (voice, _model) = test_service(state.path());
        voice.record("owner", &speech(21, false)).unwrap();

        let check = voice.check_for_wake_word("owner").expect("wake check");
        let owner_res = check.compare_detailed(speech(2, false)).await.unwrap();
        assert_eq!(owner_res.verdict, VoiceMatch::Fits);
        let owner_m = owner_res.metrics.expect("metrics present on Fits");
        assert!(owner_m.cosine.unwrap() > 0.9);
        assert!(owner_m.score.unwrap() > WAKE_WORD.fits_from);
        assert_eq!(owner_m.fits_from, WAKE_WORD.fits_from);
        assert_eq!(owner_m.another_below, WAKE_WORD.another_below);
        assert!(owner_m.spoken_ms >= 1_500);

        let stranger_res = check.compare_detailed(speech(2, true)).await.unwrap();
        assert_eq!(stranger_res.verdict, VoiceMatch::AnotherVoice);
        let stranger_m = stranger_res.metrics.expect("metrics present on rejection");
        assert!(stranger_m.cosine.unwrap().abs() < 0.05);
        assert!(stranger_m.score.unwrap() < WAKE_WORD.another_below);
        assert_eq!(stranger_m.fits_from, WAKE_WORD.fits_from);
        assert_eq!(stranger_m.another_below, WAKE_WORD.another_below);
    }
}
