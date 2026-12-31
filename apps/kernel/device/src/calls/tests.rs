// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

    // Blocklist beats allowlist for inbound calls.
    let policy = CallPolicy {
        inbound_mode: InboundCallMode::AutoAnswerAllowed,
        allowed_numbers: vec!["+1 (415) 555-0101".to_string()],
        blocked_numbers: vec!["+14155550101".to_string()],
        ..CallPolicy::default()
    };
    assert!(matches!(
        policy.evaluate_inbound("+14155550101", 600),
        InboundDecision::Decline { .. }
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
        max_call_duration_secs: 300,
        quiet_hours: Some(QuietHours {
            start_minute: 22 * 60,
            end_minute: 7 * 60,
        }),
        default_country_code: None,
        call_agent: None,
        agent_prompt_additions: Default::default(),
    };
    let saved = save_policy(dir.path(), &policy).expect("save policy");
    assert_eq!(saved.allowed_numbers, vec!["+14155550102".to_string()]);
    assert_eq!(saved.blocked_numbers, vec!["+14155550199".to_string()]);
    assert!(policy_path(dir.path()).exists());

    let loaded = load_policy(dir.path()).expect("load policy");
    assert_eq!(loaded, saved);
}

#[test]
fn stored_call_policy_rejects_retired_l20_call_agent_fields() {
    let dir = TestTempDir::new("calls-policy-strict");
    std::fs::create_dir_all(dir.path()).unwrap();

    for (field, value) in [
        ("voice_engine", serde_json::json!("auto")),
        ("duplex_provider", serde_json::json!("openai")),
        ("voice", serde_json::json!("alloy")),
        ("require_matching_agent_provider", serde_json::json!(true)),
        ("session_id", serde_json::json!("room-1")),
    ] {
        let mut agent = serde_json::json!({
            "provider": "claude-p",
            "model": "claude-haiku-5-5",
            "account_id": "profile-1",
        });
        agent[field] = value;
        std::fs::write(
            policy_path(dir.path()),
            serde_json::json!({
                "inbound_mode": "auto_answer_allowed",
                "allowed_numbers": ["+14155550102"],
                "blocked_numbers": ["+14155550199"],
                "max_call_duration_secs": 600,
                "call_agent": agent
            })
            .to_string(),
        )
        .unwrap();

        let err = load_policy(dir.path()).expect_err(&format!(
            "retired/unknown call_agent field `{field}` must fail closed"
        ));
        assert!(
            err.to_string().contains("calls_policy_invalid"),
            "unexpected error for `{field}`: {err}"
        );
    }

    // A current policy without the retired fields loads and round-trips cleanly.
    std::fs::write(
        policy_path(dir.path()),
        serde_json::json!({
            "inbound_mode": "auto_answer_allowed",
            "allowed_numbers": ["+14155550102"],
            "blocked_numbers": ["+14155550199"],
            "max_call_duration_secs": 600,
            "call_agent": {
                "provider": "claude-p",
                "model": "claude-haiku-5-5",
                "account_id": "profile-1"
            }
        })
        .to_string(),
    )
    .unwrap();
    let loaded = load_policy(dir.path()).expect("current policy loads");
    let agent = loaded.call_agent.as_ref().expect("call_agent preserved");
    assert_eq!(
        (
            agent.provider.as_str(),
            agent.model.as_str(),
            agent.account_id.as_deref()
        ),
        ("claude-p", "claude-haiku-5-5", Some("profile-1"))
    );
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
async fn keypad_reports_service_restrictions_and_can_retry_without_exposing_modem_errors() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TestTempDir::new("calls-keypad-service");
    let script = dir.path().join("mmcli");
    std::fs::write(
        &script,
        r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
case "$*" in
  *--voice-create-call=*) echo /org/freedesktop/ModemManager1/Call/4 ;;
  *--start)
    if test -f refusal; then
      echo "error: couldn't start the call: GDBus.Error:org.freedesktop.ModemManager1.Error.Core.Unauthorized: $(cat refusal)" >&2
      exit 1
    fi ;;
  *--voice-delete-call=4) echo removed >> cleanup ;;
  *"-o 4") echo '{"call":{"dbus-path":"/org/freedesktop/ModemManager1/Call/4","properties":{"number":"+12025550123","direction":"outgoing","state":"dialing"}}}' ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let backend = MmcliModemBackend::with_binary(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
    );
    let refusal = dir.path().join("refusal");
    for (reason, expected) in [
        (
            "only emergency calls allowed",
            "Only emergency numbers are available. Wait for mobile service, then try again.",
        ),
        (
            "operation refused by test modem",
            "The phone couldn’t start the call. Check your SIM and mobile service, then try again.",
        ),
    ] {
        std::fs::write(&refusal, reason).unwrap();
        let error = backend
            .create_and_start_call("0", "+12025550123")
            .await
            .unwrap_err();
        let DaemonError::RelayTransport {
            message, retryable, ..
        } = error
        else {
            panic!("expected a phone service refusal");
        };
        assert_eq!(message, expected);
        assert!(retryable);
    }
    std::fs::remove_file(refusal).unwrap();
    let placed = backend
        .create_and_start_call("0", "+12025550123")
        .await
        .unwrap();
    assert_eq!(placed.state, ModemCallState::Dialing);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("cleanup")).unwrap(),
        "removed\nremoved\n"
    );
}

