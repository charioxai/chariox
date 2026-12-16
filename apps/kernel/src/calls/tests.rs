use std::sync::Arc;

use super::*;
use crate::test_temp_dir::TestTempDir;

#[test]
fn normalize_phone_number_accepts_e164_and_rejects_malformed_inputs() {
    assert_eq!(
        normalize_phone_number("+1 (415) 555-0199").unwrap(),
        "+14155550199"
    );
    assert_eq!(
        normalize_phone_number("  +44 20 7946 0958  ").unwrap(),
        "+442079460958"
    );
    assert_eq!(normalize_phone_number("+1234567").unwrap(), "+1234567");
    assert_eq!(
        normalize_phone_number("+123456789012345").unwrap(),
        "+123456789012345"
    );

    // Reject empty, missing '+', too short/long, letters, control chars, option injection.
    for invalid in [
        "",
        "   ",
        "14155550199",
        "+123456",
        "+1234567890123456",
        "+1-415-ABC-0199",
        "+14155550199\n",
        "+14155550199\0",
        "+14155550199\t",
        "++14155550199",
        "--help",
        "+14155550199;rm -rf /",
    ] {
        assert!(
            normalize_phone_number(invalid).is_err(),
            "expected `{invalid}` to be rejected"
        );
    }
}

#[test]
fn call_policy_defaults_ring_the_person_and_blocklist_always_wins() {
    let default_policy = CallPolicy::default();
    assert_eq!(default_policy.inbound_mode, InboundCallMode::AskOwner);
    assert!(default_policy.outbound_requires_confirmation);
    assert_eq!(
        default_policy.max_call_duration_secs,
        DEFAULT_MAX_CALL_DURATION_SECS
    );

    assert!(matches!(
        default_policy.evaluate_inbound("+14155550101", 600),
        InboundDecision::AskOwner { .. }
    ));
    assert!(matches!(
        CallPolicy {
            blocked_numbers: vec!["+14155550101".to_string()],
            ..CallPolicy::default()
        }
        .evaluate_inbound("+14155550101", 600),
        InboundDecision::Decline { .. }
    ));
    assert_eq!(
        default_policy.evaluate_outbound("+1 (415) 555-0101"),
        OutboundDecision::RequireOwnerConfirmation {
            number: "+14155550101".to_string()
        }
    );

    // Blocklist beats allowlist for both inbound and outbound.
    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AutoAnswerAllowed,
        allowed_numbers: vec!["+1 (415) 555-0101".to_string()],
        blocked_numbers: vec!["+14155550101".to_string()],
        outbound_requires_confirmation: false,
        outbound_allowed_numbers: vec!["+14155550101".to_string()],
        ..CallPolicy::default()
    };
    assert!(matches!(
        policy.evaluate_inbound("+14155550101", 600),
        InboundDecision::Decline { .. }
    ));
    assert!(matches!(
        policy.evaluate_outbound("+1-415-555-0101"),
        OutboundDecision::Deny { .. }
    ));
}

#[test]
fn quiet_hours_midnight_wraparound_downgrades_auto_answer_to_ask_owner() {
    // 22:00 (1320) to 07:00 (420)
    let quiet = QuietHours {
        start_minute: 22 * 60,
        end_minute: 7 * 60,
    };
    assert!(quiet.validate().is_ok());
    assert!(!quiet.is_active(21 * 60 + 59));
    assert!(quiet.is_active(22 * 60));
    assert!(quiet.is_active(23 * 60 + 59));
    assert!(quiet.is_active(0));
    assert!(quiet.is_active(6 * 60 + 59));
    assert!(!quiet.is_active(7 * 60));
    assert!(!quiet.is_active(12 * 60));

    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AutoAnswerAllowed,
        allowed_numbers: vec!["+447700900111".to_string()],
        quiet_hours: Some(quiet),
        ..CallPolicy::default()
    };

    // Daytime -> AutoAnswer for allowed caller
    assert_eq!(
        policy.evaluate_inbound("+44 7700 900111", 12 * 60),
        InboundDecision::AutoAnswer
    );
    // Quiet hours -> downgraded to AskOwner for allowed caller
    assert!(matches!(
        policy.evaluate_inbound("+44 7700 900111", 23 * 60),
        InboundDecision::AskOwner { .. }
    ));
    assert!(matches!(
        policy.evaluate_inbound("+44 7700 900111", 3 * 60),
        InboundDecision::AskOwner { .. }
    ));
    // Non-allowed caller is still declined during quiet hours
    assert!(matches!(
        policy.evaluate_inbound("+44 7700 900999", 23 * 60),
        InboundDecision::Decline { .. }
    ));
}

#[test]
fn call_policy_validation_and_persistence_roundtrip() {
    let dir = TestTempDir::new("calls-policy");

    // Out-of-bounds max_call_duration_secs rejected
    let too_short = CallPolicy {
        max_call_duration_secs: 15,
        ..CallPolicy::default()
    };
    assert!(too_short.validate_and_normalize().is_err());

    let too_long = CallPolicy {
        max_call_duration_secs: 7200,
        ..CallPolicy::default()
    };
    assert!(too_long.validate_and_normalize().is_err());

    // Invalid quiet hours rejected
    let bad_quiet = CallPolicy {
        quiet_hours: Some(QuietHours {
            start_minute: 1440,
            end_minute: 420,
        }),
        ..CallPolicy::default()
    };
    assert!(bad_quiet.validate_and_normalize().is_err());

    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AutoAnswerAllowed,
        allowed_numbers: vec!["+1 (415) 555-0102".to_string(), "+14155550102".to_string()],
        blocked_numbers: vec!["+1-415-555-0199".to_string()],
        outbound_requires_confirmation: true,
        outbound_allowed_numbers: vec!["+44 20 7946 0958".to_string()],
        max_call_duration_secs: 300,
        quiet_hours: Some(QuietHours {
            start_minute: 22 * 60,
            end_minute: 7 * 60,
        }),
        default_country_code: None,
        call_agent: None,
    };
    let saved = save_policy(dir.path(), &policy).expect("save policy");
    assert_eq!(saved.allowed_numbers, vec!["+14155550102".to_string()]);
    assert_eq!(saved.blocked_numbers, vec!["+14155550199".to_string()]);
    assert_eq!(
        saved.outbound_allowed_numbers,
        vec!["+442079460958".to_string()]
    );
    assert!(policy_path(dir.path()).exists());

    let loaded = load_policy(dir.path()).expect("load policy");
    assert_eq!(loaded, saved);
}

