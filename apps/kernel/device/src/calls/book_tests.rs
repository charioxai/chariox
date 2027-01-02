// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1029: the kernel's calls through the call service's entry points (the watcher's reconcile and the person's
//! actions) on the simulated modem.
use std::sync::Arc;

use super::agent_book::AgentBinding;
use super::*;
use crate::local::{
    CallActor, CallEndReason, CallHandler, CallModemState, CallSnapshot, CallState,
};
use crate::test_temp_dir::TestTempDir;

struct Phone {
    _dir: TestTempDir,
    service: Arc<CallService>,
    modem: Arc<MockModemBackend>,
    bridge: Arc<LoopbackCallBridge>,
}

impl Phone {
    async fn new(name: &str) -> Self {
        let dir = TestTempDir::new(name);
        let service = CallService::with_test_modem(dir.path().to_path_buf());
        let (modem, bridge) = service.test_parts();
        assert_eq!(
            service.watch_modem().await,
            CallModemState::Watching {
                modem_id: "0".into(),
                model: Some("Simulated SDM845".into())
            }
        );
        Self {
            _dir: dir,
            service,
            modem,
            bridge,
        }
    }

    async fn ring(&self, number: &str) -> (CallSnapshot, String) {
        let incoming = self.modem.simulate_incoming_call("0", number).unwrap();
        let changed = self.service.reconcile(12 * 60).await.unwrap();
        assert_eq!(changed.len(), 1, "{changed:?}");
        (changed[0].clone(), incoming.id)
    }
}

fn person(client: &str) -> CallActor {
    CallActor::Person {
        client: client.into(),
    }
}

// These tests exercise dialing and bridge failure after the voice readiness check.
fn service_with_call_voice(
    dir: std::path::PathBuf,
    modem: Arc<dyn ModemBackend>,
    bridge: Arc<dyn CallAudioBridge>,
) -> Arc<CallService> {
    let mut service = CallService::build(dir, modem, bridge);
    service.voice_kit = Arc::new(voice_fixture::ScriptedVoiceKit::default());
    service.into_arc()
}

fn code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        other => panic!("unexpected error {other:?}"),
    }
}

#[tokio::test]
async fn a_ringing_call_is_answered_by_the_person_with_a_live_microphone_and_ends_when_the_caller_hangs_up(
) {
    let phone = Phone::new("calls-book-answer").await;
    let (ringing, modem_call) = phone.ring("+491701234567").await;
    assert_eq!(ringing.state, CallState::RingingIn);
    assert_eq!(ringing.handler, CallHandler::None);
    assert_eq!(ringing.number.as_deref(), Some("+491701234567"));
    assert_eq!(phone.service.open_calls(), vec![ringing.clone()]);
    assert!(
        phone.service.reconcile(12 * 60).await.unwrap().is_empty(),
        "nothing changed, nothing reported"
    );

    let answered = phone
        .service
        .answer(&ringing.call_id, person("phone"))
        .await
        .unwrap();
    assert_eq!(answered.state, CallState::Active);
    assert_eq!(answered.handler, CallHandler::Person);
    assert!(answered.answered_at_ms.is_some());
    assert_eq!(answered.audit.handler_chosen_by, Some(person("phone")));
    phone.service.audio_settled().await;
    assert_eq!(
        phone.bridge.audio_use(&modem_call),
        Some(CallAudioUse::Person)
    );

    phone.modem.remote_hangup("0", &modem_call).unwrap();
    let ended = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended.len(), 1);
    assert_eq!(
        ended[0].state,
        CallState::Ended {
            reason: CallEndReason::RemoteEnded
        }
    );
    assert!(ended[0].ended_at_ms.is_some());
    assert!(!phone.bridge.is_bridged(&modem_call), "call audio stopped");
    assert!(phone.service.open_calls().is_empty());
    assert!(phone.service.active_calls().is_empty());
}

/// Row 1803: two tones play only when the other side ends an answered call on this phone,
/// never on our own hang-up, never on a missed call, never on a remote-audio call, and never
/// while another call is ringing. The call's end shows at once and call audio stops after them.
#[tokio::test]
async fn row_1803_two_tones_only_when_other_side_ends_and_never_while_another_call_rings() {
    let phone = Phone::new("calls-1803-tones").await;
    phone.bridge.offer_end_tones();
    phone
        .bridge
        .delay_stops(std::time::Duration::from_millis(300));
    let answer = || async {
        let (ringing, modem_call) = phone.ring("+491701234567").await;
        phone
            .service
            .answer(&ringing.call_id, person("phone"))
            .await
            .unwrap();
        phone.service.audio_settled().await;
        (ringing.call_id, modem_call)
    };

    // 1. Other side hangs up an answered call -> tones play after end shows, then audio stops.
    let (_, theirs) = answer().await;
    phone.modem.remote_hangup("0", &theirs).unwrap();
    let ended = phone.service.reconcile(12 * 60).await.unwrap();
    assert!(matches!(ended[0].state, CallState::Ended { .. }));
    assert!(phone.bridge.is_bridged(&theirs), "the end shows at once");
    phone.service.audio_settled().await;
    assert_eq!(phone.bridge.end_tones(), std::slice::from_ref(&theirs));
    assert!(!phone.bridge.is_bridged(&theirs), "call audio stopped");

    // 2. Person hangs up themselves -> no tones.
    let (own, _) = answer().await;
    phone.service.hangup(&own, person("phone")).await.unwrap();
    phone.service.audio_settled().await;

    // 3. Missed incoming call (caller hangs up before answer) -> no tones.
    let (_, missed) = phone.ring("+491701234567").await;
    phone.modem.remote_hangup("0", &missed).unwrap();
    phone.service.reconcile(12 * 60).await.unwrap();
    phone.service.audio_settled().await;

    // 4. Call whose audio plays on another device -> no tones.
    let (elsewhere, modem_call) = answer().await;
    phone
        .service
        .lock()
        .calls
        .get_mut(&elsewhere)
        .unwrap()
        .snapshot
        .audio_owner = Some(crate::local::CallAudioOwner::Remote {
        stream_id: "laptop".into(),
    });
    phone.modem.remote_hangup("0", &modem_call).unwrap();
    phone.service.reconcile(12 * 60).await.unwrap();
    phone.service.audio_settled().await;

    // 5. Other side ends an active call while another incoming call is ringing -> no tones.
    let (_, active_call) = answer().await;
    let (_ringing_other, other_modem_call) = phone.ring("+491709999999").await;
    phone.modem.remote_hangup("0", &active_call).unwrap();
    phone.service.reconcile(12 * 60).await.unwrap();
    phone.service.audio_settled().await;
    phone.modem.remote_hangup("0", &other_modem_call).unwrap();
    phone.service.reconcile(12 * 60).await.unwrap();
    phone.service.audio_settled().await;

    // 6. Answered call drops mid-call (network/modem error) -> tones play.
    let (_, dropped) = answer().await;
    phone
        .service
        .record_modem_state_changed(super::watcher::ModemCallStateChanged {
            call_id: dropped.clone(),
            old_state: Some(ModemCallState::Active),
            new_state: ModemCallState::Terminated,
            reason: super::watcher::ModemCallStateReason::Error,
        });
    phone.modem.remote_hangup("0", &dropped).unwrap();
    phone.modem.delete_call("0", &dropped).await.unwrap();
    let ended_dropped = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(
        ended_dropped[0].state,
        CallState::Ended {
            reason: CallEndReason::Dropped
        }
    );
    phone.service.audio_settled().await;

    // 7. Person hangs up in the phone's native dialer (QMI CLIENT_END) -> no tones.
    let (_, local_dialer) = answer().await;
    phone
        .service
        .record_qmi_call_end_reason(super::qmi_voice::QmiCallEndRecord {
            qmi_call_id: 9,
            direction: super::qmi_voice::QmiVoiceDirection::Mt,
            number: Some("+491701234567".into()),
            end_reason: super::qmi_voice::QmiVoiceCallEndReason::CLIENT_END,
            observed_at_ms: crate::session::unix_epoch_ms(),
        });
    phone.modem.remote_hangup("0", &local_dialer).unwrap();
    phone.service.reconcile(12 * 60).await.unwrap();
    phone.service.audio_settled().await;

    assert_eq!(phone.bridge.end_tones(), [theirs, dropped]);
    assert!(phone.bridge.active_call_ids().is_empty());
}