#[test]
fn row_1281_policy_persists_per_agent_prompt_additions_and_validates_bounds() {
    let dir = TestTempDir::new("row-1281-policy-prompt-additions");
    let wire = serde_json::json!({
        "inbound_mode": "ask_owner",
        "allowed_numbers": [],
        "blocked_numbers": [],
        "max_call_duration_secs": 600,
        "call_agent": {
            "provider": "claude",
            "model": "claude-sonnet-5-5",
            "account_id": null,
            "system_prompt_additions": "  Answer in Spanish when greeted in Spanish.\r\nOffer a callback after 14:00.  "
        },
        "agent_prompt_additions": {
            "agent-a": "  Keep replies under two sentences.  ",
            "agent-b": "   "
        }
    });
    let parsed: CallPolicy =
        serde_json::from_value(wire).expect("CallPolicy accepts per-agent prompt additions");
    let saved = save_policy(dir.path(), &parsed).expect("saves normalized additions");
    let reloaded = load_policy(dir.path()).expect("reloads normalized additions");
    assert_eq!(reloaded, saved);
    let encoded = serde_json::to_value(&reloaded).unwrap();
    assert_eq!(
        encoded["call_agent"]["system_prompt_additions"],
        serde_json::json!(
            "Answer in Spanish when greeted in Spanish.\nOffer a callback after 14:00."
        )
    );
    assert_eq!(
        encoded["agent_prompt_additions"],
        serde_json::json!({ "agent-a": "Keep replies under two sentences." })
    );

    // Oversized additions (> 4000 chars) and control characters must be rejected.
    let too_long = "x".repeat(4_001);
    let oversized: CallPolicy = serde_json::from_value(serde_json::json!({
        "inbound_mode": "ask_owner",
        "allowed_numbers": [],
        "blocked_numbers": [],
        "max_call_duration_secs": 600,
        "call_agent": {
            "provider": "claude",
            "model": "claude-sonnet-5-5",
            "account_id": null,
            "system_prompt_additions": too_long
        }
    }))
    .expect("deserializes before validation");
    assert!(
        oversized.validate_and_normalize().is_err(),
        "must reject additions over 4000 characters"
    );

    let with_ctrl: CallPolicy = serde_json::from_value(serde_json::json!({
        "inbound_mode": "ask_owner",
        "allowed_numbers": [],
        "blocked_numbers": [],
        "max_call_duration_secs": 600,
        "call_agent": {
            "provider": "claude",
            "model": "claude-sonnet-5-5",
            "account_id": null,
            "system_prompt_additions": "Hello\u{0007}world"
        }
    }))
    .expect("deserializes before validation");
    assert!(
        with_ctrl.validate_and_normalize().is_err(),
        "must reject non-whitespace control characters in prompt additions"
    );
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

#[test]
fn row_2214_stored_policy_ignores_removed_outbound_fields_and_does_not_serialize_them() {
    let dir = TestTempDir::new("calls-policy-row2214");
    std::fs::create_dir_all(dir.path()).unwrap();
    std::fs::write(
        policy_path(dir.path()),
        serde_json::json!({
            "inbound_mode": "auto_answer_allowed",
            "allowed_numbers": ["+14155550102"],
            "blocked_numbers": ["+14155550199"],
            "outbound_requires_confirmation": true,
            "outbound_allowed_numbers": ["+14155550111"],
            "max_call_duration_secs": 300
        })
        .to_string(),
    )
    .unwrap();

    let loaded = load_policy(dir.path()).expect("saved policy with old outbound fields loads");
    assert_eq!(loaded.inbound_mode, InboundCallMode::AutoAnswerAllowed);
    assert_eq!(loaded.allowed_numbers, vec!["+14155550102".to_string()]);
    assert_eq!(loaded.blocked_numbers, vec!["+14155550199".to_string()]);
    assert_eq!(loaded.max_call_duration_secs, 300);

    std::fs::write(
        policy_path(dir.path()),
        serde_json::json!({
            "inbound_mode": "ask_owner",
            "allowed_numbers": [],
            "blocked_numbers": ["+14155550199"],
            "removed_unknown_field": true,
            "max_call_duration_secs": 600
        })
        .to_string(),
    )
    .unwrap();
    let loaded_unknown =
        load_policy(dir.path()).expect("unknown top-level policy field is ignored");
    assert_eq!(
        loaded_unknown.blocked_numbers,
        vec!["+14155550199".to_string()]
    );

    let saved = save_policy(dir.path(), &loaded).expect("re-save policy");
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(policy_path(dir.path())).unwrap()).unwrap();
    assert!(raw.get("outbound_requires_confirmation").is_none(), "{raw}");
    assert!(raw.get("outbound_allowed_numbers").is_none(), "{raw}");
    assert_eq!(saved.blocked_numbers, vec!["+14155550199".to_string()]);
}

