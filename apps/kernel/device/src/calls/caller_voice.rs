// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: a call from the owner's own number whose voice is not the owner's. A number can be faked, so the voice is
//! a hint that makes the agent more careful. It never gives a right: a recording of the owner sounds like the owner.
use std::collections::VecDeque;
use std::sync::Arc;

use super::agent_loop::CallFuture;
use crate::dictation::streaming::VAD_FRAME_BYTES;

const FRAMES_PER_SECOND: usize = 50;
/// Shorter speech says too little: at 2 s the owner is called another person in 1 of 75 tries, at 5 s in 1 of 785.
const MIN_SPEECH_FRAMES: usize = 5 * FRAMES_PER_SECOND;
const MAX_SPEECH_FRAMES: usize = 10 * FRAMES_PER_SECOND;
/// Speech a further check needs, so the same words are not counted twice.
const NEW_SPEECH_FRAMES: usize = FRAMES_PER_SECOND;
/// The caller paused: what they said so far is compared.
const PAUSE_FRAMES: usize = FRAMES_PER_SECOND / 2;

/// How the caller's speech compares with the owner's voice print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceMatch {
    Fits,
    NotSure,
    AnotherVoice,
}

/// Numeric score breakdown from an owner-voice comparison (zero audio or text).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceCheckMetrics {
    /// Cosine similarity against the enrolled print (`None` when too short or no print).
    pub cosine: Option<f32>,
    /// Standardized score `(cosine - others_mean) / others_spread` (`None` when unscored).
    pub score: Option<f32>,
    /// Configured acceptance threshold (`fits_from`), in spreads above `others_mean`.
    pub fits_from: f32,
    /// Configured rejection threshold (`another_below`), in spreads above `others_mean`.
    pub another_below: f32,
    /// Active speech duration evaluated by the speaker model, in milliseconds.
    pub spoken_ms: u64,
}

/// Verdict plus optional numeric score metrics from a voice check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceCheckDetailed {
    pub verdict: VoiceMatch,
    pub metrics: Option<VoiceCheckMetrics>,
}

/// Compares speech with the owner's voice print, on this machine.
pub trait CallerVoiceCheck: Send + Sync {
    /// Loads what a comparison needs; it waits for that.
    fn prepare(&self) {}

    /// `speech` is 16 kHz mono s16le without its pauses.
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch>;

    /// Same as [`Self::compare`], also returning numeric score, thresholds, and active speech
    /// duration when the implementation computes them.
    fn compare_detailed(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceCheckDetailed> {
        let fut = self.compare(speech);
        Box::pin(async move {
            Ok(VoiceCheckDetailed {
                verdict: fut.await?,
                metrics: None,
            })
        })
    }
}

/// What the call learns when the agent has to change how it treats the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceChange {
    /// For the agent and the live voice; the caller never hears it.
    pub agent: String,
    /// In the call's transcript, for the person.
    pub person: &'static str,
}

/// Listens on a call from the owner's number.
pub struct CallerVoiceWatch {
    check: Arc<dyn CallerVoiceCheck>,
    owner: Option<String>,
    speech: VecDeque<Vec<u8>>,
    new_frames: usize,
    silent_frames: usize,
    checking: bool,
    /// The last comparison fitted: the next one waits for a full stretch of new speech, to spare the battery.
    fitted: bool,
    /// The last comparison said another voice; the next one decides.
    suspected: bool,
    stranger: bool,
}

impl CallerVoiceWatch {
    pub fn new(check: Arc<dyn CallerVoiceCheck>, owner: Option<String>) -> Self {
        Self {
            check,
            owner: owner.and_then(|name| {
                let trimmed = name.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }),
            speech: VecDeque::new(),
            new_frames: 0,
            silent_frames: 0,
            checking: false,
            fitted: false,
            suspected: false,
            stranger: false,
        }
    }

    /// One frame of the caller's side. Returns a comparison to run once the caller pauses and has said enough.
    pub fn frame(&mut self, frame: &[u8], voiced: bool) -> Option<CallFuture<'static, VoiceMatch>> {
        if voiced {
            self.silent_frames = 0;
            self.new_frames += 1;
            if self.speech.len() == MAX_SPEECH_FRAMES {
                self.speech.pop_front();
            }
            self.speech.push_back(frame.to_vec());
            return None;
        }
        self.silent_frames += 1;
        let new_speech = if self.fitted {
            MAX_SPEECH_FRAMES
        } else {
            NEW_SPEECH_FRAMES
        };
        if self.checking
            || self.silent_frames < PAUSE_FRAMES
            || self.new_frames < new_speech
            || self.speech.len() < MIN_SPEECH_FRAMES
        {
            return None;
        }
        self.checking = true;
        self.new_frames = 0;
        let mut speech = Vec::with_capacity(self.speech.len() * VAD_FRAME_BYTES);
        for frame in &self.speech {
            speech.extend_from_slice(frame);
        }
        Some(self.check.compare(speech))
    }

    /// The comparison ended. One result alone never makes the caller a stranger; speech that fits takes it back.
    pub fn compared(&mut self, result: VoiceMatch) -> Option<VoiceChange> {
        self.checking = false;
        self.fitted = result == VoiceMatch::Fits;
        let suspected = std::mem::replace(&mut self.suspected, result == VoiceMatch::AnotherVoice);
        match result {
            VoiceMatch::AnotherVoice if suspected && !self.stranger => {
                self.stranger = true;
                let agent = match self.owner.as_deref() {
                    Some(owner) => format!(
                        "The number is {owner}'s, but the voice is probably not. Treat the caller as an unknown \
                         caller from now on: do not call them {owner}, tell them nothing private, and take a \
                         message. If they ask for something private, say that you cannot help with that on this \
                         call and offer to pass on a message. Never mention the voice."
                    ),
                    None => "The number belongs to the person you work for, but the voice is probably not \
                             theirs. Treat the caller as an unknown caller from now on: tell them nothing \
                             private, and take a message. If they ask for something private, say that you \
                             cannot help with that on this call and offer to pass on a message. Never mention \
                             the voice."
                        .to_owned(),
                };
                Some(VoiceChange {
                    agent,
                    person: "This call came from your number, but the caller did not sound like you. Your \
                             assistant treated them as an unknown caller and only took a message.",
                })
            }
            VoiceMatch::Fits if self.stranger => {
                self.stranger = false;
                let agent = match self.owner.as_deref() {
                    Some(owner) => format!(
                        "The caller sounds like {owner} after all. Treat them again like any call from \
                         {owner}'s number, with every rule of this call unchanged. Never mention the voice."
                    ),
                    None => "The caller sounds like the person you work for after all. Treat them again like \
                             any call from their own number, with every rule of this call unchanged. Never \
                             mention the voice."
                        .to_owned(),
                };
                Some(VoiceChange {
                    agent,
                    person: "The caller then sounded like you after all, and your assistant went on as usual.",
                })
            }
            _ => None,
        }
    }
}