#[tokio::test]
async fn declined_missed_and_blocked_calls_end_with_their_reason() {
    let phone = Phone::new("calls-book-decline").await;
    let (ringing, modem_call) = phone.ring("+491701234567").await;
    let declined = phone
        .service
        .decline(&ringing.call_id, person("laptop"))
        .await
        .unwrap();
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(declined.audit.ended_by, Some(person("laptop")));
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Terminated
    );
    assert!(phone.service.open_calls().is_empty());
    assert!(phone.bridge.started_history().is_empty(), "never bridged");

    let (missed, modem_call) = phone.ring("+491701234568").await;
    phone.modem.remote_hangup("0", &modem_call).unwrap();
    let ended = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended[0].call_id, missed.call_id);
    assert_eq!(
        ended[0].state,
        CallState::Ended {
            reason: CallEndReason::Missed
        }
    );

    phone
        .service
        .update_policy(CallPolicy {
            blocked_numbers: vec!["+491709999999".into()],
            ..CallPolicy::default()
        })
        .unwrap();
    let (blocked, modem_call) = phone.ring("00491709999999").await;
    assert_eq!(
        blocked.state,
        CallState::Ended {
            reason: CallEndReason::DeclinedByPolicy
        }
    );
    assert_eq!(blocked.audit.ended_by, Some(CallActor::Policy));
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Terminated
    );
    assert!(phone.service.open_calls().is_empty());
}

#[tokio::test]
async fn a_call_answered_in_the_phone_shell_shows_the_person_on_it() {
    let phone = Phone::new("calls-book-shell").await;
    let (ringing, modem_call) = phone.ring("+491701234567").await;
    phone.modem.accept_call("0", &modem_call).await.unwrap();

    let changed = phone.service.reconcile(12 * 60).await.unwrap();

    assert_eq!(changed[0].call_id, ringing.call_id);
    assert_eq!(changed[0].state, CallState::Active);
    assert_eq!(changed[0].handler, CallHandler::Person);
    assert_eq!(
        changed[0].audit.handler_chosen_by,
        Some(CallActor::PhoneShell)
    );
    let error = phone
        .service
        .answer(&ringing.call_id, person("laptop"))
        .await
        .unwrap_err();
    assert_eq!(code(&error), "call_not_ringing");
}

#[tokio::test]
async fn the_first_answer_wins() {
    let phone = Phone::new("calls-book-first-answer").await;
    let (ringing, _) = phone.ring("+491701234567").await;

    let (first, second) = tokio::join!(
        phone.service.answer(&ringing.call_id, person("phone")),
        phone.service.decline(&ringing.call_id, person("laptop")),
    );

    assert_eq!(first.unwrap().state, CallState::Active);
    assert!(
        matches!(code(&second.unwrap_err()), "call_busy" | "call_not_ringing"),
        "the second action is refused"
    );
    assert_eq!(phone.service.open_calls()[0].state, CallState::Active);
}

#[tokio::test]
async fn hang_up_ends_an_active_call_and_refuses_a_ringing_one() {
    let phone = Phone::new("calls-book-hangup").await;
    let (ringing, modem_call) = phone.ring("+491701234567").await;
    let error = phone
        .service
        .hangup(&ringing.call_id, person("phone"))
        .await
        .unwrap_err();
    assert_eq!(code(&error), "call_not_active");
    phone
        .service
        .answer(&ringing.call_id, person("phone"))
        .await
        .unwrap();

    let ended = phone
        .service
        .hangup(&ringing.call_id, person("phone"))
        .await
        .unwrap();

    assert_eq!(
        ended.state,
        CallState::Ended {
            reason: CallEndReason::HungUp
        }
    );
    assert!(!phone.bridge.is_bridged(&modem_call));
    assert!(phone.service.open_calls().is_empty());
    assert!(
        phone.service.reconcile(12 * 60).await.unwrap().is_empty(),
        "the modem's terminated call is not a second end"
    );
    let error = phone
        .service
        .hangup(&ringing.call_id, person("phone"))
        .await
        .unwrap_err();
    assert_eq!(code(&error), "call_not_found");
}

#[tokio::test]
async fn audio_route_changes_only_on_the_persons_active_call() {
    let phone = Phone::new("calls-book-route").await;
    let error = phone
        .service
        .set_audio_route("call-none", true, false)
        .await
        .unwrap_err();
    assert_eq!(code(&error), "call_not_found");
    let (ringing, modem_call) = phone.ring("+491701234567").await;
    let error = phone
        .service
        .set_audio_route(&ringing.call_id, true, false)
        .await
        .unwrap_err();
    assert_eq!(code(&error), "call_not_active");
    phone
        .service
        .answer(&ringing.call_id, person("phone"))
        .await
        .unwrap();

    let routed = phone
        .service
        .set_audio_route(&ringing.call_id, true, true)
        .await
        .unwrap();

    assert!(routed.audio.muted && routed.audio.speaker);
    assert_eq!(phone.bridge.audio_route(&modem_call), Some((true, true)));
    assert_eq!(phone.service.open_calls()[0].audio, routed.audio);
}

#[tokio::test]
async fn audio_route_changes_during_outgoing_dialing_and_ringing_out() {
    let phone = Phone::new("calls-book-route-dialing").await;
    let placed = phone
        .service
        .place("+491701234567", person("phone"))
        .await
        .expect("place outgoing person call");
    assert_eq!(placed.state, CallState::Dialing);

    let on_speaker = phone
        .service
        .set_audio_route(&placed.call_id, false, true)
        .await
        .expect("speaker toggle must work while dialing");
    assert!(on_speaker.audio.speaker && !on_speaker.audio.muted);

    let (modem_id, modem_call_id) = phone
        .service
        .modem_identity(&placed.call_id)
        .expect("modem identity");
    phone
        .modem
        .set_call_state(&modem_id, &modem_call_id, ModemCallState::RingingOut)
        .expect("set call state to ringing out");
    let changes = phone.service.reconcile(0).await.expect("reconcile");
    assert!(changes.iter().any(|c| c.state == CallState::RingingOut));

    let muted_on_speaker = phone
        .service
        .set_audio_route(&placed.call_id, true, true)
        .await
        .expect("mute/speaker toggle must work while ringing out");
    assert!(muted_on_speaker.audio.muted && muted_on_speaker.audio.speaker);
    assert_eq!(phone.bridge.audio_route(&modem_call_id), Some((true, true)));
}

#[tokio::test]
async fn a_refused_audio_route_leaves_the_route_as_it_was() {
    struct NoRoutes(LoopbackCallBridge);
    impl CallAudioBridge for NoRoutes {
        fn start_bridge(
            &self,
            call_id: &str,
            audio_use: CallAudioUse,
        ) -> Result<BridgeHandle, DaemonError> {
            self.0.start_bridge(call_id, audio_use)
        }
        fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
            self.0.stop_bridge(call_id)
        }
        fn hand_to_person(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn set_audio_route(&self, _: &str, _: bool, _: bool) -> Result<(), DaemonError> {
            Err(refuse(
                "call_audio_route_refused",
                "callaudiod said no",
                true,
            ))
        }
    }
    let dir = TestTempDir::new("calls-book-route-refused");
    let modem = Arc::new(MockModemBackend::new());
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        modem.clone(),
        Arc::new(NoRoutes(LoopbackCallBridge::new())),
    );
    service.watch_modem().await;
    modem.simulate_incoming_call("0", "+491701234567").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);
    service
        .answer(&ringing.call_id, person("phone"))
        .await
        .unwrap();

    let error = service
        .set_audio_route(&ringing.call_id, true, true)
        .await
        .unwrap_err();

    assert_eq!(code(&error), "call_audio_route_refused");
    assert!(
        !error.to_string().contains("callaudiod said no"),
        "detail stays in the log"
    );
    let open = service.open_call(&ringing.call_id).unwrap();
    assert!(!open.audio.muted && !open.audio.speaker);
    assert!(service
        .set_audio_route(&ringing.call_id, false, false)
        .await
        .is_err());
}

#[tokio::test]
async fn an_approved_call_stays_ringing_until_the_runtime_binds_an_agent() {
    let phone = Phone::new("calls-book-auto").await;
    phone
        .service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::AutoAnswerAllowed,
            allowed_numbers: vec!["+491701234567".into()],
            ..CallPolicy::default()
        })
        .unwrap();
    let (answered, modem_call) = phone.ring("+491701234567").await;
    assert_eq!(answered.state, CallState::RingingIn);
    assert_eq!(answered.handler, CallHandler::None);
    assert_eq!(phone.bridge.audio_use(&modem_call), None);
    assert!(phone.service.reconcile(12 * 60).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_agent_never_calls_an_emergency_number_and_the_person_dials_short_and_national_numbers()
{
    let phone = Phone::new("calls-book-place").await;
    let agent = AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room".into(),
        agent_id: "agent".into(),
        instruction: "ask for help".into(),
        opening: None,
        context: Default::default(),
        system_prompt_additions: None,
    };
    for number in ["112", "+112", "911", " 1 1 0 "] {
        let outcome = phone
            .service
            .place_for_agent(number, agent.clone(), person("phone"))
            .await
            .unwrap();
        assert!(
            matches!(outcome, PlaceOutcome::EmergencyNumber(_)),
            "{number}"
        );
    }
    assert!(
        phone.modem.list_calls("0").await.unwrap().is_empty(),
        "nothing dialled"
    );
    assert!(phone.service.open_calls().is_empty());

    let placed = phone
        .service
        .place("0170 1234567", person("phone"))
        .await
        .unwrap();

    assert_eq!(placed.number.as_deref(), Some("01701234567"));
    assert_eq!(placed.handler, CallHandler::Person);
    let dialled = phone.modem.list_calls("0").await.unwrap();
    assert_eq!(dialled.len(), 1);
    assert_eq!(dialled[0].number, "01701234567");
    assert_eq!(phone.service.open_calls(), vec![placed]);
}