#[test]
fn row_1273_call_agent_usage_limit_persists_across_service_restart_until_reset_or_clear() {
    let dir = TestTempDir::new("calls-usage-limit-persist");
    let now = crate::session::unix_epoch_ms();
    let future_limit = CallAgentUsageLimit {
        provider: "claude".into(),
        account_profile: "default".into(),
        stopped_at_ms: now,
        reset_at_ms: Some(now + 3_600_000),
    };
    let make_service = || {
        CallService::with_parts(
            dir.path().to_path_buf(),
            Arc::new(MockModemBackend::new()),
            Arc::new(LoopbackCallBridge::new()),
        )
    };

    let service = make_service();
    let bound = CallAgentRef {
        session_id: "sess-phone".into(),
        agent_id: "agent-phone".into(),
    };
    let choice = CallAgentChoice {
        provider: "claude".into(),
        model: "claude-sonnet-5-5".into(),
        account_id: Some("default".into()),
        system_prompt_additions: None,
    };
    service
        .update_policy_and_call_agent(
            CallPolicy {
                call_agent: Some(choice.clone()),
                ..CallPolicy::default()
            },
            Some(bound.clone()),
        )
        .unwrap();
    service.record_call_agent_usage_limit(future_limit.clone());

    // A non-runtime policy tweak (prompt additions) keeps the persisted usage limit.
    service
        .update_policy_and_call_agent(
            CallPolicy {
                call_agent: Some(CallAgentChoice {
                    system_prompt_additions: Some("Be brief.".into()),
                    ..choice.clone()
                }),
                ..CallPolicy::default()
            },
            Some(bound.clone()),
        )
        .unwrap();

    // Restarting CallService on the same state directory restores the active usage limit.
    let restarted = make_service();
    assert_eq!(restarted.call_agent_usage_limit(), Some(future_limit));

    // Switching the call agent runtime target clears the persisted limit across restarts.
    restarted
        .update_policy_and_call_agent(
            CallPolicy {
                call_agent: Some(CallAgentChoice {
                    account_id: Some("backup".into()),
                    ..choice
                }),
                ..CallPolicy::default()
            },
            Some(bound),
        )
        .unwrap();
    assert_eq!(restarted.call_agent_usage_limit(), None);
    let after_switch = make_service();
    assert_eq!(after_switch.call_agent_usage_limit(), None);

    // Explicit clear removes a persisted limit with a named end.
    let second_limit = CallAgentUsageLimit {
        provider: "claude".into(),
        account_profile: "backup".into(),
        stopped_at_ms: now,
        reset_at_ms: Some(now + 1_800_000),
    };
    after_switch.record_call_agent_usage_limit(second_limit.clone());
    assert_eq!(make_service().call_agent_usage_limit(), Some(second_limit));
    after_switch.clear_call_agent_usage_limit();
    assert_eq!(make_service().call_agent_usage_limit(), None);
}