#[test]
fn mmcli_json_parsers_handle_realistic_oneplus6_sdm845_outputs() {
    let modem_list_json = r#"{
        "modem-list": [
            "/org/freedesktop/ModemManager1/Modem/0"
        ]
    }"#;
    let modem_ids = parse_modem_list_json(modem_list_json).expect("modem list");
    assert_eq!(modem_ids, vec!["0".to_string()]);

    let modem_detail_json = r#"{
        "modem": {
            "dbus-path": "/org/freedesktop/ModemManager1/Modem/0",
            "generic": {
                "manufacturer": "QUALCOMM INCORPORATED",
                "model": "Qualcomm SDM845 (OnePlus 6)",
                "state": "registered",
                "own-numbers": ["+447700900123", "--"],
                "ports": ["qrtr0 (qmi)", "wwan0qmi0 (qmi)"]
            },
            "3gpp": {
                "imei": "000000000000000",
                "operator-name": "O2 - UK"
            },
            "voice": {
                "emergency-only": "no"
            }
        }
    }"#;
    let modem = parse_modem_detail_json(modem_detail_json).expect("modem detail");
    assert_eq!(modem.id, "0");
    assert_eq!(modem.dbus_path, "/org/freedesktop/ModemManager1/Modem/0");
    assert_eq!(modem.manufacturer.as_deref(), Some("QUALCOMM INCORPORATED"));
    assert_eq!(modem.model.as_deref(), Some("Qualcomm SDM845 (OnePlus 6)"));
    assert_eq!(modem.state, "registered");
    assert_eq!(modem.own_numbers, vec!["+447700900123".to_string()]);
    assert!(modem.voice_capable);

    // Real `mmcli -J -m 0 --voice-list-calls` emits a flat dotted `"modem.voice.call"` key.
    let call_list_json = r#"{
        "modem.voice.call": [
            "/org/freedesktop/ModemManager1/Call/3",
            "/org/freedesktop/ModemManager1/Call/4"
        ]
    }"#;
    let call_ids = parse_call_list_json(call_list_json).expect("call list");
    assert_eq!(call_ids, vec!["3".to_string(), "4".to_string()]);
    assert!(parse_call_list_json(r#"{"modem.voice.call":[]}"#)
        .expect("empty call list")
        .is_empty());

    let call_detail_json = r#"{
        "call": {
            "dbus-path": "/org/freedesktop/ModemManager1/Call/3",
            "properties": {
                "number": "+447700900456",
                "direction": "incoming",
                "state": "ringing-in",
                "state-reason": "incoming-new",
                "multiparty": "no",
                "audio-port": "pcm"
            },
            "audio-format": {
                "encoding": "pcm",
                "resolution": "s16le",
                "rate": "16000"
            }
        }
    }"#;
    let call = parse_call_detail_json("0", call_detail_json).expect("call detail");
    assert_eq!(call.id, "3");
    assert_eq!(call.modem_id, "0");
    assert_eq!(call.number, "+447700900456");
    assert_eq!(call.direction, ModemCallDirection::Incoming);
    assert_eq!(call.state, ModemCallState::RingingIn);
    assert_eq!(call.state_reason.as_deref(), Some("incoming-new"));
    assert_eq!(call.audio_port.as_deref(), Some("pcm"));
    assert_eq!(call.audio_format.as_deref(), Some("pcm/s16le/16000"));
}

#[test]
fn modem_and_dtmf_validators_block_argument_injection() {
    assert!(validate_modem_id("0").is_ok());
    assert!(validate_call_id("42").is_ok());
    assert!(validate_dtmf_tones("1234*#ABCD").is_ok());

    for bad_id in ["", "-1", "--help", "0;id", "abc", "0/../../etc"] {
        assert!(validate_modem_id(bad_id).is_err());
        assert!(validate_call_id(bad_id).is_err());
    }

    for bad_dtmf in ["", "123a", "123 ", "--hangup", "1;2", "E", "1\n2"] {
        assert!(
            validate_dtmf_tones(bad_dtmf).is_err(),
            "expected `{bad_dtmf}` to be rejected"
        );
    }
}

#[tokio::test]
async fn vo_08_inbound_allowed_auto_answer_bridge_dtmf_and_hangup() {
    let dir = TestTempDir::new("calls-vo08-inbound-allow");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());

    service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::AutoAnswerAllowed,
            allowed_numbers: vec!["+1 (415) 555-0101".to_string()],
            ..CallPolicy::default()
        })
        .expect("update policy");

    let incoming = backend
        .simulate_incoming_call("0", "+14155550101")
        .expect("simulate incoming");

    let outcome = service
        .handle_incoming_call("0", &incoming.id, 10 * 60)
        .await
        .expect("handle incoming");

    let IncomingCallOutcome::Answered {
        call,
        bridge: handle,
    } = outcome
    else {
        panic!("expected inbound allowed caller to auto-answer, got {outcome:?}");
    };
    assert_eq!(call.state, ModemCallState::Active);
    assert_eq!(handle.call_id, incoming.id);
    assert!(bridge.is_bridged(&incoming.id));

    // Exchange loopback audio and send DTMF on active call.
    bridge
        .push_rx_audio(&incoming.id, &[1, 2, 3, 4])
        .expect("push rx");
    assert_eq!(bridge.take_rx_audio(&incoming.id), vec![1, 2, 3, 4]);

    service
        .send_dtmf("0", &incoming.id, "42#")
        .await
        .expect("send dtmf");
    assert_eq!(backend.dtmf_history(&incoming.id), vec!["42#".to_string()]);

    // Hangup cleans up modem call, active state, and audio bridge.
    service
        .hangup_call("0", &incoming.id)
        .await
        .expect("hangup");
    assert!(!bridge.is_bridged(&incoming.id));
    assert!(service.active_calls().is_empty());
    assert_eq!(
        backend.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::Terminated
    );
}

#[tokio::test]
async fn vo_08_inbound_disallowed_declined_and_never_bridged() {
    let dir = TestTempDir::new("calls-vo08-inbound-deny");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());

    service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::AutoAnswerAllowed,
            allowed_numbers: vec!["+14155550101".to_string()],
            ..CallPolicy::default()
        })
        .expect("update policy");

    let incoming = backend
        .simulate_incoming_call("0", "+14155550999")
        .expect("simulate incoming");
    let outcome = service
        .handle_incoming_call("0", &incoming.id, 10 * 60)
        .await
        .expect("handle incoming");

    assert!(matches!(outcome, IncomingCallOutcome::Declined { .. }));
    assert!(!bridge.is_bridged(&incoming.id));
    assert!(bridge.started_history().is_empty());
    assert!(service.active_calls().is_empty());
    assert_eq!(
        backend.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::Terminated
    );
}