#[tokio::test]
async fn a_persons_answer_survives_missing_call_audio() {
    struct NoAudio;
    impl CallAudioBridge for NoAudio {
        fn start_bridge(&self, _: &str, _: CallAudioUse) -> Result<BridgeHandle, DaemonError> {
            Err(refuse("calls_audio_path_missing", "no in-call path", false))
        }
        fn stop_bridge(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn hand_to_person(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn set_audio_route(&self, _: &str, _: bool, _: bool) -> Result<(), DaemonError> {
            Ok(())
        }
    }
    let dir = TestTempDir::new("calls-book-no-audio");
    let modem = Arc::new(MockModemBackend::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), modem.clone(), Arc::new(NoAudio));
    service.watch_modem().await;
    let incoming = modem.simulate_incoming_call("0", "+491701234567").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);

    let answered = service
        .answer(&ringing.call_id, person("phone"))
        .await
        .unwrap();

    assert_eq!(answered.state, CallState::Active);
    assert_eq!(
        modem.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::Active,
        "the phone carries the person's call without the kernel's call audio"
    );
}

#[tokio::test]
async fn a_call_already_answered_when_the_kernel_starts_is_the_persons_without_policy_or_card() {
    let phone = Phone::new("calls-book-adopt").await;
    phone
        .service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::RejectAll,
            ..CallPolicy::default()
        })
        .unwrap();
    let incoming = phone
        .modem
        .simulate_incoming_call("0", "+491701234567")
        .unwrap();
    phone.modem.accept_call("0", &incoming.id).await.unwrap();

    let changed = phone.service.reconcile(12 * 60).await.unwrap();

    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].state, CallState::Active);
    assert_eq!(changed[0].handler, CallHandler::Person);
    assert_eq!(
        changed[0].audit.handler_chosen_by,
        Some(CallActor::PhoneShell)
    );
    assert_eq!(
        phone.modem.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::Active,
        "reject_all does not hang up a call the person is on"
    );
    assert!(phone.bridge.started_history().is_empty());
    assert!(phone.service.reconcile(12 * 60).await.unwrap().is_empty());
}

#[tokio::test]
async fn sim_loss_blocks_ordinary_dialing_until_fresh_registration() {
    let phone = Phone::new("calls-book-sim-loss").await;
    for state in ["locked", "failed", "searching", "enabled", "unknown"] {
        phone.modem.simulate_service_state(state);
        let refused = phone
            .service
            .place("12345", person("phone"))
            .await
            .unwrap_err();
        assert_eq!(code(&refused), "call_service_unavailable");
        assert!(phone.modem.list_calls("0").await.unwrap().is_empty());
    }
    phone.modem.simulate_service_state("registered");
    phone.service.place("12345", person("phone")).await.unwrap();
    assert_eq!(phone.modem.list_calls("0").await.unwrap().len(), 1);
}

#[tokio::test]
async fn sim_loss_never_blocks_a_persons_emergency_dial_on_the_mock_modem() {
    let phone = Phone::new("calls-book-emergency-service").await;
    phone.modem.simulate_service_state("searching");
    phone.service.place("112", person("phone")).await.unwrap();
    assert_eq!(phone.modem.list_calls("0").await.unwrap().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn row_2636_sim_and_country_prefixed_emergency_numbers_work_for_person_and_block_agent() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;

    let dir = TestTempDir::new("calls-row-2636-sim-emergency");
    let mmcli = dir.path().join("mmcli");
    // Stand-in modem in `searching` state (unregistered) whose SIM lists stand-in number `5550198`.
    // No real emergency number is ever dialled.
    std::fs::write(
        &mmcli,
        r#"#!/bin/sh
cd "$(dirname "$0")"
case "$*" in
  "-J -L") echo '{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}' ;;
  "-J -m 0")
    STATE=$(cat state 2>/dev/null || echo searching)
    echo "{\"modem\":{\"dbus-path\":\"/org/freedesktop/ModemManager1/Modem/0\",\"generic\":{\"state\":\"$STATE\",\"sim\":\"/org/freedesktop/ModemManager1/SIM/0\"},\"voice\":{\"call\":[]}}}"
    ;;
  "-J -i 0")
    echo sim_read >> log
    if [ -f sim_fail ]; then exit 1; fi
    echo '{"sim":{"dbus-path":"/org/freedesktop/ModemManager1/SIM/0","properties":{"emergency-numbers":["5550198"]}}}'
    ;;
  "-J -m 0 --voice-list-calls") echo '{"modem.voice.call":[]}' ;;
  *--voice-create-call=*)
    STATE=$(cat state 2>/dev/null || echo searching)
    NUM=""
    for arg in "$@"; do
      case "$arg" in
        --voice-create-call=number=*) NUM="${arg#--voice-create-call=number=}" ;;
        number=*) NUM="${arg#number=}" ;;
      esac
    done
    echo "dial:state=$STATE number=$NUM" >> log
    if [ "$STATE" != "registered" ] && [ "$NUM" != "5550198" ]; then
      echo "error: unregistered modem only accepts short emergency number 5550198, got $NUM" >&2
      exit 1
    fi
    echo /org/freedesktop/ModemManager1/Call/4
    ;;
  *"--start"*) : ;;
  *"-o 4"*)
    echo '{"call":{"dbus-path":"/org/freedesktop/ModemManager1/Call/4","properties":{"number":"5550198","direction":"outgoing","state":"active"}}}'
    ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&mmcli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let modem = Arc::new(MmcliModemBackend::with_binary(
        mmcli.display().to_string(),
        Duration::from_secs(10),
    ));
    let service = CallService::with_parts(
        dir.path().join("calls"),
        modem,
        Arc::new(LoopbackCallBridge::new()),
    );
    assert!(matches!(
        service.watch_modem().await,
        CallModemState::Watching { .. }
    ));

    let agent = AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room".into(),
        agent_id: "agent".into(),
        instruction: "ask for help".into(),
        opening: None,
        context: Default::default(),
        system_prompt_additions: None,
    };

    // 1. Agent is refused for SIM-listed and country-prefixed emergency numbers (never dials).
    for number in [
        "5550198",
        " 555-0198 ",
        "+358 555-0198",
        "00358 555-0198",
        "+358 112",
        "00358 112",
    ] {
        let outcome = service
            .place_for_agent(number, agent.clone(), person("phone"))
            .await
            .unwrap();
        assert!(
            matches!(outcome, PlaceOutcome::EmergencyNumber(_)),
            "agent must be refused for `{number}`"
        );
    }
    let log_before_person = std::fs::read_to_string(dir.path().join("log")).unwrap_or_default();
    assert!(
        !log_before_person.contains("dial:"),
        "agent must never dial emergency numbers: {log_before_person}"
    );

    // 2. Person's dial of ordinary numbers on an unregistered (`searching`) modem is still refused
    //    (proving subscriber numbers ending in 112 are NOT misclassified as emergency numbers)
    //    AND ordinary dialing NEVER re-reads the SIM (`sim_read` stays at 1 from `watch_modem`).
    let sim_reads_after_watch = log_before_person
        .lines()
        .filter(|line| *line == "sim_read")
        .count();
    assert_eq!(sim_reads_after_watch, 1, "watch_modem reads SIM once");
    for ordinary in [
        "+491701234567",
        "+491701234112",
        "1121",
        "5550100",
        "+49 11",
        "+49 5110",
        "+49 5112",
        "+44 7999",
        "+1 23 911",
        "+31 12",
        "+39 99",
        "+41 10",
        "+49 112 34567",
        "+358 112 9999",
        "+1 911 555 0100",
    ] {
        let err = service.place(ordinary, person("phone")).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("Only emergency numbers are available"),
            "ordinary `{ordinary}` must hit service check, got: {err}"
        );
    }

    // 3. Person's dial of SIM-listed emergency number (plain, formatted, +country, 00country)
    //    goes out immediately WITHOUT the service check and WITHOUT re-reading the SIM.
    //    The unregistered stand-in modem ONLY accepts the short listed form (`5550198`), while
    //    CallSnapshot keeps the person's typed (normalized) number for the call card and Recents.
    let mut last_call_id = String::new();
    for (raw, expected_shown) in [
        ("5550198", "5550198"),
        (" 555-0198 ", "5550198"),
        ("+358 555-0198", "+3585550198"),
        ("00358 555-0198", "003585550198"),
    ] {
        let placed = service.place(raw, person("phone")).await.unwrap();
        assert_eq!(
            placed.number.as_deref(),
            Some(expected_shown),
            "call card/Recents must keep what the person typed for `{raw}`"
        );
        last_call_id = placed.call_id;
    }
    let log_after_person = std::fs::read_to_string(dir.path().join("log")).unwrap_or_default();
    let searching_dials: Vec<&str> = log_after_person
        .lines()
        .filter(|line| line.starts_with("dial:state=searching "))
        .collect();
    assert_eq!(
        searching_dials,
        vec![
            "dial:state=searching number=5550198",
            "dial:state=searching number=5550198",
            "dial:state=searching number=5550198",
            "dial:state=searching number=5550198",
        ],
        "unregistered modem must receive only the short listed emergency number"
    );
    let sim_reads_after = log_after_person
        .lines()
        .filter(|line| *line == "sim_read")
        .count();
    assert_eq!(
        sim_reads_after_watch, sim_reads_after,
        "neither ordinary nor emergency dial() may re-read the SIM at dial time"
    );

    // 4. Hand-over to agent is refused on an active call to a SIM-listed emergency number.
    let hand_err = service
        .hand_to_agent(&last_call_id, agent.clone(), person("phone"))
        .await
        .err()
        .expect("hand_to_agent must refuse SIM emergency call");
    assert!(
        hand_err
            .to_string()
            .contains("An emergency call stays with you"),
        "hand_to_agent must refuse SIM emergency call, got: {hand_err}"
    );

    // 5. If SIM emergency list cannot be read (`mmcli -i` fails), watch_modem() still succeeds
    //    and ordinary registered dials go to the modem unchanged without delay.
    std::fs::write(dir.path().join("sim_fail"), "1").unwrap();
    std::fs::write(dir.path().join("state"), "registered").unwrap();
    let modem2 = Arc::new(MmcliModemBackend::with_binary(
        mmcli.display().to_string(),
        Duration::from_secs(10),
    ));
    let service2 = CallService::with_parts(
        dir.path().join("calls2"),
        modem2,
        Arc::new(LoopbackCallBridge::new()),
    );
    assert!(matches!(
        service2.watch_modem().await,
        CallModemState::Watching { .. }
    ));
    let ordinary_cases = [
        ("+49 170 1234567", "+491701234567"),
        ("5550100", "5550100"),
        ("+49 11", "+4911"),
        ("+49 5110", "+495110"),
        ("+49 5112", "+495112"),
        ("+44 7999", "+447999"),
        ("+1 23 911", "+123911"),
        ("+31 12", "+3112"),
        ("+39 99", "+3999"),
        ("+41 10", "+4110"),
    ];
    for (raw, expected) in ordinary_cases {
        let placed = service2.place(raw, person("phone")).await.unwrap();
        assert_eq!(placed.number.as_deref(), Some(expected));
    }
    let final_log = std::fs::read_to_string(dir.path().join("log")).unwrap_or_default();
    let registered_dials: Vec<&str> = final_log
        .lines()
        .filter(|line| line.starts_with("dial:state=registered "))
        .collect();
    let expected_registered: Vec<String> = ordinary_cases
        .iter()
        .map(|(_, expected)| format!("dial:state=registered number={expected}"))
        .collect();
    assert_eq!(
        registered_dials,
        expected_registered
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        "ordinary numbers must reach the modem unchanged"
    );
}

