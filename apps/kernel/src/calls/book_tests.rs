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

#[tokio::test]
async fn row_1371_contact_lookup_runs_at_most_once_per_unknown_caller() {
    let phone = Phone::new("calls-book-contact-lookup-once").await;
    let placed = phone
        .service
        .place("+491709999999", person("phone"))
        .await
        .unwrap();
    assert!(phone.service.needs_contact_lookup(&placed.call_id));
    phone.service.record_contact_lookup(&placed.call_id, None);
    assert!(
        !phone.service.needs_contact_lookup(&placed.call_id),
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
    assert!(phone.service.needs_contact_lookup(&known.call_id));
    phone
        .service
        .record_contact_lookup(&known.call_id, Some("Ana Silva"));
    assert!(!phone.service.needs_contact_lookup(&known.call_id));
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
