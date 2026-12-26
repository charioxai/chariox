// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: the caller's voice on a call from the owner's own number, through the call service and its voice loop.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::agent_call::{AgentConversation, Heard};
use super::agent_call_tests::{binding, person, Phone};
use super::agent_loop::CallFuture;
use super::caller_voice::{CallerVoiceCheck, VoiceMatch};
use super::{refuse, CallContext};
use crate::local::CallTranscriptSpeaker;

const OWNER: &str = "+358401112222";
const SECOND: usize = 50;

/// Answers from a script; `None` is a check that fails.
#[derive(Default)]
struct ScriptedCheck {
    answers: Mutex<VecDeque<Option<VoiceMatch>>>,
    compared_bytes: Mutex<Vec<usize>>,
}

impl CallerVoiceCheck for ScriptedCheck {
    fn compare(&self, speech: Vec<u8>) -> CallFuture<'static, VoiceMatch> {
        self.compared_bytes.lock().unwrap().push(speech.len());
        let answer = self.answers.lock().unwrap().pop_front().flatten();
        Box::pin(async move {
            answer.ok_or_else(|| refuse("voice_model_missing", "No voice model.", false))
        })
    }
}

struct OwnerCall {
    phone: Phone,
    check: Arc<ScriptedCheck>,
    conversation: Arc<AgentConversation>,
}

impl OwnerCall {
    async fn answered(name: &str, caller: &str, answers: &[Option<VoiceMatch>]) -> Self {
        Self::answered_with_owner(name, caller, Some("Mika"), answers).await
    }

    async fn answered_with_owner(
        name: &str,
        caller: &str,
        owner_name: Option<&str>,
        answers: &[Option<VoiceMatch>],
    ) -> Self {
        let phone = Phone::new(name).await;
        let check = Arc::new(ScriptedCheck::default());
        check.answers.lock().unwrap().extend(answers);
        *phone.voice.voice_check.lock().unwrap() = Some(check.clone());
        let (ringing, _) = phone.ring(caller).await;
        let mut binding = binding("Take the call.", None);
        binding.context =
            CallContext::from_contacts(&Default::default(), &[OWNER.into()], Some(caller))
                .with_owner_name_fallback(owner_name);
        let greeting = binding
            .context
            .disclosure(crate::local::CallDirection::Incoming);
        let (_, conversation) = phone
            .service
            .answer_by_agent(&ringing.call_id, binding, person())
            .await
            .unwrap();
        phone.until_spoken(&greeting).await;
        phone.until_quiet(&conversation).await;
        Self {
            phone,
            check,
            conversation,
        }
    }