#[tokio::test]
async fn row_1371_contact_lookup_runs_at_most_once_per_unknown_caller() {
    let phone = Phone::new("calls-book-contact-lookup-once").await;
    let placed = phone
        .service
        .place("+491709999999", person("phone"))
        .await
        .unwrap();
    assert!(phone.service.begin_contact_lookup(&placed.call_id));
    assert!(
        !phone.service.begin_contact_lookup(&placed.call_id),
        "one lookup at a time"
    );
    phone.service.retry_contact_lookup(&placed.call_id);
    assert!(
        phone.service.begin_contact_lookup(&placed.call_id),
        "an address book that did not answer is asked again"
    );
    phone.service.record_contact_lookup(&placed.call_id, None);
    assert!(
        !phone.service.begin_contact_lookup(&placed.call_id),
        "unknown caller must not trigger repeated Contacts fetches on subsequent call updates"
    );
    assert_eq!(
        phone
            .service
            .open_call(&placed.call_id)
            .unwrap()
            .contact_name,
        None
    );

    let known = phone
        .service
        .place("+491708888888", person("phone"))
        .await
        .unwrap();
    assert!(phone.service.begin_contact_lookup(&known.call_id));
    phone
        .service
        .record_contact_lookup(&known.call_id, Some("Ana Silva"));
    assert!(!phone.service.begin_contact_lookup(&known.call_id));
    assert_eq!(
        phone
            .service
            .open_call(&known.call_id)
            .unwrap()
            .contact_name
            .as_deref(),
        Some("Ana Silva")
    );
}

#[tokio::test]
async fn row_1370_place_for_agent_reserves_call_before_audio_bridge_so_reconcile_never_duplicates()
{
    struct GatedAudioBridge {
        inner: Arc<LoopbackCallBridge>,
        entered_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release_rx: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl CallAudioBridge for GatedAudioBridge {
        fn start_bridge(
            &self,
            call_id: &str,
            audio_use: CallAudioUse,
        ) -> Result<BridgeHandle, DaemonError> {
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release_rx.lock().unwrap().take() {
                let _ = rx.recv();
            }
            self.inner.start_bridge(call_id, audio_use)
        }
        fn stop_bridge(&self, call_id: &str) -> Result<(), DaemonError> {
            self.inner.stop_bridge(call_id)
        }
        fn hand_to_person(&self, call_id: &str) -> Result<(), DaemonError> {
            self.inner.hand_to_person(call_id)
        }
        fn set_audio_route(
            &self,
            call_id: &str,
            muted: bool,
            speaker: bool,
        ) -> Result<(), DaemonError> {
            self.inner.set_audio_route(call_id, muted, speaker)
        }
    }

    let dir = TestTempDir::new("calls-book-r1370-bridge-race");
    let modem = Arc::new(MockModemBackend::new());
    let inner_bridge = Arc::new(LoopbackCallBridge::new());
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let bridge = Arc::new(GatedAudioBridge {
        inner: inner_bridge,
        entered_tx: std::sync::Mutex::new(Some(entered_tx)),
        release_rx: std::sync::Mutex::new(Some(release_rx)),
    });
    let service = service_with_call_voice(dir.path().to_path_buf(), modem.clone(), bridge);
    service.watch_modem().await;

    let agent = AgentBinding {
        system_prompt_additions: None,
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Ask about office hours.".into(),
        opening: None,
        context: Default::default(),
    };
    let svc_for_place = Arc::clone(&service);
    let place_task = tokio::spawn(async move {
        svc_for_place
            .place_for_agent("+491701234567", agent, person("phone"))
            .await
    });

    // Wait until dial() succeeded and start_bridge_blocking() is in flight.
    entered_rx.await.unwrap();
    let mid_reconcile = service.reconcile(12 * 60).await.unwrap();
    assert!(
        mid_reconcile.is_empty(),
        "reconcile must not spawn a phantom PhoneShell call while place_for_agent sets up audio: {mid_reconcile:?}"
    );
    release_tx.send(()).unwrap();

    let PlaceOutcome::Placed(placed) = place_task.await.unwrap().unwrap() else {
        panic!("expected placed agent call");
    };
    let open = service.open_calls();
    assert_eq!(
        open.len(),
        1,
        "must track exactly one call for the modem call, never a duplicate: {open:?}"
    );
    assert_eq!(open[0].call_id, placed.call_id);
    assert!(matches!(open[0].handler, CallHandler::Agent { .. }));
}

#[tokio::test]
async fn row_1370_place_and_place_for_agent_adopt_existing_modem_call_when_reconcile_runs_during_dial(
) {
    struct GatedDialModem {
        inner: Arc<MockModemBackend>,
        entered_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release_rx: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }
    impl GatedDialModem {
        fn arm(
            &self,
        ) -> (
            tokio::sync::oneshot::Receiver<()>,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            *self.entered_tx.lock().unwrap() = Some(entered_tx);
            *self.release_rx.lock().unwrap() = Some(release_rx);
            (entered_rx, release_tx)
        }
    }
    impl ModemBackend for GatedDialModem {
        fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
            self.inner.list_modems()
        }
        fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
            self.inner.list_calls(modem_id)
        }
        fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
            self.inner.list_call_ids(modem_id)
        }
        fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.read_call(modem_id, call_id)
        }
        fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            self.inner.delete_call(modem_id, call_id)
        }
        fn create_and_start_call(
            &self,
            modem_id: &str,
            number: &str,
        ) -> ModemFuture<'_, ModemCall> {
            let inner = Arc::clone(&self.inner);
            let modem_id = modem_id.to_string();
            let number = number.to_string();
            let entered = self.entered_tx.lock().unwrap().take();
            let release = self.release_rx.lock().unwrap().take();
            Box::pin(async move {
                let call = inner.create_and_start_call(&modem_id, &number).await?;
                if let Some(tx) = entered {
                    let _ = tx.send(());
                }
                if let Some(rx) = release {
                    let _ = rx.await;
                }
                Ok(call)
            })
        }
        fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.accept_call(modem_id, call_id)
        }
        fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            self.inner.hangup_call(modem_id, call_id)
        }
        fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
            self.inner.send_dtmf(modem_id, call_id, tones)
        }
    }

    let dir = TestTempDir::new("calls-book-r1370-dial-race");
    let inner_modem = Arc::new(MockModemBackend::new());
    let modem = Arc::new(GatedDialModem {
        inner: Arc::clone(&inner_modem),
        entered_tx: std::sync::Mutex::new(None),
        release_rx: std::sync::Mutex::new(None),
    });
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service = service_with_call_voice(dir.path().to_path_buf(), modem.clone(), bridge);
    service.watch_modem().await;

    // 1. Person place() racing reconcile() while dial() is still awaiting return.
    let (entered_rx, release_tx) = modem.arm();
    let svc_person = Arc::clone(&service);
    let place_task =
        tokio::spawn(async move { svc_person.place("+491709991111", person("phone")).await });
    entered_rx.await.unwrap();
    let early = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(early.len(), 1, "reconcile sees the modem call during dial");
    let early_id = early[0].call_id.clone();
    release_tx.send(()).unwrap();

    let placed = place_task.await.unwrap().unwrap();
    assert_eq!(
        placed.call_id, early_id,
        "place() must reuse the existing call_id instead of creating a duplicate Recents row"
    );
    assert_eq!(placed.audit.handler_chosen_by, Some(person("phone")));
    assert_eq!(service.open_calls().len(), 1);
    let modem_call_id = inner_modem.list_calls("0").await.unwrap()[0].id.clone();
    inner_modem.remote_hangup("0", &modem_call_id).unwrap();
    let ended = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].call_id, early_id);
    assert!(service.open_calls().is_empty());

    // 2. Agent place_for_agent() racing reconcile() while dial() is still awaiting return.
    let (entered_rx, release_tx) = modem.arm();
    let agent = AgentBinding {
        system_prompt_additions: None,
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Ask about office hours.".into(),
        opening: None,
        context: Default::default(),
    };
    let svc_agent = Arc::clone(&service);
    let agent_task = tokio::spawn(async move {
        svc_agent
            .place_for_agent("+491709992222", agent, person("phone"))
            .await
    });
    entered_rx.await.unwrap();
    let early_agent = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(early_agent.len(), 1);
    let early_agent_id = early_agent[0].call_id.clone();
    release_tx.send(()).unwrap();

    let PlaceOutcome::Placed(placed_agent) = agent_task.await.unwrap().unwrap() else {
        panic!("expected placed agent call");
    };
    assert_eq!(
        placed_agent.call_id, early_agent_id,
        "place_for_agent() must reuse and upgrade the existing call_id"
    );
    assert!(matches!(placed_agent.handler, CallHandler::Agent { .. }));
    assert_eq!(service.open_calls().len(), 1);
}

