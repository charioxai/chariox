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
    agent_on_a_call(&rig, "+12025550185");
    rig.until("the notice", || !voice_notices(&rig).is_empty());
    // The watchdog looks again every second and must not repeat it.
    rig.harness
        .block_on_test_task(tokio::time::sleep(Duration::from_millis(2500)));
    let notices = voice_notices(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (title, body) = &notices[0];
    assert!(title.ends_with(NOT_USED), "{title}");
    assert_eq!(
        body.as_deref(),
        Some("Save your OpenAI API key in Settings → Voice to use its live voice. The phone's voice was used.")
    );
}

#[test]
fn row_1965_a_person_who_never_set_up_a_live_voice_is_not_told_on_every_call() {
    crate::test_support::isolated_env_test!();
    let rig = Rig::new("call-agent-1965-never");
    agent_on_a_call(&rig, "+12025550186");
    rig.harness
        .block_on_test_task(tokio::time::sleep(Duration::from_millis(2500)));
    assert!(voice_notices(&rig).is_empty(), "{:?}", voice_notices(&rig));
}