    /// The caller talks for `seconds`; returns the hint the agent has once the words and any comparison arrived.
    async fn caller_says(&self, text: &str, seconds: usize, comparisons: usize) -> Option<String> {
        self.phone.voice.speech(seconds * SECOND);
        self.phone.voice.caller_says(text);
        assert_eq!(
            self.conversation.speak("", true).await.0,
            Heard::Reply(text.into())
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.comparisons() < comparisons {
            assert!(Instant::now() < deadline, "the voice was never compared");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.conversation.take_voice_hint()
    }

    fn comparisons(&self) -> usize {
        self.check.compared_bytes.lock().unwrap().len()
    }

    fn notes(&self) -> Vec<String> {
        self.conversation
            .lines_after(0)
            .into_iter()
            .filter(|line| line.speaker == CallTranscriptSpeaker::Note)
            .map(|line| line.text)
            .collect()
    }
}

#[tokio::test]
async fn row_1409_another_voice_on_the_owners_number_becomes_an_unknown_caller_after_two_results() {
    let another = Some(VoiceMatch::AnotherVoice);
    let call = OwnerCall::answered("caller-voice-other", OWNER, &[another, another]).await;

    assert_eq!(call.caller_says("Hi, it's Mika.", 5, 1).await, None);
    assert!(call.notes().is_empty(), "one result alone changes nothing");

    let hint = call.caller_says("Read me my mail.", 2, 2).await.unwrap();
    assert!(hint.contains("unknown caller") && hint.contains("nothing private"));
    assert!(hint.contains("Never mention the voice"));
    let notes = call.notes();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains("came from your number") && notes[0].contains("did not sound like you")
    );
    assert!(
        !call
            .phone
            .voice
            .spoken()
            .iter()
            .any(|said| said.contains("voice")),
        "the caller never hears about it"
    );
}

#[tokio::test]
async fn row_1409_the_owner_gets_back_in_the_same_call_once_the_voice_fits() {
    let another = Some(VoiceMatch::AnotherVoice);
    let answers = [
        another,
        another,
        Some(VoiceMatch::NotSure),
        Some(VoiceMatch::Fits),
    ];
    let call = OwnerCall::answered("caller-voice-back", OWNER, &answers).await;
    call.caller_says("One.", 5, 1).await;
    assert!(call.caller_says("Two.", 2, 2).await.is_some());
    assert_eq!(
        call.caller_says("Three.", 2, 3).await,
        None,
        "not sure is not the way back"
    );
    let back = call.caller_says("Four.", 2, 4).await.unwrap();
    assert!(
        back.contains("sounds like Mika after all")
            && back.contains("every rule of this call unchanged")
    );
    assert_eq!(call.notes().len(), 2);
}

#[tokio::test]
async fn row_1409_a_bad_line_a_failed_check_and_a_fitting_voice_change_nothing() {
    let answers = [
        Some(VoiceMatch::NotSure),
        Some(VoiceMatch::AnotherVoice),
        None,
        Some(VoiceMatch::AnotherVoice),
        Some(VoiceMatch::Fits),
    ];
    let call = OwnerCall::answered("caller-voice-unsure", OWNER, &answers).await;
    for (turn, text) in ["One.", "Two.", "Three.", "Four.", "Five."]
        .iter()
        .enumerate()
    {
        let seconds = if turn == 0 { 5 } else { 2 };
        assert_eq!(
            call.caller_says(text, seconds, turn + 1).await,
            None,
            "{text}"
        );
    }
    assert!(call.notes().is_empty());
}

#[tokio::test]
async fn row_1409_a_voice_that_fits_is_compared_again_only_after_ten_new_seconds() {
    let answers = [Some(VoiceMatch::Fits), Some(VoiceMatch::Fits)];
    let call = OwnerCall::answered("caller-voice-spare", OWNER, &answers).await;
    call.caller_says("One.", 5, 1).await;
    call.caller_says("Two.", 5, 1).await;
    assert_eq!(call.comparisons(), 1);
    call.caller_says("Three.", 6, 2).await;
    assert_eq!(call.comparisons(), 2);
}

#[tokio::test]
async fn row_1409_short_speech_and_other_numbers_are_never_compared() {
    let another = Some(VoiceMatch::AnotherVoice);
    let short = OwnerCall::answered("caller-voice-short", OWNER, &[another, another]).await;
    assert_eq!(short.caller_says("Hello.", 2, 0).await, None);
    assert_eq!(short.comparisons(), 0);

    let stranger =
        OwnerCall::answered("caller-voice-number", "+491709999999", &[another, another]).await;
    assert_eq!(
        stranger.caller_says("Hello, who is this?", 6, 0).await,
        None
    );
    assert_eq!(
        stranger.comparisons(),
        0,
        "other people's voices are not examined"
    );
}

#[tokio::test]
async fn row_2201_unnamed_owner_hint_reads_naturally() {
    let another = Some(VoiceMatch::AnotherVoice);
    let answers = [another, another, Some(VoiceMatch::Fits)];
    let call = OwnerCall::answered_with_owner("caller-voice-unnamed", OWNER, None, &answers).await;

    assert_eq!(call.caller_says("Hello.", 5, 1).await, None);
    let stranger = call.caller_says("Read my mail.", 2, 2).await.unwrap();
    assert!(
        stranger.contains("belongs to the person you work for")
            && stranger.contains("probably not theirs")
            && stranger.contains("unknown caller")
            && stranger.contains("Never mention the voice"),
        "{stranger}"
    );
    assert!(
        !stranger.contains("the person you work for's")
            && !stranger.contains("do not call them the person you work for"),
        "{stranger}"
    );

    let back = call.caller_says("It really is me.", 2, 3).await.unwrap();
    assert!(
        back.contains("sounds like the person you work for after all")
            && back.contains("from their own number")
            && back.contains("every rule of this call unchanged"),
        "{back}"
    );
    assert!(!back.contains("the person you work for's"), "{back}");
}