#[tokio::test]
async fn vo_08_inbound_ask_owner_waits_until_owner_answers() {
    let dir = TestTempDir::new("calls-vo08-ask-owner");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());

    service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::AskOwner,
            ..CallPolicy::default()
        })
        .expect("update policy");

    let incoming = backend
        .simulate_incoming_call("0", "+447700900321")
        .expect("simulate incoming");
    let outcome = service
        .handle_incoming_call("0", &incoming.id, 14 * 60)
        .await
        .expect("handle incoming");

    assert!(matches!(outcome, IncomingCallOutcome::AwaitingOwner { .. }));
    assert!(!bridge.is_bridged(&incoming.id));
    assert_eq!(
        backend.get_call("0", &incoming.id).unwrap().state,
        ModemCallState::RingingIn
    );

    // Owner approves and answers explicitly.
    let (answered, _handle) = service
        .answer_call("0", &incoming.id, CallAudioUse::Person)
        .await
        .expect("owner answer");
    assert_eq!(answered.state, ModemCallState::Active);
    service.audio_settled().await;
    assert!(bridge.is_bridged(&incoming.id));
}

#[tokio::test]
async fn vo_08_outbound_confirmation_gating_and_remote_lifecycle() {
    let dir = TestTempDir::new("calls-vo08-outbound");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());

    service
        .update_policy(CallPolicy {
            blocked_numbers: vec!["+14155550666".to_string()],
            outbound_requires_confirmation: true,
            outbound_allowed_numbers: vec!["+14155550111".to_string()],
            ..CallPolicy::default()
        })
        .expect("update policy");

    // Blocked destination is denied even when owner_confirmed = true.
    let blocked = service
        .place_call("0", "+14155550666", true)
        .await
        .expect("blocked call");
    assert!(matches!(blocked, OutboundCallOutcome::Denied { .. }));
    assert!(bridge.started_history().is_empty());

    // Non-allowlisted destination requires confirmation.
    let needs_confirm = service
        .place_call("0", "+1 (415) 555-0222", false)
        .await
        .expect("needs confirm");
    assert_eq!(
        needs_confirm,
        OutboundCallOutcome::ConfirmationRequired {
            number: "+14155550222".to_string()
        }
    );
    assert!(bridge.started_history().is_empty());

    // Same destination succeeds once owner confirms.
    let placed = service
        .place_call("0", "+1 (415) 555-0222", true)
        .await
        .expect("confirmed place");
    let OutboundCallOutcome::Placed { call, .. } = placed else {
        panic!("expected placed call, got {placed:?}");
    };
    assert_eq!(call.direction, ModemCallDirection::Outgoing);
    assert_eq!(call.state, ModemCallState::Dialing);
    assert!(bridge.is_bridged(&call.id));

    // Remote answers, then remote hangs up.
    let active = backend.remote_answer("0", &call.id).expect("remote answer");
    assert_eq!(active.state, ModemCallState::Active);
    service
        .send_dtmf("0", &call.id, "9*1")
        .await
        .expect("send dtmf");
    assert_eq!(backend.dtmf_history(&call.id), vec!["9*1".to_string()]);

    let ended = backend.remote_hangup("0", &call.id).expect("remote hangup");
    assert_eq!(ended.state, ModemCallState::Terminated);
    service.hangup_call("0", &call.id).await.expect("cleanup");
    assert!(!bridge.is_bridged(&call.id));

    // Pre-allowed outbound destination dials without owner_confirmed = true.
    let preallowed = service
        .place_call("0", "+14155550111", false)
        .await
        .expect("preallowed place");
    assert!(matches!(preallowed, OutboundCallOutcome::Placed { .. }));
}

#[tokio::test]
async fn vo_08_max_duration_auto_hangup_cleans_up_bridge() {
    let dir = TestTempDir::new("calls-vo08-max-duration");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());

    service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::AutoAnswerAllowed,
            allowed_numbers: vec!["+14155550101".to_string()],
            max_call_duration_secs: 60,
            ..CallPolicy::default()
        })
        .expect("update policy");

    let incoming = backend
        .simulate_incoming_call("0", "+14155550101")
        .expect("simulate incoming");
    let IncomingCallOutcome::Answered { call, .. } = service
        .handle_incoming_call("0", &incoming.id, 12 * 60)
        .await
        .expect("handle incoming")
    else {
        panic!("expected auto-answer");
    };
    let started_at_ms = call.started_at_ms.expect("started_at_ms recorded");
    assert!(bridge.is_bridged(&call.id));

    // At 59 seconds: still active and bridged.
    let hung_up_early = service
        .enforce_max_duration(started_at_ms + 59_000)
        .await
        .expect("enforce early");
    assert!(hung_up_early.is_empty());
    assert!(bridge.is_bridged(&call.id));

    // At 60 seconds: auto-hung up and bridge stopped.
    let hung_up = service
        .enforce_max_duration(started_at_ms + 60_000)
        .await
        .expect("enforce deadline");
    assert_eq!(hung_up, vec![call.id.clone()]);
    assert!(!bridge.is_bridged(&call.id));
    assert_eq!(bridge.stopped_history(), vec![call.id.clone()]);
    assert!(service.active_calls().is_empty());
    assert_eq!(
        backend.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
}

#[test]
fn ask_owner_mode_asks_owner_for_withheld_or_non_e164_caller_ids() {
    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AskOwner,
        blocked_numbers: vec!["+19005550199".to_string()],
        ..CallPolicy::default()
    };
    assert!(matches!(
        policy.evaluate_inbound("", 12 * 60),
        InboundDecision::AskOwner { .. }
    ));
    assert!(matches!(
        policy.evaluate_inbound("Private", 12 * 60),
        InboundDecision::AskOwner { .. }
    ));
    assert!(matches!(
        policy.evaluate_inbound("+19005550199", 12 * 60),
        InboundDecision::Decline { .. }
    ));

    // RejectAll and AutoAnswerAllowed still decline withheld callers.
    for inbound_mode in [
        InboundCallMode::RejectAll,
        InboundCallMode::AutoAnswerAllowed,
    ] {
        assert!(matches!(
            CallPolicy {
                inbound_mode,
                ..CallPolicy::default()
            }
            .evaluate_inbound("", 12 * 60),
            InboundDecision::Decline { .. }
        ));
    }
}