#[tokio::test]
async fn row_1370_place_for_agent_cleans_up_reserved_call_when_audio_bridge_fails() {
    struct FailingAudio;
    impl CallAudioBridge for FailingAudio {
        fn start_bridge(&self, _: &str, _: CallAudioUse) -> Result<BridgeHandle, DaemonError> {
            Err(refuse("calls_audio_path_missing", "no in-call path", false))
        }
        fn stop_bridge(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn hand_to_person(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn set_audio_route(&self, _: &str, _: bool, _: bool) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    let dir = TestTempDir::new("calls-book-r1370-bridge-fail");
    let modem = Arc::new(MockModemBackend::new());
    let service = service_with_call_voice(
        dir.path().to_path_buf(),
        modem.clone(),
        Arc::new(FailingAudio),
    );
    service.watch_modem().await;
    let agent = AgentBinding {
        system_prompt_additions: None,
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Ask about office hours.".into(),
        opening: None,
        context: Default::default(),
    };
    let err = service
        .place_for_agent("+491709993333", agent, person("phone"))
        .await
        .err()
        .expect("expected bridge failure");
    assert_eq!(code(&err), "calls_audio_path_missing");
    assert!(
        service.open_calls().is_empty(),
        "failed audio setup must remove reserved TrackedCall"
    );
    assert!(
        service.take_unpublished().is_empty(),
        "unadopted failed setup must not publish a phantom history row"
    );
}

#[tokio::test]
async fn row_1370_adopted_call_on_bridge_failure_stays_reserved_through_hangup_and_ends_durable_row(
) {
    struct FailingAudio;
    impl CallAudioBridge for FailingAudio {
        fn start_bridge(&self, _: &str, _: CallAudioUse) -> Result<BridgeHandle, DaemonError> {
            Err(refuse("calls_audio_path_missing", "no in-call path", false))
        }
        fn stop_bridge(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn hand_to_person(&self, _: &str) -> Result<(), DaemonError> {
            Ok(())
        }
        fn set_audio_route(&self, _: &str, _: bool, _: bool) -> Result<(), DaemonError> {
            Ok(())
        }
    }

    struct DialAndHangupGatedModem {
        inner: Arc<MockModemBackend>,
        dial_entered_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        dial_release_rx: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
        hangup_entered_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        hangup_release_rx: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }
    impl ModemBackend for DialAndHangupGatedModem {
        fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
            self.inner.list_modems()
        }
        fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
            self.inner.list_calls(modem_id)
        }
        fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
            self.inner.list_call_ids(modem_id)
        }
        fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.read_call(modem_id, call_id)
        }
        fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            self.inner.delete_call(modem_id, call_id)
        }
        fn create_and_start_call(
            &self,
            modem_id: &str,
            number: &str,
        ) -> ModemFuture<'_, ModemCall> {
            let inner = Arc::clone(&self.inner);
            let modem_id = modem_id.to_string();
            let number = number.to_string();
            let entered = self.dial_entered_tx.lock().unwrap().take();
            let release = self.dial_release_rx.lock().unwrap().take();
            Box::pin(async move {
                let call = inner.create_and_start_call(&modem_id, &number).await?;
                if let Some(tx) = entered {
                    let _ = tx.send(());
                }
                if let Some(rx) = release {
                    let _ = rx.await;
                }
                Ok(call)
            })
        }
        fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.accept_call(modem_id, call_id)
        }
        fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            let inner = Arc::clone(&self.inner);
            let modem_id = modem_id.to_string();
            let call_id = call_id.to_string();
            let entered = self.hangup_entered_tx.lock().unwrap().take();
            let release = self.hangup_release_rx.lock().unwrap().take();
            Box::pin(async move {
                if let Some(tx) = entered {
                    let _ = tx.send(());
                }
                if let Some(rx) = release {
                    let _ = rx.await;
                }
                inner.hangup_call(&modem_id, &call_id).await
            })
        }
        fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
            self.inner.send_dtmf(modem_id, call_id, tones)
        }
    }

    let dir = TestTempDir::new("calls-book-r1370-adopted-bridge-fail");
    let store =
        crate::durable_state::DurableKernelStateStore::open(dir.path().join("state.sqlite3"))
            .unwrap();
    let inner_modem = Arc::new(MockModemBackend::new());
    let (dial_entered_tx, dial_entered_rx) = tokio::sync::oneshot::channel();
    let (dial_release_tx, dial_release_rx) = tokio::sync::oneshot::channel();
    let (hangup_entered_tx, hangup_entered_rx) = tokio::sync::oneshot::channel();
    let (hangup_release_tx, hangup_release_rx) = tokio::sync::oneshot::channel();
    let modem = Arc::new(DialAndHangupGatedModem {
        inner: inner_modem,
        dial_entered_tx: std::sync::Mutex::new(Some(dial_entered_tx)),
        dial_release_rx: std::sync::Mutex::new(Some(dial_release_rx)),
        hangup_entered_tx: std::sync::Mutex::new(Some(hangup_entered_tx)),
        hangup_release_rx: std::sync::Mutex::new(Some(hangup_release_rx)),
    });
    let service = service_with_call_voice(dir.path().to_path_buf(), modem, Arc::new(FailingAudio));
    service.watch_modem().await;

    let agent = AgentBinding {
        system_prompt_additions: None,
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Ask about office hours.".into(),
        opening: None,
        context: Default::default(),
    };
    let svc_for_place = Arc::clone(&service);
    let place_task = tokio::spawn(async move {
        svc_for_place
            .place_for_agent("+491709994444", agent, person("phone"))
            .await
    });

    // 1. Reconcile sees the outgoing modem call while dial() is still awaiting and persists it.
    dial_entered_rx.await.unwrap();
    let early = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(early.len(), 1);
    let adopted_id = early[0].call_id.clone();
    store.save_call(&early[0], &[]).unwrap();
    dial_release_tx.send(()).unwrap();

    // 2. Audio bridge fails; while hangup is still in flight, reconcile must not spawn a second ID.
    hangup_entered_rx.await.unwrap();
    let mid_hangup = service.reconcile(12 * 60).await.unwrap();
    assert!(
        mid_hangup.is_empty(),
        "reservation must stay intact through hangup so reconcile never creates a second ID: {mid_hangup:?}"
    );
    hangup_release_tx.send(()).unwrap();

    let err = place_task
        .await
        .unwrap()
        .err()
        .expect("expected bridge failure");
    assert_eq!(code(&err), "calls_audio_path_missing");
    assert!(service.open_calls().is_empty());

    // 3. The adopted row is queued in unpublished with an ended state and end timestamp,
    //    so persisting it closes the single Recents row without duplicating it.
    let unpublished = service.take_unpublished();
    assert_eq!(unpublished.len(), 1, "expected ended record for adopted ID");
    assert_eq!(unpublished[0].call_id, adopted_id);
    assert_eq!(
        unpublished[0].state,
        CallState::Ended {
            reason: CallEndReason::Dropped
        }
    );
    assert!(unpublished[0].ended_at_ms.is_some());
    store.save_call(&unpublished[0], &[]).unwrap();

    // 4. Subsequent reconcile sees the terminated modem call and produces nothing.
    assert!(service.reconcile(12 * 60).await.unwrap().is_empty());
    let history = store.call_history(None, 10).unwrap();
    assert_eq!(
        history.len(),
        1,
        "must keep exactly one durable Recents row"
    );
    assert_eq!(history[0].call_id, adopted_id);
    assert_eq!(
        history[0].state,
        CallState::Ended {
            reason: CallEndReason::Dropped
        }
    );
    assert!(history[0].ended_at_ms.is_some());
}

