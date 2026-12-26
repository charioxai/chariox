// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::{run, StepByStep};
use crate::calls::{CallFuture, CallTranscriber};
use crate::error::DaemonError;
use crate::local::{VoiceConversationEngine, VoiceConversationTarget};
use crate::voice::conversation::Shared;
use crate::voice_capabilities::duplex::{AgentToolInvoker, BoxFuture};

/// Hears "hello" after a while, so a test can end the conversation while the words are still being worked out.
struct SlowTranscriber {
    started: Arc<AtomicBool>,
}

impl CallTranscriber for SlowTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
        Box::pin(async move {
            self.started.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok("hello".to_owned())
        })
    }
}

struct CountingAgent(Arc<AtomicUsize>);

impl AgentToolInvoker for CountingAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("Hi.".to_owned()) })
    }
}

fn frames(level: i16, ms: usize) -> Vec<Vec<u8>> {
    (0..ms / 20)
        .map(|_| {
            (0..320)
                .flat_map(|i| {
                    let sample = if i % 2 == 0 { level } else { -level };
                    sample.to_le_bytes()
                })
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn ending_the_conversation_stops_the_answer_still_being_worked_out() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-end");
    let started = Arc::new(AtomicBool::new(false));
    let prompts = Arc::new(AtomicUsize::new(0));
    let parts = StepByStep {
        transcriber: Arc::new(SlowTranscriber {
            started: Arc::clone(&started),
        }),
        invoker: Arc::new(CountingAgent(Arc::clone(&prompts))),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }
    for _ in 0..200 {
        if started.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        started.load(Ordering::SeqCst),
        "the person's words are being recognized"
    );

    // The person ends the conversation while their last words are still being recognized.
    conversation.abort();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        prompts.load(Ordering::SeqCst),
        0,
        "no prompt reaches the agent after the conversation ended"
    );
}

struct InstantTranscriber(&'static str);

impl CallTranscriber for InstantTranscriber {
    fn transcribe_16khz_pcm<'a>(&'a self, _pcm: &'a [u8]) -> CallFuture<'a, String> {
        let text = self.0.to_owned();
        Box::pin(async move { Ok(text) })
    }
}

struct ErrorAgent {
    code: &'static str,
    message: &'static str,
}

impl AgentToolInvoker for ErrorAgent {
    fn invoke_agent<'a>(
        &'a self,
        _session_id: &'a str,
        _agent_id: &'a str,
        _prompt: &'a str,
    ) -> BoxFuture<'a, Result<String, DaemonError>> {
        let error = DaemonError::RelayTransport {
            operation: "voice_conversation",
            code: self.code.to_owned(),
            message: self.message.to_owned(),
            retryable: false,
        };
        Box::pin(async move { Err(error) })
    }
}

#[tokio::test]
async fn step_by_step_captions_plain_sentence_without_internal_error_prefix() {
    let temp = crate::test_temp_dir::TestTempDir::new("voice-step-by-step-plain-error");
    let parts = StepByStep {
        transcriber: Arc::new(InstantTranscriber("check status")),
        invoker: Arc::new(ErrorAgent {
            code: "voice_conversation_agent_no_answer",
            message: "The agent stopped without an answer.",
        }),
        voice: crate::voice::VoiceService::new(temp.path().join("voice")),
        vault: None,
        owner_id: "owner".into(),
        session_id: "room".into(),
        agent_id: "ada".into(),
    };
    let shared = Shared::new(
        "voice-test-plain-error",
        VoiceConversationTarget {
            session_id: "room".into(),
            agent_id: "ada".into(),
        },
        "ada".into(),
        VoiceConversationEngine::StepByStep {
            reason: "Live voice is off.".into(),
        },
    );
    let mut feed = shared.feed.subscribe();
    let (microphone, heard) = mpsc::channel(super::FRAME_BACKLOG);
    let conversation = tokio::spawn(run(parts, heard, shared));
    for frame in frames(8_000, 600).into_iter().chain(frames(0, 800)) {
        microphone.send(frame).await.unwrap();
    }

    let voice_caption = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(crate::local::VoiceConversationFeedEvent::Caption {
                speaker: crate::local::VoiceCaptionSpeaker::Voice,
                text,
                ..
            }) = feed.recv().await
            {
                return text;
            }
        }
    })
    .await
    .expect("step-by-step emits voice caption");

    conversation.abort();
    assert_eq!(
        voice_caption, "The agent stopped without an answer.",
        "step-by-step Talk must caption the plain sentence, never DaemonError::to_string()"
    );
}
