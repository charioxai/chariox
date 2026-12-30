// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Protocol 1040 (row 1029): phone call requests and replies.
use super::*;

#[test]
fn calls_1040_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1040);
    };
    let bytes = include_bytes!("calls-1040.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "ed3fb0d4dca8783fd6ae8a0e7deb497a6279f03c22578ec660644fa266b56ecf"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let card: crate::session::RuntimeInteraction =
        serde_json::from_value(snapshot["ringing_card"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(card).unwrap(),
        snapshot["ringing_card"]
    );
    for (key, event) in snapshot["events"].as_object().unwrap() {
        let parsed: crate::transport::kernel_protocol::KernelEvent =
            serde_json::from_value(event.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), event, "{key}");
    }
    for (key, request) in snapshot["requests"].as_object().unwrap() {
        let parsed: crate::local::LocalDaemonRequest =
            serde_json::from_value(request.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), request, "{key}");
    }
    for (key, response) in snapshot["responses"].as_object().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(&serde_json::to_value(parsed).unwrap(), response, "{key}");
    }
}

#[test]
fn call_requests_refuse_unknown_fields() {
    for request in [
        serde_json::json!({"Call": {"command": {"op": "send_dtmf", "call_id": "c", "tones": "1", "extra": 1}}}),
        serde_json::json!({"Call": {"command": {"op": "hangup", "call_id": "c", "extra": 1}}}),
        serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {"kind": "agent", "instruction": "i", "x": 1}}}}),
        // The call agent is the phone's own: a client names no Room or agent for it.
        serde_json::json!({"Call": {"command": {"op": "answer", "call_id": "c", "handler": {"kind": "agent", "session_id": "s", "instruction": "i"}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_policy", "policy": {"call_agent": {"session_id": "s", "agent_id": "a"}}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_policy", "policy": {"call_agent": {"provider": "claude", "model": "m", "account_id": null, "session_id": "s"}}}}}),
        serde_json::json!({"Call": {"command": {"op": "set_audio_route", "call_id": "c", "muted": true}}}),
        serde_json::json!({"Call": {"command": {"op": "hand_to_agent", "call_id": "c", "extra": 1}}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(request.clone()).is_err(),
            "{request}"
        );
    }
}

#[test]
fn call_hand_to_agent_1042_round_trip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1042);
    };
    for request in [
        serde_json::json!({"Call": {"command": {"op": "hand_to_agent", "call_id": "call-1"}}}),
        serde_json::json!({"Call": {"command": {"op": "hand_to_agent", "call_id": "call-1", "instruction": "Take a message."}}}),
    ] {
        let parsed: crate::local::LocalDaemonRequest =
            serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), request);
    }
}

#[test]
fn call_end_cause_1114_round_trip_and_rejects_unknown_value() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1114);
    };
    for (wire, cause) in [
        ("busy", crate::local::CallEndCause::Busy),
        ("declined", crate::local::CallEndCause::Declined),
        ("busy_or_refused", crate::local::CallEndCause::BusyOrRefused),
        ("no_answer", crate::local::CallEndCause::NoAnswer),
        (
            "credit_or_barred",
            crate::local::CallEndCause::CreditOrBarred,
        ),
        ("network", crate::local::CallEndCause::Network),
        (
            "call_no_voice_here",
            crate::local::CallEndCause::NoVoiceHere,
        ),
    ] {
        let value = serde_json::json!(wire);
        let parsed: crate::local::CallEndCause = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(parsed, cause);
        assert_eq!(serde_json::to_value(parsed).unwrap(), value);
    }
    assert!(
        serde_json::from_value::<crate::local::CallEndCause>(serde_json::json!("free_text"))
            .is_err()
    );
}

#[test]
fn calls_wire_types_1042_contract_hash() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    // Any CallCommand or call wire-shape change in `types/calls.rs` must bump protocol & update this pin.
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(include_str!(
                "../../../../../base/src/local/api/types/calls.rs"
            ))
        ),
        "bf95f2d64bf7374862e6034a9341e4f87e7724f4ab6ed29bc76fa77ac1cb9422"
    );
}