#[tokio::test]
async fn hangup_is_idempotent_when_modem_rejects_already_terminated_call_and_propagates_live_error()
{
    use std::sync::atomic::{AtomicBool, Ordering};

    struct GenericHangupFailModem {
        inner: Arc<MockModemBackend>,
        fail_hangup_generic: AtomicBool,
    }

    impl ModemBackend for GenericHangupFailModem {
        fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
            self.inner.list_modems()
        }
        fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
            self.inner.list_calls(modem_id)
        }
        fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
            self.inner.list_call_ids(modem_id)
        }
        fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.read_call(modem_id, call_id)
        }
        fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            self.inner.delete_call(modem_id, call_id)
        }
        fn create_and_start_call(
            &self,
            modem_id: &str,
            number: &str,
        ) -> ModemFuture<'_, ModemCall> {
            self.inner.create_and_start_call(modem_id, number)
        }
        fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.accept_call(modem_id, call_id)
        }
        fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            if self.fail_hangup_generic.load(Ordering::SeqCst) {
                return Box::pin(async {
                    Err(super::refuse(
                        "calls_modem_command_failed",
                        "The phone couldn’t do that. Check your SIM and mobile service, then try again.",
                        true,
                    ))
                });
            }
            self.inner.hangup_call(modem_id, call_id)
        }
        fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
            self.inner.send_dtmf(modem_id, call_id, tones)
        }
    }

    let dir = TestTempDir::new("calls-book-idempotent-hangup");
    let inner = Arc::new(MockModemBackend::new());
    let modem = Arc::new(GenericHangupFailModem {
        inner: Arc::clone(&inner),
        fail_hangup_generic: AtomicBool::new(true),
    });
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::clone(&modem) as Arc<dyn ModemBackend>,
        Arc::clone(&bridge) as Arc<dyn CallAudioBridge>,
    );
    service.watch_modem().await;

    let incoming = inner.simulate_incoming_call("0", "+491701234567").unwrap();
    let ringing = service.reconcile(12 * 60).await.unwrap().remove(0);
    service
        .answer(&ringing.call_id, person("phone"))
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !bridge.is_bridged(&incoming.id) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        bridge.is_bridged(&incoming.id),
        "audio bridge should attach after answer"
    );

    // 1. While the modem call is still Active, a generic modem failure must still propagate.
    let err = service
        .hangup(&ringing.call_id, person("phone"))
        .await
        .expect_err("hangup failure on a still-active call must not be swallowed");
    assert_eq!(code(&err), "calls_modem_command_failed");
    assert!(bridge.is_bridged(&incoming.id));

    // 2. Once the remote caller ends the call (modem state = Terminated), a generic
    //    `calls_modem_command_failed` from `mmcli --hangup` must succeed idempotently.
    inner.remote_hangup("0", &incoming.id).unwrap();
    let ended = service
        .hangup(&ringing.call_id, person("phone"))
        .await
        .expect("hangup of an already-terminated call must be idempotent");
    assert!(matches!(ended.state, CallState::Ended { .. }));
    assert!(!bridge.is_bridged(&incoming.id));
    assert!(service.open_calls().is_empty());
}

#[tokio::test]
async fn row_1289_decline_refuses_to_claim_ended_when_modem_keeps_ringing() {
    let phone = Phone::new("calls-book-1289-stuck").await;
    let (ringing, modem_call) = phone.ring("+491705550111").await;
    phone.modem.set_hangup_noop_count("0", &modem_call, 10);

    let error = phone
        .service
        .decline(&ringing.call_id, person("phone"))
        .await
        .unwrap_err();
    assert_eq!(code(&error), "call_decline_not_confirmed");
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::RingingIn,
        "modem call is still ringing"
    );
    assert_eq!(
        phone.service.open_calls(),
        vec![ringing.clone()],
        "kernel keeps the real RingingIn state instead of claiming Declined"
    );

    // Once the modem accepts and terminates, a subsequent decline succeeds cleanly.
    phone.modem.set_hangup_noop_count("0", &modem_call, 0);
    let declined = phone
        .service
        .decline(&ringing.call_id, person("phone"))
        .await
        .unwrap();
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Terminated
    );
    assert!(phone.service.open_calls().is_empty());
}

#[tokio::test]
async fn row_1289_decline_retries_when_first_hangup_leaves_call_ringing_and_isolates_other_lines() {
    let phone = Phone::new("calls-book-1289-retry").await;
    let (active_ring, active_modem) = phone.ring("+491705550112").await;
    phone
        .service
        .answer(&active_ring.call_id, person("phone"))
        .await
        .unwrap();

    let (second_ring, second_modem) = phone.ring("+491705550113").await;
    // First hangup returns Ok(()) without terminating; second terminates.
    phone.modem.set_hangup_noop_count("0", &second_modem, 1);

    let declined = phone
        .service
        .decline(&second_ring.call_id, person("phone"))
        .await
        .unwrap();
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(
        phone.modem.get_call("0", &second_modem).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(
        phone.modem.get_call("0", &active_modem).unwrap().state,
        ModemCallState::Active,
        "declining the ringing line must never touch another active line"
    );
    let hangups = phone.modem.hangup_history();
    assert_eq!(
        hangups,
        vec![
            ("0".to_string(), second_modem.clone()),
            ("0".to_string(), second_modem.clone()),
        ]
    );

    // If an incoming call already ended on the network before Decline runs,
    // Decline must not fabricate Declined; natural expiry stays Missed.
    let (expiring, expiring_modem) = phone.ring("+491705550114").await;
    phone.modem.remote_hangup("0", &expiring_modem).unwrap();
    let err = phone
        .service
        .decline(&expiring.call_id, person("phone"))
        .await
        .unwrap_err();
    assert_eq!(code(&err), "call_not_found");
    let reconciled = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(reconciled.len(), 1);
    assert_eq!(
        reconciled[0].state,
        CallState::Ended {
            reason: CallEndReason::Missed
        }
    );
}

#[tokio::test]
async fn row_1289_decline_keeps_ringing_state_when_modem_hangup_errors_and_retries_on_transient_error(
) {
    let phone = Phone::new("calls-book-1289-error").await;
    let (ringing, modem_call) = phone.ring("+491705550115").await;
    phone.modem.set_hangup_error_count("0", &modem_call, 10);

    let err = phone
        .service
        .decline(&ringing.call_id, person("phone"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            code(&err),
            "call_decline_not_confirmed" | "call_decline_failed"
        ),
        "unexpected error code: {err:?}"
    );
    assert_eq!(
        phone.service.open_calls(),
        vec![ringing.clone()],
        "failed decline must not drop the call or claim Declined"
    );

    // One transient error followed by success recovers inside a single Decline request.
    phone.modem.set_hangup_error_count("0", &modem_call, 1);
    let declined = phone
        .service
        .decline(&ringing.call_id, person("phone"))
        .await
        .unwrap();
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Terminated
    );
    assert!(phone.service.open_calls().is_empty());
}

