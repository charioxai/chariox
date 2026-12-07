//! Wire shape tests for Voice (P1 Speak + P3 capabilities), Dictation streaming (P2), and Calls (P4).
use super::*;

#[test]
fn voice_dictation_partial_and_call_shapes_roundtrip() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1024);
    };

    let requests = [
        serde_json::json!({"Voice": {"command": {"op": "status"}}}),
        serde_json::json!({"Voice": {"command": {"op": "download_model"}}}),
        serde_json::json!({"Voice": {"command": {"op": "set_service", "service": "local"}}}),
        serde_json::json!({"Voice": {"command": {"op": "set_service", "service": "openai"}}}),
        serde_json::json!({"Voice": {"command": {"op": "set_service", "service": "elevenlabs"}}}),
        serde_json::json!({"Voice": {"command": {"op": "clear_service"}}}),
        serde_json::json!({"Voice": {"command": {"op": "set_voice", "voice": "en_US-ljspeech-medium"}}}),
        serde_json::json!({"Voice": {"command": {"op": "set_language", "language": "es"}}}),
        serde_json::json!({"Voice": {"command": {"op": "speak_text", "text": "Build complete.", "raw": false}}}),
        serde_json::json!({"Voice": {"command": {"op": "speak_agent_answer", "session_id": "sess-1", "agent_id": "agent-1", "prompt_id": "prompt-1"}}}),
        serde_json::json!({"Voice": {"command": {"op": "read_audio_chunk", "utterance_id": "utt-1", "offset": 0}}}),
        serde_json::json!({"Voice": {"command": {"op": "cancel_speak", "utterance_id": "utt-1"}}}),
        serde_json::json!({"Voice": {"command": {"op": "capabilities"}}}),
        serde_json::json!({"Voice": {"command": {"op": "bind_app_provider", "installation_id": "app-1", "provider_id": "openai"}}}),
        serde_json::json!({"Dictation": {"command": {"op": "transcribe_partial", "upload_id": "rec-1"}}}),
        serde_json::json!({"Call": {"command": {"op": "status"}}}),
        serde_json::json!({
            "Call": {
                "command": {
                    "op": "set_policy",
                    "policy": {
                        "inbound_mode": "auto_answer_allowed",
                        "allowed_numbers": ["+14155552671"],
                        "blocked_numbers": ["+14155550199"],
                        "outbound_requires_confirmation": true,
                        "outbound_allowed_numbers": [],
                        "max_call_duration_secs": 600,
                        "quiet_hours": {"start_minute": 1320, "end_minute": 420}
                    }
                }
            }
        }),
        serde_json::json!({"Call": {"command": {"op": "list_calls", "modem_id": "0"}}}),
        serde_json::json!({"Call": {"command": {"op": "place_call", "modem_id": "0", "number": "+14155552671", "confirmed": false}}}),
        serde_json::json!({"Call": {"command": {"op": "answer_call", "modem_id": "0", "call_id": "7"}}}),
        serde_json::json!({"Call": {"command": {"op": "hangup_call", "modem_id": "0", "call_id": "7"}}}),
        serde_json::json!({"Call": {"command": {"op": "send_dtmf", "modem_id": "0", "call_id": "7", "digits": "123#"}}}),
    ];

    for expected in requests {
        let parsed: crate::local::LocalDaemonRequest =
            serde_json::from_value(expected.clone()).expect("request deserializes");
        assert_eq!(serde_json::to_value(parsed).unwrap(), expected);
    }

    let responses = [
        serde_json::json!({
            "Voice": {
                "result": {
                    "event": "status",
                    "status": {
                        "configured": true,
                        "key_state": "not_required",
                        "service": "local",
                        "vault_key": null,
                        "model_id": "en_US-ljspeech-medium",
                        "model_size_bytes": 89996813,
                        "model": {"state": "ready"},
                        "voice": null,
                        "language": "en",
                        "local_supported": true
                    }
                }
            }
        }),
        serde_json::json!({
            "Voice": {
                "result": {
                    "event": "utterance_ready",
                    "utterance_id": "utt-1",
                    "spoken_text": "Build complete.",
                    "sample_rate_hz": 22050,
                    "total_bytes": 44100,
                    "truncated": false
                }
            }
        }),
        serde_json::json!({
            "Voice": {
                "result": {
                    "event": "audio_chunk",
                    "utterance_id": "utt-1",
                    "offset": 0,
                    "pcm_base64": "AQAB",
                    "eof": true
                }
            }
        }),
        serde_json::json!({
            "Voice": {
                "result": {
                    "event": "cancelled",
                    "utterance_id": "utt-1"
                }
            }
        }),
        serde_json::json!({
            "Voice": {
                "result": {
                    "event": "capabilities",
                    "providers": [
                        {
                            "id": "openai",
                            "display_name": "OpenAI",
                            "agent_provider_id": "codex",
                            "capabilities": ["listen", "speak", "duplex"],
                            "local": false,
                            "configured": true
                        }
                    ]
                }
            }
        }),
        serde_json::json!({
            "Voice": {
                "result": {
                    "event": "app_provider_bound",
                    "installation_id": "app-1",
                    "provider_id": "openai"
                }
            }
        }),
        serde_json::json!({
            "Dictation": {
                "result": {
                    "event": "partial_transcript",
                    "text": "The build finished",
                    "stable_prefix": "The build",
                    "language": "en",
                    "processed_bytes": 32000
                }
            }
        }),
        serde_json::json!({
            "Call": {
                "result": {
                    "event": "outbound_outcome",
                    "outcome": {
                        "outcome": "confirmation_required",
                        "number": "+14155552671"
                    }
                }
            }
        }),
        serde_json::json!({
            "Call": {
                "result": {
                    "event": "hung_up",
                    "call_id": "7"
                }
            }
        }),
        serde_json::json!({
            "Call": {
                "result": {
                    "event": "dtmf_sent",
                    "call_id": "7"
                }
            }
        }),
    ];

    for expected in responses {
        let parsed: LocalDaemonResponse =
            serde_json::from_value(expected.clone()).expect("response deserializes");
        assert_eq!(serde_json::to_value(parsed).unwrap(), expected);
    }
}

#[test]
fn voice_and_call_reject_unknown_ops_and_fields() {
    for invalid in [
        serde_json::json!({"Voice": {"command": {"op": "stream_forever"}}}),
        serde_json::json!({"Voice": {"command": {"op": "status"}, "extra": true}}),
        serde_json::json!({"Voice": {"command": {"op": "speak_text", "text": "hi", "extra": true}}}),
        serde_json::json!({"Voice": {"command": {"op": "speak_text"}}}),
        serde_json::json!({"Call": {"command": {"op": "dial_now"}}}),
        serde_json::json!({"Call": {"command": {"op": "status"}, "extra": 1}}),
        serde_json::json!({"Call": {"command": {"op": "list_calls", "modem_id": "0", "extra": 1}}}),
        serde_json::json!({"Dictation": {"command": {"op": "transcribe_partial", "upload_id": "u1", "extra": true}}}),
    ] {
        assert!(
            serde_json::from_value::<crate::local::LocalDaemonRequest>(invalid.clone()).is_err(),
            "expected invalid payload to be rejected: {invalid}"
        );
    }
}