#[test]
fn call_agent_unavailable_1066_round_trip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1066);
    };
    let card = serde_json::json!({
        "number": "+12025550146", "contact_name": null, "machine_id": "machine-1", "machine_name": "phone",
        "agent_unavailable": {"reason": "On Wi-Fi it can.", "remedy": "wifi"}
    });
    let parsed: crate::local::CallCard = serde_json::from_value(card.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), card);
    for state in [
        serde_json::json!({"unavailable": {"reason": "Sign in again.", "remedy": "accounts"}}),
        serde_json::json!({"unavailable": {"reason": "Choose one.", "remedy": "call_agent"}}),
        serde_json::json!({"unavailable": {"reason": "Try again in a moment."}}),
    ] {
        let parsed: crate::local::CallAgentState = serde_json::from_value(state.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), state);
    }
}

#[test]
fn call_mark_missed_seen_and_missed_count_round_trip() {
    let request = serde_json::json!({"Call": {"command": {"op": "mark_missed_seen"}}});
    let parsed: crate::local::LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), request);

    let status = crate::local::CallServiceStatus {
        modem: crate::local::CallModemState::NoModem,
        policy: crate::calls::CallPolicy::default(),
        policy_warning: None,
        call_agent: None,
        open_calls: Vec::new(),
        missed_count: 2,
        deleted_calls: 0,
        texts_locked: false,
        default_system_prompt: None,
    };
    let encoded = serde_json::to_value(&status).unwrap();
    assert_eq!(encoded["missed_count"], serde_json::json!(2));
    assert_eq!(
        serde_json::from_value::<crate::local::CallServiceStatus>(encoded).unwrap(),
        status
    );
}

#[test]
fn deleting_a_call_round_trips_and_an_agent_may_send_it() {
    let request = serde_json::json!({"Call": {"command": {"op": "delete", "call_id": "call-1"}}});
    let parsed: crate::local::LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), request);
    let crate::local::LocalDaemonRequest::Call(call) = parsed else {
        panic!("a call request");
    };
    assert!(call.open_to_agents());

    let answer = serde_json::json!({"event": "deleted", "call_id": "call-1"});
    let parsed: crate::local::CallResult = serde_json::from_value(answer.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), answer);

    // The count is left out while nothing was deleted, as an older phone sends it.
    let status = |deleted_calls| crate::local::CallServiceStatus {
        modem: crate::local::CallModemState::NoModem,
        policy: crate::calls::CallPolicy::default(),
        policy_warning: None,
        call_agent: None,
        open_calls: Vec::new(),
        missed_count: 0,
        deleted_calls,
        texts_locked: false,
        default_system_prompt: None,
    };
    let none = serde_json::to_value(status(0)).unwrap();
    assert!(none.get("deleted_calls").is_none());
    let some = serde_json::to_value(status(3)).unwrap();
    assert_eq!(some["deleted_calls"], 3);
    for value in [none, some] {
        let parsed: crate::local::CallServiceStatus =
            serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), value);
    }
}

#[test]
fn a_call_with_a_locked_text_says_why_it_is_missing() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1081) };
    for (lock, word) in [
        (crate::local::CallTextLock::Vault, "vault"),
        (crate::local::CallTextLock::OtherVault, "other_vault"),
    ] {
        assert_eq!(serde_json::to_value(lock).unwrap(), word);
        assert_eq!(
            serde_json::from_value::<crate::local::CallTextLock>(word.into()).unwrap(),
            lock
        );
    }
    let status = |texts_locked| crate::local::CallServiceStatus {
        modem: crate::local::CallModemState::NoModem,
        policy: crate::calls::CallPolicy::default(),
        policy_warning: None,
        call_agent: None,
        open_calls: Vec::new(),
        missed_count: 0,
        deleted_calls: 0,
        texts_locked,
        default_system_prompt: None,
    };
    let open = serde_json::to_value(status(false)).unwrap();
    assert!(
        open.get("texts_locked").is_none(),
        "an older phone sends nothing"
    );
    let locked = serde_json::to_value(status(true)).unwrap();
    assert_eq!(locked["texts_locked"], true);
    let parsed: crate::local::CallServiceStatus = serde_json::from_value(locked).unwrap();
    assert!(parsed.texts_locked);
}

