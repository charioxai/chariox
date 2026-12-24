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