#[test]
fn row_1273_usage_limit_without_named_end_is_not_persisted_across_restart() {
    let dir = TestTempDir::new("calls-usage-limit-unnamed-end");
    let now = crate::session::unix_epoch_ms();
    let make_service = || {
        CallService::with_parts(
            dir.path().to_path_buf(),
            Arc::new(MockModemBackend::new()),
            Arc::new(LoopbackCallBridge::new()),
        )
    };

    // Seed a persisted limit with a named end, then record one without a named end.
    let service = make_service();
    service.record_call_agent_usage_limit(CallAgentUsageLimit {
        provider: "claude".into(),
        account_profile: "default".into(),
        stopped_at_ms: now,
        reset_at_ms: Some(now + 3_600_000),
    });
    assert!(dir.path().join("call_agent_usage_limit.json").exists());

    let unnamed = CallAgentUsageLimit {
        provider: "claude".into(),
        account_profile: "default".into(),
        stopped_at_ms: now,
        reset_at_ms: None,
    };
    service.record_call_agent_usage_limit(unnamed.clone());
    assert_eq!(service.call_agent_usage_limit(), Some(unnamed));
    assert!(
        !dir.path().join("call_agent_usage_limit.json").exists(),
        "unnamed-end limit must not leave a persisted file on disk"
    );
    assert_eq!(
        make_service().call_agent_usage_limit(),
        None,
        "restart frees a call agent whose limit had no named end"
    );

    // An on-disk file lacking reset_at_ms is also ignored and removed on load.
    std::fs::write(
        dir.path().join("call_agent_usage_limit.json"),
        serde_json::json!({
            "provider": "claude",
            "account_profile": "default",
            "stopped_at_ms": now,
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(make_service().call_agent_usage_limit(), None);
    assert!(
        !dir.path().join("call_agent_usage_limit.json").exists(),
        "unnamed-end usage limit file should be removed on load"
    );
}

#[test]
fn row_1273_expired_or_corrupt_call_agent_usage_limit_is_ignored_on_restart() {
    let dir = TestTempDir::new("calls-usage-limit-expired");
    let now = crate::session::unix_epoch_ms();
    let expired = CallAgentUsageLimit {
        provider: "claude".into(),
        account_profile: "default".into(),
        stopped_at_ms: now.saturating_sub(120_000),
        reset_at_ms: Some(now.saturating_sub(1_000)),
    };
    policy::save_call_agent_usage_limit(dir.path(), Some(&expired)).unwrap();

    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MockModemBackend::new()),
        Arc::new(LoopbackCallBridge::new()),
    );
    assert_eq!(service.call_agent_usage_limit(), None);
    assert!(
        !dir.path().join("call_agent_usage_limit.json").exists(),
        "expired usage limit file should be removed on load"
    );

    std::fs::write(dir.path().join("call_agent_usage_limit.json"), b"{bad json").unwrap();
    let corrupt_service = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MockModemBackend::new()),
        Arc::new(LoopbackCallBridge::new()),
    );
    assert_eq!(corrupt_service.call_agent_usage_limit(), None);
}