#[test]
fn call_agent_system_prompt_and_audit_version_round_trip() {
    let mut additions = std::collections::BTreeMap::new();
    additions.insert(
        "agent-phone-1".to_owned(),
        "Answer in Finnish if greeted in Finnish.".to_owned(),
    );
    let policy = crate::calls::CallPolicy {
        call_agent: Some(crate::calls::CallAgentChoice {
            provider: "claude".into(),
            model: "claude-sonnet-5-5".into(),
            account_id: None,
            system_prompt_additions: Some("Offer a callback after 14:00.".into()),
        }),
        agent_prompt_additions: additions,
        ..crate::calls::CallPolicy::default()
    };
    let status = crate::local::CallServiceStatus {
        modem: crate::local::CallModemState::NoModem,
        policy,
        policy_warning: None,
        call_agent: None,
        open_calls: Vec::new(),
        missed_count: 0,
        deleted_calls: 0,
        texts_locked: false,
        default_system_prompt: Some(crate::local::CallDefaultSystemPrompt::current()),
    };
    let encoded = serde_json::to_value(&status).unwrap();
    assert_eq!(
        encoded["default_system_prompt"]["version"],
        serde_json::json!(crate::calls::CALL_AGENT_DEFAULT_PROMPT_VERSION)
    );
    assert_eq!(
        encoded["policy"]["call_agent"]["system_prompt_additions"],
        serde_json::json!("Offer a callback after 14:00.")
    );
    assert_eq!(
        encoded["policy"]["agent_prompt_additions"]["agent-phone-1"],
        serde_json::json!("Answer in Finnish if greeted in Finnish.")
    );
    assert_eq!(
        serde_json::from_value::<crate::local::CallServiceStatus>(encoded).unwrap(),
        status
    );

    let audit = crate::local::CallAudit {
        handler_chosen_by: None,
        ended_by: None,
        instruction: Some("Take a message.".into()),
        voice_mode: crate::local::CallVoiceMode::Duplex,
        voice_services: vec!["OpenAI live voice".into()],
        disclosure_played: true,
        tools_used: Vec::new(),
        summary: None,
        audio_kept: false,
        guidance: Vec::new(),
        voice_fallback: None,
        voice_timing: None,
        system_prompt_version: Some(crate::calls::CALL_AGENT_DEFAULT_PROMPT_VERSION.into()),
    };
    let encoded_audit = serde_json::to_value(&audit).unwrap();
    assert_eq!(
        encoded_audit["system_prompt_version"],
        serde_json::json!(crate::calls::CALL_AGENT_DEFAULT_PROMPT_VERSION)
    );
    assert_eq!(
        serde_json::from_value::<crate::local::CallAudit>(encoded_audit).unwrap(),
        audit
    );
}

#[test]
fn call_policy_1100_omits_removed_outbound_fields() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1100);
    };
    let encoded = serde_json::to_value(crate::calls::CallPolicy::default()).unwrap();
    assert!(
        encoded.get("outbound_requires_confirmation").is_none(),
        "{encoded}"
    );
    assert!(
        encoded.get("outbound_allowed_numbers").is_none(),
        "{encoded}"
    );
    let with_removed = serde_json::json!({
        "inbound_mode": "ask_owner",
        "allowed_numbers": [],
        "blocked_numbers": ["+14155550199"],
        "outbound_requires_confirmation": true,
        "outbound_allowed_numbers": ["+14155550111"],
        "max_call_duration_secs": 600,
        "quiet_hours": null
    });
    let parsed: crate::calls::CallPolicy = serde_json::from_value(with_removed).unwrap();
    assert_eq!(parsed.blocked_numbers, vec!["+14155550199".to_string()]);
}