#[tokio::test]
async fn hangup_failure_or_mismatched_modem_preserves_active_call_and_bridge() {
    struct FlakyHangupBackend {
        inner: Arc<MockModemBackend>,
        fail_hangup: std::sync::atomic::AtomicBool,
    }
    impl ModemBackend for FlakyHangupBackend {
        fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
            self.inner.list_modems()
        }
        fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
            self.inner.list_calls(modem_id)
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
            let modem_id = modem_id.to_string();
            let call_id = call_id.to_string();
            let fail = self.fail_hangup.load(std::sync::atomic::Ordering::SeqCst);
            let inner = Arc::clone(&self.inner);
            Box::pin(async move {
                if fail {
                    return Err(super::refuse(
                        "calls_modem_unavailable",
                        "temporary modem timeout",
                        true,
                    ));
                }
                inner.hangup_call(&modem_id, &call_id).await
            })
        }
        fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
            self.inner.send_dtmf(modem_id, call_id, tones)
        }
    }

    let tmp = crate::test_support::TestTempDir::new("calls-hangup-keep");
    let inner = Arc::new(MockModemBackend::new());
    let backend = Arc::new(FlakyHangupBackend {
        inner: Arc::clone(&inner),
        fail_hangup: std::sync::atomic::AtomicBool::new(true),
    });
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service = CallService::with_parts(
        tmp.path().to_path_buf(),
        Arc::clone(&backend) as Arc<dyn ModemBackend>,
        Arc::clone(&bridge) as Arc<dyn CallAudioBridge>,
    );
    let incoming = inner
        .simulate_incoming_call("0", "+14155550101")
        .expect("simulate incoming");
    let (answered, _) = service
        .answer_call("0", &incoming.id, CallAudioUse::KernelVoice)
        .await
        .expect("answer call");
    assert_eq!(service.active_calls().len(), 1);
    assert!(bridge.is_bridged(&answered.id));

    // Transient hangup failure must preserve active_calls and bridge so retry/max_duration still works!
    let err = service
        .hangup_call("0", &answered.id)
        .await
        .expect_err("transient failure must propagate");
    assert!(err.to_string().contains("temporary modem timeout"));
    assert_eq!(service.active_calls().len(), 1);
    assert!(bridge.is_bridged(&answered.id));

    // Mismatched modem_id ("1") must NOT tear down modem "0"'s call or bridge!
    backend
        .fail_hangup
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(service.hangup_call("1", &answered.id).await.is_err());
    assert_eq!(service.active_calls().len(), 1);
    assert!(bridge.is_bridged(&answered.id));

    // Retry on real modem "0" succeeds and cleanly removes active call and bridge.
    service
        .hangup_call("0", &answered.id)
        .await
        .expect("retry hangup succeeds");
    assert!(service.active_calls().is_empty());
    assert!(!bridge.is_bridged(&answered.id));
}

#[test]
fn is_call_already_gone_error_matches_mmcli_missing_call_stderr() {
    assert!(super::is_call_already_gone_error(&super::refuse(
        "calls_mmcli_failed",
        "mmcli failed: error: couldn't find call '/org/freedesktop/ModemManager1/Call/7'",
        true,
    )));
    assert!(super::is_call_already_gone_error(&super::refuse(
        "calls_mmcli_failed",
        "GDBus.Error:org.freedesktop.DBus.Error.UnknownObject: No such object path",
        true,
    )));
    assert!(!super::is_call_already_gone_error(&super::refuse(
        "calls_modem_unavailable",
        "temporary modem timeout",
        true,
    )));
}

#[test]
fn normalize_caller_id_maps_international_without_plus_and_national_forms_to_e164() {
    assert_eq!(
        normalize_caller_id("+44 7700 900456", None).unwrap(),
        "+447700900456"
    );
    assert_eq!(
        normalize_caller_id("447700900456", None).unwrap(),
        "+447700900456"
    );
    assert_eq!(
        normalize_caller_id("0044 7700 900456", None).unwrap(),
        "+447700900456"
    );
    assert_eq!(
        normalize_caller_id("07700 900456", Some("+44")).unwrap(),
        "+447700900456"
    );
    assert_eq!(
        normalize_caller_id("07700900456", Some("44")).unwrap(),
        "+447700900456"
    );
    // National leading-0 without default_country_code cannot be safely guessed.
    assert!(normalize_caller_id("07700900456", None).is_err());
    for invalid in [
        "",
        "Private",
        "anonymous",
        "0001234567",
        "--help",
        "447700\n",
    ] {
        assert!(
            normalize_caller_id(invalid, Some("+44")).is_err(),
            "expected `{invalid}` to be rejected"
        );
    }
}

#[tokio::test]
async fn incoming_call_without_leading_plus_or_in_national_form_matches_allowlist_and_blocklist() {
    let dir = TestTempDir::new("calls-row997-caller-id");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());

    service
        .update_policy(CallPolicy {
            inbound_mode: InboundCallMode::AutoAnswerAllowed,
            allowed_numbers: vec!["+447700900456".to_string()],
            blocked_numbers: vec!["+447700900999".to_string()],
            default_country_code: Some("44".to_string()),
            ..CallPolicy::default()
        })
        .expect("policy with default_country_code validates");
    assert_eq!(
        service.policy().default_country_code.as_deref(),
        Some("+44")
    );

    // 1. Modem reports caller ID without leading '+': auto-answered instead of hung up.
    let no_plus = backend
        .simulate_incoming_call("0", "447700900456")
        .expect("simulate incoming without +");
    let outcome = service
        .handle_incoming_call("0", &no_plus.id, 12 * 60)
        .await
        .expect("handle incoming");
    assert!(matches!(outcome, IncomingCallOutcome::Answered { .. }));
    service.hangup_call("0", &no_plus.id).await.unwrap();

    // 2. Modem reports national trunk-0 caller ID with configured default_country_code: auto-answered.
    let national = backend
        .simulate_incoming_call("0", "07700900456")
        .expect("simulate national incoming");
    let outcome = service
        .handle_incoming_call("0", &national.id, 12 * 60)
        .await
        .expect("handle national incoming");
    assert!(matches!(outcome, IncomingCallOutcome::Answered { .. }));
    service.hangup_call("0", &national.id).await.unwrap();

    // 3. Blocklisted caller reported without '+' is still declined and hung up.
    let blocked = backend
        .simulate_incoming_call("0", "447700900999")
        .expect("simulate blocked incoming without +");
    let outcome = service
        .handle_incoming_call("0", &blocked.id, 12 * 60)
        .await
        .expect("handle blocked incoming");
    assert!(matches!(outcome, IncomingCallOutcome::Declined { .. }));
    assert_eq!(
        backend.get_call("0", &blocked.id).unwrap().state,
        ModemCallState::Terminated
    );
}

