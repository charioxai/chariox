//! Row 1248: a voice conversation without a live voice model (no live key saved, or live voice off). It runs on the
//! same parts as a cascade call: the energy endpointer finds where the person stopped talking, the call recognizer
//! (the person's language) turns it into words, the agent answers that as the person's prompt in its pane, and the
//! person's speech output service says the answer. Talking over the answer stops it.
use std::sync::Arc;

use tokio::sync::mpsc;

use super::conversation::{Captions, Shared};
use crate::calls::CallTranscriber;
use crate::config::UserCredentialVaultConfig;
use crate::dictation::streaming::{BargeInDetector, BargeInEvent};
use crate::local::{VoiceCaptionSpeaker, VoiceConversationFeedEvent, VoiceConversationState};
use crate::voice_capabilities::duplex::AgentToolInvoker;

/// Microphone frames waiting for the endpointer; a client that sends faster than this drops frames, never memory.
pub(super) const FRAME_BACKLOG: usize = 256;
/// Speech before the endpointer's onset that still belongs to the utterance (its minimum speech frames).
const PRE_ROLL_BYTES: usize = 16_000 * 2 / 5;

pub(super) struct StepByStep {
    pub transcriber: Arc<dyn CallTranscriber>,
    pub invoker: Arc<dyn AgentToolInvoker>,
    pub voice: Arc<crate::voice::VoiceService>,
    pub vault: Option<UserCredentialVaultConfig>,
    pub owner_id: String,
    pub session_id: String,
    pub agent_id: String,
}

/// Follows the person's microphone until the frames stop; returns why the conversation ended.
pub(super) async fn run(
    parts: StepByStep,
    mut frames: mpsc::Receiver<Vec<u8>>,
    shared: Arc<Shared>,
) -> String {
    let parts = Arc::new(parts);
    let mut vad = BargeInDetector::new();
    let mut heard: Vec<u8> = Vec::new();
    let mut speaking = false;
    let mut turn: Option<Answering> = None;
    let captions = Arc::new(std::sync::Mutex::new(Captions::default()));
    while let Some(frame) = frames.recv().await {
        for event in vad.feed_pcm_events(&frame) {
            match event {
                BargeInEvent::SpeechOnset => {
                    speaking = true;
                    // The person talks over the answer: stop saying it.
                    if turn.take().is_some() {
                        let _ = shared.feed.send(VoiceConversationFeedEvent::StopPlayback);
                        shared.set_state(VoiceConversationState::Listening);
                    }
                }
                BargeInEvent::SpeechEnded => {
                    speaking = false;
                    let utterance = std::mem::take(&mut heard);
                    let (parts, shared, captions) = (
                        Arc::clone(&parts),
                        Arc::clone(&shared),
                        Arc::clone(&captions),
                    );
                    turn = Some(Answering(tokio::spawn(async move {
                        answer(&parts, &shared, &captions, utterance).await;
                    })));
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

/// The answer to the person's last words; dropping it (talking over it, or the conversation ending) stops it, so
/// no prompt is sent and nothing is said after the conversation ended.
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
    let caption = |speaker, text: &str| {
        let event = captions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .add(speaker, text);
        if let Some(event) = event {
            let _ = shared.feed.send(event);
        }
    };
    shared.set_state(VoiceConversationState::Thinking);
    let words = match parts.transcriber.transcribe_16khz_pcm(&utterance).await {
        Ok(words) if !words.trim().is_empty() => words.trim().to_owned(),
        _ => {
            shared.set_state(VoiceConversationState::Listening);
            return;
        }
    };
    caption(VoiceCaptionSpeaker::Person, &words);
    let reply = parts
        .invoker
        .invoke_agent(&parts.session_id, &parts.agent_id, &words)
        .await
        .unwrap_or_else(|error| error.to_string());
    caption(VoiceCaptionSpeaker::Voice, &reply);
    captions
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .close_line();
    let words = crate::voice::spoken::prepare_spoken_text(
        &reply,
        crate::voice::spoken::DEFAULT_MAX_SPOKEN_CHARS,
    )
    .text;
    if !words.is_empty() {
        if let Err(error) = super::conversation::say_raw(
            &parts.voice,
            &parts.owner_id,
            &words,
            parts.vault.clone(),
            shared,
        )
        .await
        {
            caption(VoiceCaptionSpeaker::Voice, &error.to_string());
        }
    }
    shared.set_state(VoiceConversationState::Listening);
}

#[cfg(test)]
#[path = "step_by_step_tests.rs"]
mod tests;
