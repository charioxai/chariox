// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1248: a voice conversation without a live voice model (no live key saved, or live voice off). It runs on the
//! same parts as a cascade call: the energy endpointer finds where the person stopped talking, the call recognizer
//! (the person's language) turns it into words, the agent answers that as the person's prompt in its pane, and the
//! person's speech output service says the answer. Noise or voices never interrupt an active
//! spoken answer; utterances heard while answering queue and are answered afterwards.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::sync::mpsc;

use super::conversation::{Captions, Shared};
use super::spoken::{prepare_spoken_text, DEFAULT_MAX_SPOKEN_CHARS};
use crate::calls::CallTranscriber;
use crate::config::UserCredentialVaultConfig;
use crate::dictation::streaming::{
    BargeInDetector, BargeInEvent, CALL_MIN_UTTERANCE_SPEECH_FRAMES,
};
use crate::local::{VoiceCaptionSpeaker, VoiceConversationState};
use crate::voice_capabilities::duplex::AgentToolInvoker;

/// Microphone frames waiting for the endpointer; a client that sends faster than this drops frames, never memory.
pub const FRAME_BACKLOG: usize = 256;
/// Speech before the endpointer's onset that still belongs to the utterance (its minimum speech frames).
const PRE_ROLL_BYTES: usize = 16_000 * 2 / 5;
/// Utterances queued while the agent finishes speaking the previous answer.
const UTTERANCE_BACKLOG: usize = 8;
/// Explicit refusal surfaced when a completed utterance arrives while the bounded backlog is full.
const UTTERANCE_BACKLOG_FULL_MESSAGE: &str =
    "Too many spoken requests are already waiting, so your latest one was not queued. Wait for the current reply to finish and say it again.";

pub struct StepByStep {
    pub transcriber: Arc<dyn CallTranscriber>,
    pub invoker: Arc<dyn AgentToolInvoker>,
    pub voice: Arc<crate::voice::VoiceService>,
    pub vault: Option<UserCredentialVaultConfig>,
    pub owner_id: String,
    pub session_id: String,
    pub agent_id: String,
}

fn emit_caption_line(
    captions: &std::sync::Mutex<Captions>,
    shared: &Shared,
    speaker: VoiceCaptionSpeaker,
    text: &str,
) {
    let event = {
        let mut guard = captions.lock().unwrap_or_else(|error| error.into_inner());
        guard.close_line();
        let event = guard.add(speaker, text);
        guard.close_line();
        event
    };
    if let Some(event) = event {
        let _ = shared.feed.send(event);
    }
}

/// Follows the person's microphone until the frames stop; returns why the conversation ended.
pub async fn run(
    parts: StepByStep,
    mut frames: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) -> String {
    let parts = Arc::new(parts);
    let mut vad = BargeInDetector::for_phone_mic();
    let mut heard: Vec<u8> = Vec::new();
    let mut speaking = false;
    let captions = Arc::new(std::sync::Mutex::new(Captions::default()));
    let overflow_refused = Arc::new(AtomicBool::new(false));
    let (utterance_tx, mut utterance_rx) = mpsc::channel::<Vec<u8>>(UTTERANCE_BACKLOG);
    let worker_parts = Arc::clone(&parts);
    let worker_shared = Arc::clone(&shared);
    let worker_captions = Arc::clone(&captions);
    let worker_overflow_refused = Arc::clone(&overflow_refused);
    let _worker = Answering(tokio::spawn(async move {
        while let Some(utterance) = utterance_rx.recv().await {
            answer(&worker_parts, &worker_shared, &worker_captions, utterance).await;
            if utterance_rx.is_empty() && worker_overflow_refused.swap(false, Ordering::SeqCst) {
                let _ = super::conversation::say(
                    &worker_parts.voice,
                    &worker_parts.owner_id,
                    UTTERANCE_BACKLOG_FULL_MESSAGE,
                    worker_parts.vault.clone(),
                    &worker_shared,
                )
                .await;
                worker_shared.set_state(VoiceConversationState::Listening);
            }
        }
    }));
    while let Some(frame) = frames.recv().await {
        for event in vad.feed_pcm_events(&frame) {
            match event {
                BargeInEvent::SpeechOnset => {
                    speaking = true;
                }
                BargeInEvent::SpeechEnded => {
                    speaking = false;
                    let utterance = std::mem::take(&mut heard);
                    let long_enough = vad.last_utterance_stats().is_none_or(|stats| {
                        stats.speech_frames >= CALL_MIN_UTTERANCE_SPEECH_FRAMES
                    });
                    if !long_enough {
                        continue;
                    }
                    match utterance_tx.try_send(utterance) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            overflow_refused.store(true, Ordering::SeqCst);
                            emit_caption_line(
                                &captions,
                                &shared,
                                VoiceCaptionSpeaker::Voice,
                                UTTERANCE_BACKLOG_FULL_MESSAGE,
                            );
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            emit_caption_line(
                                &captions,
                                &shared,
                                VoiceCaptionSpeaker::Voice,
                                "Voice replies stopped unexpectedly. Start Talk again.",
                            );
                            return "The voice worker stopped.".to_owned();
                        }
                    }
                }
                BargeInEvent::Silent | BargeInEvent::Speaking => {}
            }
        }
        heard.extend_from_slice(&frame);
        if !speaking && heard.len() > PRE_ROLL_BYTES {
            heard.drain(..heard.len() - PRE_ROLL_BYTES);
        }
    }
    "The microphone stopped.".to_owned()
}

/// Ending the conversation stops the answer worker, including any queued utterances.
struct Answering(tokio::task::JoinHandle<()>);

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One person turn: their words, the agent's answer as a pane turn, and that answer said aloud.
async fn answer(
    parts: &StepByStep,
    shared: &Shared,
    captions: &std::sync::Mutex<Captions>,
    utterance: Vec<u8>,
) {
    shared.set_state(VoiceConversationState::Thinking);
    let words = match parts.transcriber.transcribe_16khz_pcm(&utterance).await {
        Ok(words) if !words.trim().is_empty() => words.trim().to_owned(),
        _ => {
            shared.set_state(VoiceConversationState::Listening);
            return;
        }
    };
    emit_caption_line(captions, shared, VoiceCaptionSpeaker::Person, &words);
    let reply = parts
        .invoker
        .invoke_agent(&parts.session_id, &parts.agent_id, &words)
        .await
        .unwrap_or_else(|error| crate::voice_capabilities::user_facing_error_message(&error));
    emit_caption_line(captions, shared, VoiceCaptionSpeaker::Voice, &reply);
    let words = prepare_spoken_text(&reply, DEFAULT_MAX_SPOKEN_CHARS).text;
    if !words.is_empty() {
        if let Err(error) = super::conversation::say(
            &parts.voice,
            &parts.owner_id,
            &words,
            parts.vault.clone(),
            shared,
        )
        .await
        {
            emit_caption_line(
                captions,
                shared,
                VoiceCaptionSpeaker::Voice,
                &error.to_string(),
            );
        }
    }
    shared.set_state(VoiceConversationState::Listening);
}

#[cfg(test)]
#[path = "step_by_step_tests.rs"]
mod tests;