#[tokio::test]
async fn row_1289_decline_respects_overall_deadline_on_slow_modem() {
    struct SlowModem {
        inner: Arc<MockModemBackend>,
    }
    impl ModemBackend for SlowModem {
        fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
            self.inner.list_modems()
        }
        fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
            self.inner.list_calls(modem_id)
        }
        fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
            self.inner.list_call_ids(modem_id)
        }
        fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.read_call(modem_id, call_id)
        }
        fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            self.inner.delete_call(modem_id, call_id)
        }
        fn get_call_detail(
            &self,
            _modem_id: &str,
            _call_id: &str,
        ) -> ModemFuture<'_, Option<ModemCall>> {
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Ok(None)
            })
        }
        fn create_and_start_call(
            &self,
            modem_id: &str,
            number: &str,
        ) -> ModemFuture<'_, ModemCall> {
            self.inner.create_and_start_call(modem_id, number)
        }
        fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.accept_call(modem_id, call_id)
        }
        fn hangup_call(&self, _modem_id: &str, _call_id: &str) -> ModemFuture<'_, ()> {
            Box::pin(async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Ok(())
            })
        }
        fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
            self.inner.send_dtmf(modem_id, call_id, tones)
        }
    }

    let dir = TestTempDir::new("calls-book-1289-deadline");
    let inner = Arc::new(MockModemBackend::new());
    let backend = Arc::new(SlowModem {
        inner: inner.clone(),
    });
    let service = CallService::with_parts_and_decline_timeout(
        dir.path().to_path_buf(),
        backend,
        Arc::new(LoopbackCallBridge::new()),
        std::time::Duration::from_millis(250),
    );
    service.watch_modem().await;
    inner.simulate_incoming_call("0", "+491705550116").unwrap();
    let ringing = service.reconcile(12 * 60).await.unwrap().remove(0);

    let started = std::time::Instant::now();
    let err = service
        .decline(&ringing.call_id, person("phone"))
        .await
        .unwrap_err();
    let elapsed = started.elapsed();

    assert!(
        elapsed < std::time::Duration::from_millis(900),
        "decline must obey overall deadline instead of stacking multi-second awaits; elapsed={elapsed:?}"
    );
    assert!(
        matches!(
            code(&err),
            "call_decline_failed" | "call_decline_not_confirmed"
        ),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        service.open_calls(),
        vec![ringing],
        "slow/timed-out decline must keep RingingIn open"
    );
}

#[tokio::test]
async fn row_1289_generic_decline_refuses_externally_answered_call_before_and_between_attempts() {
    // Case A: Call is answered externally on the modem (Active) BEFORE Decline runs ->
    // precheck must return call_not_ringing with 0 hangups and leave the call Active.
    let phone = Phone::new("calls-book-1289-ext-answer-pre").await;
    let (ringing, modem_call) = phone.ring("+491705550117").await;
    phone.modem.accept_call("0", &modem_call).await.unwrap();

    let err = phone
        .service
        .decline(&ringing.call_id, person("phone"))
        .await
        .unwrap_err();
    assert_eq!(code(&err), "call_not_ringing");
    assert!(
        phone.modem.hangup_history().is_empty(),
        "must issue 0 hangups when call was already answered externally"
    );
    assert_eq!(
        phone.modem.get_call("0", &modem_call).unwrap().state,
        ModemCallState::Active
    );

    // Case B: Attempt 0 hangup is a no-op, and BEFORE attempt 1 the call is answered externally
    // (Active) on the modem -> retry loop must stop with call_not_ringing and NEVER send a second
    // hangup against the Active call.
    struct AnswerAfterFirstHangup {
        inner: Arc<MockModemBackend>,
        hangups: std::sync::atomic::AtomicUsize,
    }
    impl ModemBackend for AnswerAfterFirstHangup {
        fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
            self.inner.list_modems()
        }
        fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
            self.inner.list_calls(modem_id)
        }
        fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
            self.inner.list_call_ids(modem_id)
        }
        fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.read_call(modem_id, call_id)
        }
        fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            self.inner.delete_call(modem_id, call_id)
        }
        fn get_call_detail(
            &self,
            modem_id: &str,
            call_id: &str,
        ) -> ModemFuture<'_, Option<ModemCall>> {
            self.inner.get_call_detail(modem_id, call_id)
        }
        fn create_and_start_call(
            &self,
            modem_id: &str,
            number: &str,
        ) -> ModemFuture<'_, ModemCall> {
            self.inner.create_and_start_call(modem_id, number)
        }
        fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
            self.inner.accept_call(modem_id, call_id)
        }
        fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
            let n = self
                .hangups
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let inner = self.inner.clone();
            let modem_id = modem_id.to_string();
            let call_id = call_id.to_string();
            Box::pin(async move {
                if n == 0 {
                    // Simulate an external answer racing right after the ineffective first hangup.
                    let _ = inner.accept_call(&modem_id, &call_id).await;
                    Ok(())
                } else {
                    inner.hangup_call(&modem_id, &call_id).await
                }
            })
        }
        fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
            self.inner.send_dtmf(modem_id, call_id, tones)
        }
    }

    let dir = TestTempDir::new("calls-book-1289-ext-answer-mid");
    let inner = Arc::new(MockModemBackend::new());
    let wrapper = Arc::new(AnswerAfterFirstHangup {
        inner: inner.clone(),
        hangups: std::sync::atomic::AtomicUsize::new(0),
    });
    let svc = CallService::with_parts(
        dir.path().to_path_buf(),
        wrapper.clone(),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc.watch_modem().await;
    let modem_call2 = inner
        .simulate_incoming_call("0", "+491705550118")
        .unwrap()
        .id;
    let ringing2 = svc.reconcile(12 * 60).await.unwrap().remove(0);

    let err2 = svc
        .decline(&ringing2.call_id, person("phone"))
        .await
        .unwrap_err();
    assert_eq!(code(&err2), "call_not_ringing");
    assert_eq!(
        wrapper.hangups.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "must stop after observing Active and NEVER send a second hangup"
    );
    assert_eq!(
        inner.get_call("0", &modem_call2).unwrap().state,
        ModemCallState::Active
    );
}

