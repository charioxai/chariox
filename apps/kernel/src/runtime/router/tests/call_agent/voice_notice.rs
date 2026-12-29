// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1965: a call that talks with the phone's voice although the person expects the live one says so in the inbox,
//! once and with the true reason.
use super::*;
use crate::local::{VoiceCommand, VoiceRequest};
use crate::voice_capabilities::{LiveVoiceMode, LiveVoiceSettings};

const NOT_USED: &str = "live voice wasn't used";

fn voice_notices(rig: &Rig) -> Vec<(String, Option<String>)> {
    rig.notices()
        .into_iter()
        .filter(|(title, _)| title.contains("live voice"))
        .collect()
}

/// The watchdog looks every second. The timer needs the runtime, so it is made inside the task.
fn let_the_watchdog_look(rig: &Rig) {
    rig.harness
        .block_on_test_task(async { tokio::time::sleep(Duration::from_millis(2500)).await });
}

#[test]
fn row_1965_a_chosen_live_voice_without_its_key_tells_the_person_once() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1965-chosen");
    rig.harness
        .dispatch(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SetLiveVoice {
                live_voice: LiveVoiceSettings {
                    mode: LiveVoiceMode::Auto,
                    provider: Some("openai".into()),
                    voice: None,
                },
            },
        }))
        .expect("the choice is saved");
    let call = agent_on_a_call(&rig, "+12025550185");
    rig.until("the notice", || !voice_notices(&rig).is_empty());
    // The watchdog looks again every second and must not repeat it.
    let_the_watchdog_look(&rig);
    let notices = voice_notices(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (title, body) = &notices[0];
    assert!(title.ends_with(NOT_USED), "{title}");
    assert_eq!(
        body.as_deref(),
        Some("Save your OpenAI API key in Settings → Voice to use its live voice. The phone's voice was used.")
    );

    // The person takes the call over and gives it back: still the same call.
    rig.call(CallCommand::TakeOver {
        call_id: call.call_id.clone(),
    });
    rig.harness.with_app_mut(|app| {
        app.prompt_owner_complete_active_prompt_only(&rig.session_id, &rig.agent_id)
            .expect("the agent's first turn ends");
    });
    rig.call(CallCommand::HandToAgent {
        call_id: call.call_id,
        instruction: "Take a message.".into(),
    });
    let_the_watchdog_look(&rig);
    assert_eq!(voice_notices(&rig), notices);
}

#[test]
fn row_1965_a_person_who_never_set_up_a_live_voice_is_not_told_on_every_call() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1965-never");
    agent_on_a_call(&rig, "+12025550186");
    let_the_watchdog_look(&rig);
    assert!(voice_notices(&rig).is_empty(), "{:?}", voice_notices(&rig));
}

#[test]
fn row_2224_no_voice_blocks_ringing_card_and_refuses_answer_and_place_without_false_notice() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-2224-no-voice");
    rig.harness
        .runtime_state()
        .calls()
        .test_voice()
        .set_cascade_ready(false);

    // 1. Live voice off (Standard) + no local voice: status is Unavailable, ringing card omits
    //    `agent_answers`, and direct Answer/Place refuse before accepting/dialing.
    rig.harness
        .dispatch(LocalDaemonRequest::Voice(VoiceRequest {
            command: VoiceCommand::SetLiveVoice {
                live_voice: LiveVoiceSettings {
                    mode: LiveVoiceMode::Off,
                    provider: None,
                    voice: None,
                },
            },
        }))
        .expect("set Standard");

    let status = rig.status();
    match status.call_agent.expect("call agent configured").state {
        crate::local::CallAgentState::Unavailable { reason, remedy } => {
            assert!(reason.contains("Download the phone's voice"), "{reason}");
            assert_eq!(remedy, Some(crate::local::CallAgentRemedy::CallAgent));
        }
        other => panic!("expected Unavailable when no voice can speak, got {other:?}"),
    }

    let ringing = rig.ring("+12025552224");
    rig.until("the ringing card", || rig.card("incoming_call").is_some());
    let (_, card) = rig.card("incoming_call").expect("ringing card");
    assert!(
        card.choice("agent_answers").is_none(),
        "ringing card must not offer agent_answers when no voice can speak: {card:?}"
    );
    let why = card
        .call()
        .and_then(|c| c.agent_unavailable.as_ref())
        .expect("ringing card must explain why agent is unavailable");
    assert!(why.reason.contains("Download the phone's voice"), "{why:?}");
    assert_eq!(why.remedy, Some(crate::local::CallAgentRemedy::CallAgent));

    // Direct CallCommand::Answer { handler: Agent } refuses before accepting on the modem.
    let answer_err = rig
        .harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: CallCommand::Answer {
                call_id: ringing.call_id.clone(),
                handler: CallHandlerChoice::Agent {
                    instruction: "Screen the call.".into(),
                },
            },
        }))
        .expect_err("Answer for agent must refuse before accepting when no voice can speak");
    assert!(
        answer_err
            .to_string()
            .contains("Download the phone's voice"),
        "{answer_err}"
    );
    let still_ringing = rig
        .open_calls()
        .into_iter()
        .find(|c| c.call_id == ringing.call_id)
        .expect("call must stay ringing, never accepted and dropped");
    assert_eq!(still_ringing.state, CallState::RingingIn);

    // Direct CallCommand::Place { handler: Agent } refuses before dialing.
    let place_err = rig
        .harness
        .dispatch(LocalDaemonRequest::Call(CallRequest {
            command: CallCommand::Place {
                number: "+12025552225".into(),
                handler: CallHandlerChoice::Agent {
                    instruction: "Book dentist.".into(),
                },
            },
        }))
        .expect_err("Place for agent must refuse before dialing when no voice can speak");
    assert!(
        place_err.to_string().contains("Download the phone's voice"),
        "{place_err}"
    );

    // Decline cleanly; zero false "The phone's voice was used" notices were ever emitted.
    rig.call(CallCommand::Decline {
        call_id: ringing.call_id,
    });
    let_the_watchdog_look(&rig);
    let false_notices: Vec<_> = rig
        .notices()
        .into_iter()
        .filter(|(_, body)| {
            body.as_deref()
                .is_some_and(|b| b.contains("phone's voice was used"))
        })
        .collect();
    assert!(
        false_notices.is_empty(),
        "must never emit false phone-voice notice: {false_notices:?}"
    );
}