#[test]
fn mmcli_call_detail_placeholder_audio_format_parses_as_none() {
    // Exact shape emitted by ModemManager on OnePlus 6 (sdm845 DSP voice calls).
    let real_ringing_json = r#"{
        "call": {
            "audio-format": {
                "encoding": "--",
                "rate": "0",
                "resolution": "--"
            },
            "dbus-path": "/org/freedesktop/ModemManager1/Call/0",
            "properties": {
                "audio-port": "--",
                "direction": "incoming",
                "multiparty": "no",
                "number": "491701234567",
                "state": "ringing-in",
                "state-reason": "incoming-new"
            }
        }
    }"#;
    let call = parse_call_detail_json("0", real_ringing_json).expect("call detail");
    assert_eq!(call.id, "0");
    assert_eq!(call.direction, ModemCallDirection::Incoming);
    assert_eq!(call.state, ModemCallState::RingingIn);
    assert_eq!(call.audio_port, None);
    assert_eq!(call.audio_format, None);
}

#[cfg(unix)]
#[tokio::test]
async fn mmcli_list_modems_detects_voice_capability_when_modem_detail_omits_voice_object() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let dir = TestTempDir::new("calls-row997-mmcli-voice-probe");
    let script_path = dir.path().join("fake-mmcli.sh");
    let script = r#"#!/bin/sh
case "$*" in
  "-J -L")
    printf '%s\n' '{"modem-list":["/org/freedesktop/ModemManager1/Modem/0","/org/freedesktop/ModemManager1/Modem/1"]}'
    ;;
  "-J -m 0")
    printf '%s\n' '{"modem":{"3gpp":{},"cdma":{},"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{"manufacturer":"QUALCOMM INCORPORATED","model":"0","own-numbers":[],"state":"registered"}}}'
    ;;
  "-J -m 1")
    printf '%s\n' '{"modem":{"3gpp":{},"dbus-path":"/org/freedesktop/ModemManager1/Modem/1","generic":{"manufacturer":"DataOnly","model":"1","own-numbers":[],"state":"registered"}}}'
    ;;
  "-J -m 0 --voice-list-calls")
    printf '%s\n' '{"modem.voice.call":[]}'
    ;;
  "-J -m 1 --voice-list-calls")
    echo "error: modem has no voice capabilities" >&2
    exit 1
    ;;
  *)
    echo "unexpected args: $*" >&2
    exit 2
    ;;
esac
"#;
    std::fs::write(&script_path, script).expect("write fake mmcli");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake mmcli");

    let backend = MmcliModemBackend::with_binary(
        script_path.to_string_lossy().to_string(),
        Duration::from_secs(5),
    );
    let modems = backend.list_modems().await.expect("list_modems");
    assert_eq!(modems.len(), 2);
    assert_eq!(modems[0].id, "0");
    assert!(
        modems[0].voice_capable,
        "modem 0 supports --voice-list-calls and must report voice_capable=true"
    );
    assert_eq!(modems[1].id, "1");
    assert!(
        !modems[1].voice_capable,
        "data-only modem 1 must remain voice_capable=false"
    );
    let calls = backend.list_calls("0").await.expect("list_calls idle");
    assert!(calls.is_empty());
}

#[tokio::test]
async fn default_country_code_persists_across_call_service_restart() {
    let dir = TestTempDir::new("calls-row997-restart");
    let backend = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    {
        let service =
            CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());
        service
            .update_policy(CallPolicy {
                inbound_mode: InboundCallMode::AutoAnswerAllowed,
                allowed_numbers: vec!["+491701234567".to_string()],
                default_country_code: Some("49".to_string()),
                ..CallPolicy::default()
            })
            .expect("save policy");
    }

    let restarted =
        CallService::with_parts(dir.path().to_path_buf(), backend.clone(), bridge.clone());
    assert_eq!(
        restarted.policy().default_country_code.as_deref(),
        Some("+49")
    );
    let incoming = backend
        .simulate_incoming_call("0", "01701234567")
        .expect("simulate national call");
    let outcome = restarted
        .handle_incoming_call("0", &incoming.id, 12 * 60)
        .await
        .expect("handle national call after restart");
    assert!(matches!(outcome, IncomingCallOutcome::Answered { .. }));
    restarted.hangup_call("0", &incoming.id).await.unwrap();
}

#[tokio::test]
#[ignore = "live phone ModemManager check (set CHARIOX_LIVE_MMCLI_BIN or run on phone)"]
async fn live_mmcli_phone_modem_and_call_list() {
    use std::time::Duration;

    let mmcli_bin = std::env::var("CHARIOX_LIVE_MMCLI_BIN").unwrap_or_else(|_| "mmcli".to_string());
    let backend = MmcliModemBackend::with_binary(mmcli_bin, Duration::from_secs(20));
    let modems = backend
        .list_modems()
        .await
        .expect("live list_modems on phone");
    assert!(
        !modems.is_empty(),
        "expected at least one modem on the phone"
    );
    let primary = &modems[0];
    assert!(
        primary.voice_capable,
        "expected primary phone modem `{}` to report voice_capable=true",
        primary.id
    );
    let calls = backend
        .list_calls(&primary.id)
        .await
        .expect("live list_calls on phone");
    eprintln!(
        "LIVE_MMCLI_OK modem_id={} state={} voice_capable={} active_calls={}",
        primary.id,
        primary.state,
        primary.voice_capable,
        calls.len()
    );
}