#[tokio::test]
async fn row_2542_outgoing_call_end_causes_distinguish_busy_declined_refused_credit_network_and_no_answer(
) {
    use super::qmi_voice::{QmiCallEndRecord, QmiVoiceCallEndReason, QmiVoiceDirection};
    use super::watcher::{ModemCallStateChanged, ModemCallStateReason};
    use crate::local::CallEndCause;

    let phone = Phone::new("calls-2542-causes").await;

    // 1. RefusedOrBusy without a QMI reason -> RemoteEnded + BusyOrRefused (never operator or credit).
    let placed_snapshot = phone
        .service
        .place("+14155550101", person("phone"))
        .await
        .unwrap();
    let (_, modem_call_id) = phone
        .service
        .modem_identity(&placed_snapshot.call_id)
        .expect("modem identity");
    assert_eq!(placed_snapshot.state, CallState::Dialing);
    phone
        .service
        .record_modem_state_changed(ModemCallStateChanged {
            call_id: modem_call_id.clone(),
            old_state: Some(ModemCallState::Dialing),
            new_state: ModemCallState::Terminated,
            reason: ModemCallStateReason::RefusedOrBusy,
        });
    phone.modem.remote_hangup("0", &modem_call_id).unwrap();
    phone.modem.delete_call("0", &modem_call_id).await.unwrap();
    let ended = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended.len(), 1);
    assert_eq!(
        ended[0].state,
        CallState::Ended {
            reason: CallEndReason::RemoteEnded
        }
    );
    assert_eq!(ended[0].end_cause, Some(CallEndCause::BusyOrRefused));
    assert!(ended[0].answered_at_ms.is_none());

    // 2. Called person is busy (QMI USER_BUSY) -> RemoteEnded + Busy.
    let snap_busy = phone
        .service
        .place("+14155550102", person("phone"))
        .await
        .unwrap();
    let (_, id_busy) = phone.service.modem_identity(&snap_busy.call_id).unwrap();
    phone
        .service
        .record_modem_state_changed(ModemCallStateChanged {
            call_id: id_busy.clone(),
            old_state: Some(ModemCallState::RingingOut),
            new_state: ModemCallState::Terminated,
            reason: ModemCallStateReason::RefusedOrBusy,
        });
    phone.service.record_qmi_call_end_reason(QmiCallEndRecord {
        qmi_call_id: 1,
        direction: QmiVoiceDirection::Mo,
        number: Some("+14155550102".into()),
        end_reason: QmiVoiceCallEndReason::USER_BUSY,
        observed_at_ms: crate::session::unix_epoch_ms(),
    });
    phone.modem.remote_hangup("0", &id_busy).unwrap();
    let ended_busy = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended_busy.len(), 1);
    assert_eq!(
        ended_busy[0].state,
        CallState::Ended {
            reason: CallEndReason::RemoteEnded
        }
    );
    assert_eq!(ended_busy[0].end_cause, Some(CallEndCause::Busy));

    // 3. Called person declines (QMI CALL_REJECTED / REJECTED_BY_USER) -> Declined + Declined.
    let snap_dec = phone
        .service
        .place("+14155550103", person("phone"))
        .await
        .unwrap();
    let (_, id_dec) = phone.service.modem_identity(&snap_dec.call_id).unwrap();
    phone
        .service
        .record_modem_state_changed(ModemCallStateChanged {
            call_id: id_dec.clone(),
            old_state: Some(ModemCallState::RingingOut),
            new_state: ModemCallState::Terminated,
            reason: ModemCallStateReason::RefusedOrBusy,
        });
    phone.service.record_qmi_call_end_reason(QmiCallEndRecord {
        qmi_call_id: 2,
        direction: QmiVoiceDirection::Mo,
        number: Some("+14155550103".into()),
        end_reason: QmiVoiceCallEndReason::CALL_REJECTED,
        observed_at_ms: crate::session::unix_epoch_ms(),
    });
    phone.modem.remote_hangup("0", &id_dec).unwrap();
    let ended_dec = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended_dec.len(), 1);
    assert_eq!(
        ended_dec[0].state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(ended_dec[0].end_cause, Some(CallEndCause::Declined));

    // 4. Operator/credit rejection (QMI NO_FUNDS) -> Dropped + CreditOrBarred.
    let snap_funds = phone
        .service
        .place("+14155550104", person("phone"))
        .await
        .unwrap();
    let (_, id_funds) = phone.service.modem_identity(&snap_funds.call_id).unwrap();
    phone
        .service
        .record_modem_state_changed(ModemCallStateChanged {
            call_id: id_funds.clone(),
            old_state: Some(ModemCallState::RingingOut),
            new_state: ModemCallState::Terminated,
            reason: ModemCallStateReason::Terminated,
        });
    phone.service.record_qmi_call_end_reason(QmiCallEndRecord {
        qmi_call_id: 3,
        direction: QmiVoiceDirection::Mo,
        number: Some("+14155550104".into()),
        end_reason: QmiVoiceCallEndReason::NO_FUNDS,
        observed_at_ms: crate::session::unix_epoch_ms(),
    });
    phone.modem.remote_hangup("0", &id_funds).unwrap();
    let ended_funds = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended_funds.len(), 1);
    assert_eq!(
        ended_funds[0].state,
        CallState::Ended {
            reason: CallEndReason::Dropped
        }
    );
    assert_eq!(ended_funds[0].end_cause, Some(CallEndCause::CreditOrBarred));

    // 5. Network failure (QMI NO_SERVICE) -> Dropped + Network (never claims credit).
    let snap_net = phone
        .service
        .place("+14155550105", person("phone"))
        .await
        .unwrap();
    let (_, id_net) = phone.service.modem_identity(&snap_net.call_id).unwrap();
    phone.service.record_qmi_call_end_reason(QmiCallEndRecord {
        qmi_call_id: 4,
        direction: QmiVoiceDirection::Mo,
        number: Some("+14155550105".into()),
        end_reason: QmiVoiceCallEndReason::NO_SERVICE,
        observed_at_ms: crate::session::unix_epoch_ms(),
    });
    phone.modem.remote_hangup("0", &id_net).unwrap();
    let ended_net = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended_net.len(), 1);
    assert_eq!(
        ended_net[0].state,
        CallState::Ended {
            reason: CallEndReason::Dropped
        }
    );
    assert_eq!(ended_net[0].end_cause, Some(CallEndCause::Network));

    // 6. Rang out without answer (QMI NO_USER_RESPONDING) -> RemoteEnded + NoAnswer.
    let snap_no_ans = phone
        .service
        .place("+14155550106", person("phone"))
        .await
        .unwrap();
    let (_, id_no_ans) = phone.service.modem_identity(&snap_no_ans.call_id).unwrap();
    phone
        .service
        .record_modem_state_changed(ModemCallStateChanged {
            call_id: id_no_ans.clone(),
            old_state: Some(ModemCallState::RingingOut),
            new_state: ModemCallState::Terminated,
            reason: ModemCallStateReason::Terminated,
        });
    phone.service.record_qmi_call_end_reason(QmiCallEndRecord {
        qmi_call_id: 5,
        direction: QmiVoiceDirection::Mo,
        number: Some("+14155550106".into()),
        end_reason: QmiVoiceCallEndReason::NO_USER_RESPONDING,
        observed_at_ms: crate::session::unix_epoch_ms(),
    });
    phone.modem.remote_hangup("0", &id_no_ans).unwrap();
    let ended_no_ans = phone.service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ended_no_ans.len(), 1);
    assert_eq!(
        ended_no_ans[0].state,
        CallState::Ended {
            reason: CallEndReason::RemoteEnded
        }
    );
    assert_eq!(ended_no_ans[0].end_cause, Some(CallEndCause::NoAnswer));
}

#[cfg(unix)]
async fn roaming_emergency_phone(name: &str) -> (TestTempDir, Arc<CallService>, AgentBinding) {
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Duration;

    let dir = TestTempDir::new(name);
    let mmcli = dir.path().join("mmcli");
    // Simulated Finnish SIM on a German network. The modem starts unregistered.
    // No real emergency number is ever dialled.
    std::fs::write(
        &mmcli,
        r#"#!/bin/sh
cd "$(dirname "$0")"
case "$*" in
  "-J -L") echo '{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}' ;;
  "-J -m 0")
    STATE=$(cat state 2>/dev/null || echo searching)
    echo "{\"modem\":{\"dbus-path\":\"/org/freedesktop/ModemManager1/Modem/0\",\"generic\":{\"state\":\"$STATE\",\"sim\":\"/org/freedesktop/ModemManager1/SIM/0\"},\"3gpp\":{\"operator-code\":\"26201\",\"registration-state\":\"roaming\"},\"voice\":{\"call\":[]}}}"
    ;;
  "-J -i 0")
    echo sim_read >> log
    if [ -f sim_fail ]; then exit 1; fi
    echo '{"sim":{"dbus-path":"/org/freedesktop/ModemManager1/SIM/0","properties":{"operator-code":"24405","emergency-numbers":["5550198","0405550101"]}}}'
    ;;
  "-J -m 0 --voice-list-calls") echo '{"modem.voice.call":[]}' ;;
  *--voice-create-call=*)
    echo "dial:$*" >> log
    echo /org/freedesktop/ModemManager1/Call/4
    ;;
  *"--start"*) : ;;
  *"-o 4"*)
    echo '{"call":{"dbus-path":"/org/freedesktop/ModemManager1/Call/4","properties":{"number":"5550198","direction":"outgoing","state":"active"}}}'
    ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&mmcli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let modem = Arc::new(MmcliModemBackend::with_binary(
        mmcli.display().to_string(),
        Duration::from_secs(10),
    ));
    let service = CallService::with_parts(
        dir.path().join("calls"),
        modem,
        Arc::new(LoopbackCallBridge::new()),
    );
    assert!(matches!(
        service.watch_modem().await,
        CallModemState::Watching { .. }
    ));

    let agent = AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room".into(),
        agent_id: "agent".into(),
        instruction: "ask for help".into(),
        opening: None,
        context: Default::default(),
        system_prompt_additions: None,
    };

    (dir, service, agent)
}

#[cfg(unix)]
#[tokio::test]
async fn row_2636_saved_emergency_contacts_bypass_country_qualification_and_refuse_handover() {
    use super::dial_country::DialSource::SavedContactWithoutCountryCode as Saved;
    use futures_util::FutureExt as _;

    let (dir, service, agent) = roaming_emergency_phone("calls-row-2636-saved").await;
    std::fs::write(dir.path().join("state"), "registered").unwrap();
    // The adjacent ordinary contact proves the home-country rewrite is active.
    let ordinary = service
        .place_with_source("0405550102", Saved, person("phone"))
        .await
        .unwrap();
    assert_eq!(ordinary.number.as_deref(), Some("+358405550102"));

    for (number, modem_number) in [
        ("0405550101", "0405550101"),
        ("+3585550198", "5550198"),
        ("003585550198", "5550198"),
        ("+358112", "112"),
    ] {
        let placed = service
            .place_with_source(number, Saved, person("phone"))
            .await
            .unwrap();
        assert_eq!(placed.number.as_deref(), Some(number));
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(
            log.lines().last().unwrap(),
            format!("dial:-m 0 --voice-create-call=number={modem_number}")
        );
        let refusal = service
            .hand_to_agent(&placed.call_id, agent.clone(), person("phone"))
            .now_or_never()
            .expect("emergency handover must be refused before waiting for audio")
            .err()
            .expect("emergency call must stay with the person");
        assert!(
            refusal
                .to_string()
                .contains("An emergency call stays with you"),
            "{refusal}"
        );
        assert!(matches!(
            service
                .place_for_agent_with_source(number, Saved, agent.clone(), person("phone"))
                .now_or_never()
                .expect("an agent emergency dial must be refused immediately")
                .unwrap(),
            PlaceOutcome::EmergencyNumber(_)
        ));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("log")).unwrap(),
            log
        );
    }
}