#[cfg(unix)]
#[tokio::test]
async fn row_2464_mmcli_roaming_reads_sim_home_mcc_and_qualifies_local_contact_number() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TestTempDir::new("calls-row2464-mmcli");
    let script = dir.path().join("mmcli");
    let log = dir.path().join("dial.log");
    let state = dir.path().join("state.txt");
    std::fs::write(&state, "roaming-fi").unwrap();

    let body = format!(
        r#"#!/bin/sh
STATE=$(cat '{state}')
case "$*" in
  "-J -L")
    echo '{{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}}' ;;
  "-J -m 0")
    if [ "$STATE" = "roaming-fi" ]; then
      echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"state":"registered","own-numbers":[],"sim":"/org/freedesktop/ModemManager1/SIM/0"}},"3gpp":{{"operator-code":"26201","registration-state":"roaming"}},"voice":{{"emergency-only":"no"}}}}}}'
    else
      echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"state":"registered","own-numbers":[],"sim":"--"}},"3gpp":{{"operator-code":"26201","registration-state":"roaming"}},"voice":{{"emergency-only":"no"}}}}}}'
    fi ;;
  "-J -i 0")
    echo '{{"sim":{{"dbus-path":"/org/freedesktop/ModemManager1/SIM/0","properties":{{"operator-code":"24405","imsi":"244050000000001"}}}}}}' ;;
  "-J -m 0 --voice-list-calls")
    echo '{{"modem.voice.call":[]}}' ;;
  "-m 0 --voice-create-call=number="*)
    NUM=${{3#--voice-create-call=number=}}
    echo "$NUM" >> '{log}'
    CID=$(wc -l < '{log}' | tr -d ' ')
    echo "Successfully created new call: /org/freedesktop/ModemManager1/Call/$CID" ;;
  "-m 0 -o "*" --start")
    echo "started" ;;
  "-J -m 0 -o "*)
    CID=$5
    NUM=$(sed -n "${{CID}}p" '{log}')
    echo "{{\"call\":{{\"dbus-path\":\"/org/freedesktop/ModemManager1/Call/$CID\",\"properties\":{{\"number\":\"$NUM\",\"direction\":\"outgoing\",\"state\":\"dialing\"}}}}}}" ;;
  "-m 0 -o "*" --hangup")
    echo "hungup" ;;
  *) exit 1 ;;
esac
"#,
        state = state.display(),
        log = log.display(),
    );
    std::fs::write(&script, body).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let backend = Arc::new(MmcliModemBackend::with_binary(
        script.display().to_string(),
        std::time::Duration::from_secs(5),
    ));
    let bridge = Arc::new(LoopbackCallBridge::new());
    let service = CallService::with_parts(dir.path().to_path_buf(), backend, bridge);
    service.watch_modem().await;
    let owner = || crate::local::CallActor::Person {
        client: "phone".into(),
    };

    let placed = service
        .place_with_source(
            "040 555 0101",
            super::dial_country::DialSource::SavedContactWithoutCountryCode,
            owner(),
        )
        .await
        .expect("roaming saved contact dial succeeds");
    assert_eq!(placed.number.as_deref(), Some("+358405550101"));

    // A local number typed on the keypad while roaming (not from a saved contact) is dialled verbatim.
    let placed_direct = service
        .place_with_source(
            "030 5550123",
            super::dial_country::DialSource::Direct,
            owner(),
        )
        .await
        .expect("roaming direct local dial succeeds");
    assert_eq!(placed_direct.number.as_deref(), Some("0305550123"));

    // When nothing reliable identifies the home country while roaming, dial as saved.
    std::fs::write(&state, "roaming-unknown").unwrap();
    let placed_unknown = service
        .place_with_source(
            "600 555 019",
            super::dial_country::DialSource::SavedContactWithoutCountryCode,
            owner(),
        )
        .await
        .expect("unknown-home roaming dial succeeds");
    assert_eq!(placed_unknown.number.as_deref(), Some("600555019"));

    // International 00-prefixed calls convert 00 -> + via the shared call/text rule (row 3135).
    let placed_00 = service
        .place_with_source(
            "0034 600 555 019",
            super::dial_country::DialSource::Direct,
            owner(),
        )
        .await
        .expect("00-prefixed dial converts 00 to +");
    assert_eq!(placed_00.number.as_deref(), Some("+34600555019"));

    let dialled: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        dialled,
        vec!["+358405550101", "0305550123", "600555019", "+34600555019"]
    );
}