#[tokio::test]
async fn a_call_that_ends_between_the_list_and_its_read_is_skipped_not_a_failure() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TestTempDir::new("calls-mmcli-gone");
    let call = r#"{"call":{"dbus-path":"/org/freedesktop/ModemManager1/Call/3","properties":{"number":"+447700900456","direction":"incoming","state":"ringing-in","state-reason":"incoming-new","multiparty":"no","audio-port":"--"}}}"#;
    std::fs::write(dir.path().join("call3.json"), call).unwrap();
    let script = dir.path().join("mmcli");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *--voice-list-calls*) echo '{{\"modem.voice.call\":[\"/org/freedesktop/ModemManager1/Call/2\",\"/org/freedesktop/ModemManager1/Call/3\"]}}' ;;\n  *\"-o 2\"*) echo \"error: couldn't find call at '/org/freedesktop/ModemManager1/Call/2': 'not found in any modem'\" >&2; exit 1 ;;\n  *\"-o 3\"*) cat {} ;;\n  *) exit 2 ;;\nesac\n",
            dir.path().join("call3.json").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend = MmcliModemBackend::with_binary(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
    );

    let calls = backend.list_calls("0").await.expect("the read goes on");

    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "3");
    assert_eq!(calls[0].state, ModemCallState::RingingIn);
}

#[tokio::test]
async fn row_1289_mmcli_decline_verifies_termination_and_retries_if_still_ringing() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("calls-mmcli-1289");
    let state_file = dir.path().join("state.txt");
    let count_file = dir.path().join("hangup_count.txt");
    let log_file = dir.path().join("mmcli.log");
    std::fs::write(&state_file, "ringing-in").unwrap();
    std::fs::write(&count_file, "0").unwrap();
    std::fs::write(&log_file, "").unwrap();
    let script = dir.path().join("mmcli");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
echo "$*" >> "{log}"
case "$*" in
  "-J -L")
    echo '{{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}}'
    ;;
  "-J -m 0")
    echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"]}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/5"]}}}}}}'
    ;;
  "-J -m 0 --voice-list-calls")
    echo '{{"modem.voice.call":["/org/freedesktop/ModemManager1/Call/5"]}}'
    ;;
  "-J -m 0 -o 5")
    st=$(cat "{state}")
    echo "{{\"call\":{{\"dbus-path\":\"/org/freedesktop/ModemManager1/Call/5\",\"properties\":{{\"number\":\"+14155550199\",\"direction\":\"incoming\",\"state\":\"$st\",\"state-reason\":\"incoming-new\",\"multiparty\":\"no\",\"audio-port\":\"--\"}}}}}}"
    ;;
  "-m 0 -o 5 --hangup")
    n=$(cat "{count}")
    n=$((n + 1))
    echo "$n" > "{count}"
    if [ "$n" -ge 2 ]; then
      echo "terminated" > "{state}"
    fi
    exit 0
    ;;
  *)
    echo "unexpected args: $*" >&2
    exit 2
    ;;
esac
"#,
            log = log_file.display(),
            state = state_file.display(),
            count = count_file.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let backend = Arc::new(MmcliModemBackend::with_binary(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
    ));
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service = CallService::with_parts(dir.path().to_path_buf(), backend, bridge);
    service.watch_modem().await;
    let ringing = service.reconcile(12 * 60).await.unwrap().remove(0);

    let declined = service
        .decline(
            &ringing.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("second per-call --hangup terminates and confirms");

    assert_eq!(
        declined.state,
        crate::local::CallState::Ended {
            reason: crate::local::CallEndReason::Declined
        }
    );
    assert_eq!(
        std::fs::read_to_string(&state_file).unwrap().trim(),
        "terminated"
    );
    let log = std::fs::read_to_string(&log_file).unwrap();
    let hangup_lines = log
        .lines()
        .filter(|line| *line == "-m 0 -o 5 --hangup")
        .count();
    assert_eq!(
        hangup_lines, 2,
        "must retry per-call hangup when first call leaves modem ringing-in; log:\n{log}"
    );
    assert!(
        !log.contains("--voice-hangup-all"),
        "must never hang up all calls; log:\n{log}"
    );
}

#[tokio::test]
async fn row_1289_qmi_decline_sends_udub_manage_calls_and_verifies_baseband_release() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Mutex;

    use super::qmi_voice::{
        QmiTransportError, QmiVoiceTransport, QMI_VOICE_MSG_GET_ALL_CALL_INFO,
        QMI_VOICE_MSG_MANAGE_CALLS,
    };

    #[derive(Clone)]
    struct SimCall {
        id: u8,
        state: u8,
        direction: u8,
        number: &'static str,
    }

    struct FakeQmiVoice {
        calls: Mutex<Vec<SimCall>>,
        sent: Mutex<Vec<Vec<u8>>>,
        stick_incoming: std::sync::atomic::AtomicBool,
        manage_calls_qmi_error: Option<u16>,
    }

    impl FakeQmiVoice {
        fn build_response(txn_id: u16, msg_id: u16, tlvs: &[(u8, &[u8])]) -> Vec<u8> {
            let tlv_len: usize = tlvs.iter().map(|(_, v)| 3 + v.len()).sum();
            let mut out = Vec::with_capacity(7 + tlv_len);
            out.push(0x02); // response
            out.extend_from_slice(&txn_id.to_le_bytes());
            out.extend_from_slice(&msg_id.to_le_bytes());
            out.extend_from_slice(&(tlv_len as u16).to_le_bytes());
            for (tag, val) in tlvs {
                out.push(*tag);
                out.extend_from_slice(&(val.len() as u16).to_le_bytes());
                out.extend_from_slice(val);
            }
            out
        }
    }

    impl QmiVoiceTransport for FakeQmiVoice {
        fn exchange(
            &self,
            request: &[u8],
            _timeout: std::time::Duration,
        ) -> Result<Vec<u8>, QmiTransportError> {
            self.sent.lock().unwrap().push(request.to_vec());
            let txn_id = u16::from_le_bytes([request[1], request[2]]);
            let msg_id = u16::from_le_bytes([request[3], request[4]]);
            let ok_tlv = [0u8, 0, 0, 0];
            match msg_id {
                QMI_VOICE_MSG_GET_ALL_CALL_INFO => {
                    let calls = self.calls.lock().unwrap();
                    let mut info = vec![calls.len() as u8];
                    let mut nums = vec![calls.len() as u8];
                    for c in calls.iter() {
                        info.extend_from_slice(&[
                            c.id,
                            c.state,
                            0x00,
                            c.direction,
                            0x04,
                            0x00,
                            0x00,
                        ]);
                        nums.push(c.id);
                        nums.push(0x00);
                        nums.push(c.number.len() as u8);
                        nums.extend_from_slice(c.number.as_bytes());
                    }
                    Ok(Self::build_response(
                        txn_id,
                        msg_id,
                        &[(0x02, &ok_tlv), (0x10, &info), (0x11, &nums)],
                    ))
                }
                QMI_VOICE_MSG_MANAGE_CALLS => {
                    if let Some(err_code) = self.manage_calls_qmi_error {
                        let [lo, hi] = err_code.to_le_bytes();
                        let err_tlv = [0x01, 0x00, lo, hi];
                        return Ok(Self::build_response(txn_id, msg_id, &[(0x02, &err_tlv)]));
                    }
                    let mut sups = None;
                    let mut call_id = None;
                    let mut cursor = 7;
                    while cursor + 3 <= request.len() {
                        let tag = request[cursor];
                        let len =
                            u16::from_le_bytes([request[cursor + 1], request[cursor + 2]]) as usize;
                        cursor += 3;
                        if tag == 0x01 && len == 1 {
                            sups = Some(request[cursor]);
                        } else if tag == 0x10 && len == 1 {
                            call_id = Some(request[cursor]);
                        }
                        cursor += len;
                    }
                    if !self
                        .stick_incoming
                        .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        if let Some(cid) = call_id {
                            let mut calls = self.calls.lock().unwrap();
                            for c in calls.iter_mut() {
                                if c.id == cid && matches!(sups, Some(0x01 | 0x09)) {
                                    c.state = 0x09; // QMI_VOICE_CALL_STATE_END
                                }
                            }
                        }
                    }
                    Ok(Self::build_response(txn_id, msg_id, &[(0x02, &ok_tlv)]))
                }
                other => Err(QmiTransportError::Protocol(format!(
                    "unexpected msg 0x{other:04x}"
                ))),
            }
        }
    }

    let dir = TestTempDir::new("calls-qmi-1289");
    let script = dir.path().join("mmcli");
    // ModemManager script reports ringing-in for list, and synthetic terminated on detail read
    // (mirroring mm-base-call.c:668) to prove QMI baseband verification is authoritative.
    std::fs::write(
        &script,
        r#"#!/bin/sh
case "$*" in
  "-J -L") echo '{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}' ;;
  "-J -m 0") echo '{"modem":{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"]},"voice":{"call":["/org/freedesktop/ModemManager1/Call/7"]}}}' ;;
  "-J -m 0 --voice-list-calls") echo '{"modem.voice.call":["/org/freedesktop/ModemManager1/Call/7"]}' ;;
  "-J -m 0 -o 7") echo '{"call":{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{"number":"+14155550199","direction":"incoming","state":"ringing-in","state-reason":"incoming-new","multiparty":"no","audio-port":"--"}}}' ;;
  "-m 0 -o 7 --hangup") exit 0 ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Case 1: Single incoming call (no held line) -> sends QMI VOICE_MANAGE_CALLS (0x0031)
    // with TLV 0x01 = 0x01 (SUPS_TYPE_RELEASE_HELD_OR_WAITING = UDUB / User Busy) + TLV 0x10 = 3.
    let qmi = Arc::new(FakeQmiVoice {
        calls: Mutex::new(vec![SimCall {
            id: 3,
            state: 0x02,     // INCOMING
            direction: 0x02, // MT
            number: "+14155550199",
        }]),
        sent: Mutex::new(Vec::new()),
        stick_incoming: std::sync::atomic::AtomicBool::new(false),
        manage_calls_qmi_error: None,
    });
    let backend = Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
        qmi.clone(),
    ));
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        backend,
        Arc::new(LoopbackCallBridge::new()),
    );
    service.watch_modem().await;
    let ringing = service.reconcile(12 * 60).await.unwrap().remove(0);

    let declined = service
        .decline(
            &ringing.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("QMI UDUB rejects incoming call on the network");
    assert_eq!(
        declined.state,
        crate::local::CallState::Ended {
            reason: crate::local::CallEndReason::Declined
        }
    );
    let manage_packets: Vec<Vec<u8>> = qmi
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|pkt| {
            pkt.len() >= 5 && u16::from_le_bytes([pkt[3], pkt[4]]) == QMI_VOICE_MSG_MANAGE_CALLS
        })
        .cloned()
        .collect();
    assert_eq!(
        manage_packets.len(),
        1,
        "expected one QMI VOICE_MANAGE_CALLS packet"
    );
    // Exact TLV check: TLV 0x01 (len 1) = 0x01 (RELEASE_HELD_OR_WAITING / UDUB), TLV 0x10 (len 1) = 3.
    assert_eq!(
        &manage_packets[0][7..],
        &[0x01, 0x01, 0x00, 0x01, 0x10, 0x01, 0x00, 0x03]
    );

    // Case 2: Another call is HOLD -> must send SUPS_TYPE_RELEASE_SPECIFIED_CALL (0x09), never 0x01.
    let qmi_held = Arc::new(FakeQmiVoice {
        calls: Mutex::new(vec![
            SimCall {
                id: 1,
                state: 0x06, /* HOLD */
                direction: 0x01,
                number: "+14155550101",
            },
            SimCall {
                id: 4,
                state: 0x02, /* INCOMING */
                direction: 0x02,
                number: "+14155550199",
            },
        ]),
        sent: Mutex::new(Vec::new()),
        stick_incoming: std::sync::atomic::AtomicBool::new(false),
        manage_calls_qmi_error: None,
    });
    let backend_held = Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
        qmi_held.clone(),
    ));
    let service_held = CallService::with_parts(
        dir.path().to_path_buf(),
        backend_held,
        Arc::new(LoopbackCallBridge::new()),
    );
    service_held.watch_modem().await;
    let ringing_held = service_held.reconcile(12 * 60).await.unwrap().remove(0);
    service_held
        .decline(
            &ringing_held.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("QMI RELEASE_SPECIFIED_CALL rejects only incoming line");
    let manage_held: Vec<Vec<u8>> = qmi_held
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|pkt| {
            pkt.len() >= 5 && u16::from_le_bytes([pkt[3], pkt[4]]) == QMI_VOICE_MSG_MANAGE_CALLS
        })
        .cloned()
        .collect();
    assert_eq!(manage_held.len(), 1);
    assert_eq!(
        &manage_held[0][7..],
        &[0x01, 0x01, 0x00, 0x09, 0x10, 0x01, 0x00, 0x04]
    );
    assert_eq!(
        qmi_held
            .calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state,
        0x06,
        "held call must remain on hold"
    );

    // Case 3: Baseband stays INCOMING after QMI reject -> must refuse completion instead of lying Declined.
    let qmi_stuck = Arc::new(FakeQmiVoice {
        calls: Mutex::new(vec![SimCall {
            id: 5,
            state: 0x02,
            direction: 0x02,
            number: "+14155550199",
        }]),
        sent: Mutex::new(Vec::new()),
        stick_incoming: std::sync::atomic::AtomicBool::new(true),
        manage_calls_qmi_error: None,
    });
    let backend_stuck = Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
        qmi_stuck,
    ));
    let service_stuck = CallService::with_parts(
        dir.path().to_path_buf(),
        backend_stuck,
        Arc::new(LoopbackCallBridge::new()),
    );
    service_stuck.watch_modem().await;
    let ringing_stuck = service_stuck.reconcile(12 * 60).await.unwrap().remove(0);
    let err = service_stuck
        .decline(
            &ringing_stuck.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("could not end the incoming call"),
        "expected unconfirmed decline error, got: {err}"
    );
    assert_eq!(service_stuck.open_calls().len(), 1);

    // Case 4: QMI VOICE_MANAGE_CALLS returns a QMI error AND mmcli --hangup flips ModemManager to
    // synthetic `terminated` (mm-base-call.c:668), while QMI baseband 0x002F still reports the
    // call INCOMING -> baseband confirmation stays authoritative, refusing Declined & keeping call.
    let synthetic_dir = TestTempDir::new("calls-qmi-1289-synthetic");
    let synthetic_flag = synthetic_dir.path().join("mm-terminated");
    let synthetic_script = synthetic_dir.path().join("mmcli");
    std::fs::write(
        &synthetic_script,
        format!(
            r#"#!/bin/sh
case "$*" in
  "-J -L") echo '{{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}}' ;;
  "-J -m 0") echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"]}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/7"]}}}}}}' ;;
  "-J -m 0 --voice-list-calls") echo '{{"modem.voice.call":["/org/freedesktop/ModemManager1/Call/7"]}}' ;;
  "-J -m 0 -o 7")
    if [ -f "{flag}" ]; then
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"+14155550199","direction":"incoming","state":"terminated","state-reason":"terminated","multiparty":"no","audio-port":"--"}}}}}}'
    else
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"+14155550199","direction":"incoming","state":"ringing-in","state-reason":"incoming-new","multiparty":"no","audio-port":"--"}}}}}}'
    fi
    ;;
  "-m 0 -o 7 --hangup")
    touch "{flag}"
    exit 0
    ;;
  *) exit 2 ;;
esac
"#,
            flag = synthetic_flag.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&synthetic_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let qmi_err = Arc::new(FakeQmiVoice {
        calls: Mutex::new(vec![SimCall {
            id: 6,
            state: 0x02,     // INCOMING
            direction: 0x02, // MT
            number: "+14155550199",
        }]),
        sent: Mutex::new(Vec::new()),
        stick_incoming: std::sync::atomic::AtomicBool::new(true),
        manage_calls_qmi_error: Some(0x001A),
    });
    let backend_err = Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
        synthetic_script.display().to_string(),
        std::time::Duration::from_secs(5),
        qmi_err.clone(),
    ));
    let service_err = CallService::with_parts(
        synthetic_dir.path().to_path_buf(),
        backend_err,
        Arc::new(LoopbackCallBridge::new()),
    );
    service_err.watch_modem().await;
    let ringing_err = service_err.reconcile(12 * 60).await.unwrap().remove(0);
    let err_reject = service_err
        .decline(
            &ringing_err.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        synthetic_flag.exists(),
        "fallback mmcli --hangup should have run and set synthetic MM terminated state"
    );
    assert!(
        err_reject
            .to_string()
            .contains("could not end the incoming call"),
        "synthetic MM terminated must NOT override QMI baseband INCOMING; got: {err_reject}"
    );
    assert_eq!(
        service_err.open_calls().len(),
        1,
        "ringing call must stay open when baseband never released"
    );
    let get_info_count = qmi_err
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|pkt| {
            pkt.len() >= 5
                && u16::from_le_bytes([pkt[3], pkt[4]]) == QMI_VOICE_MSG_GET_ALL_CALL_INFO
        })
        .count();
    assert!(
        get_info_count >= 2,
        "must re-query QMI baseband 0x002F after fallback mmcli --hangup; got {get_info_count}"
    );

    // Case 5: Target A (+14155550199) expired on baseband and a different caller B (+14155550200)
    // is the sole incoming QMI call -> must NEVER send VOICE_MANAGE_CALLS against B or mark A Declined.
    let mismatch_dir = TestTempDir::new("calls-qmi-1289-mismatch");
    let qmi_other = Arc::new(FakeQmiVoice {
        calls: Mutex::new(vec![SimCall {
            id: 9,
            state: 0x02,     // INCOMING
            direction: 0x02, // MT
            number: "+14155550200",
        }]),
        sent: Mutex::new(Vec::new()),
        stick_incoming: std::sync::atomic::AtomicBool::new(false),
        manage_calls_qmi_error: None,
    });
    let backend_other = Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
        qmi_other.clone(),
    ));
    let service_other = CallService::with_parts(
        mismatch_dir.path().to_path_buf(),
        backend_other,
        Arc::new(LoopbackCallBridge::new()),
    );
    service_other.watch_modem().await;
    let ringing_a = service_other.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = service_other.take_unpublished();
    let err_other = service_other
        .decline(
            &ringing_a.call_id,
            crate::local::CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err_other.to_string().contains("already ended"),
        "expected call_not_found when only caller B is ringing on baseband, got: {err_other}"
    );
    let manage_against_b = qmi_other
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|pkt| {
            pkt.len() >= 5 && u16::from_le_bytes([pkt[3], pkt[4]]) == QMI_VOICE_MSG_MANAGE_CALLS
        })
        .count();
    assert_eq!(
        manage_against_b, 0,
        "must never issue QMI VOICE_MANAGE_CALLS against a different caller"
    );
    assert_eq!(
        qmi_other.calls.lock().unwrap()[0].state,
        0x02,
        "caller B must remain INCOMING untouched"
    );
    assert_eq!(
        service_other.open_call(&ringing_a.call_id).unwrap().state,
        crate::local::CallState::RingingIn,
        "call A must not be ended as Declined"
    );
    assert!(
        service_other.take_unpublished().is_empty(),
        "call A must not publish a Declined snapshot"
    );
}
