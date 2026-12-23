//! Protocol 603: kernel dictation requests and replies.
use super::*;

#[test]
fn dictation_603_snapshot() {
    const {
        assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 603);
    };
    const {
        assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 209);
    };
    let bytes = include_bytes!("dictation-603.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "0ca51c52c9411310b0405354d3517649a38c5c9c8259e270ccf95458ad1fb3f7"
    );
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    for key in [
        "service_local_request",
        "service_openai_request",
        "service_elevenlabs_request",
        "status_request",
        "clear_service_request",
        "download_request",
        "language_request",
        "append_request",
        "transcribe_request",
        "transcribe_context_request",
    ] {
        let request: crate::local::LocalDaemonRequest =
            serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            snapshot[key],
            "{key}"
        );
    }
    for key in [
        "status_local",
        "status_not_configured",
        "status_vault_locked",
        "status_key_missing",
        "status_openai",
        "status_elevenlabs",
        "status_not_downloaded",
        "status_downloading",
        "status_failed",
        "audio_accepted",
        "transcript",
    ] {
        let response: LocalDaemonResponse = serde_json::from_value(snapshot[key].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            snapshot[key],
            "{key}"
        );
    }
}

#[test]
fn dictation_rejects_unknown_operations_and_fields() {
    for invalid in [
        serde_json::json!({"Dictation": {"command": {"op": "record"}}}),
        serde_json::json!({"Dictation": {"command": {"op": "set_languages", "languages": [], "auto_detect": true, "extra": true}}}),
        serde_json::json!({"Dictation": {"command": {"op": "transcribe"}}}),
        serde_json::json!({"Dictation": {"command": {"op": "set_language", "language": "es"}}}),
        serde_json::json!({"Dictation": {"command": {"op": "use_better_model"}}}),
    ] {
        assert!(serde_json::from_value::<crate::local::LocalDaemonRequest>(invalid).is_err());
    }
}

#[test]
fn dictation_594_snapshot_remains_the_original_local_only_contract() {
    let bytes = include_bytes!("dictation-594.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "a131c1d3aa3031fb91d89dfe54a01e21bf9f02bf0db07961262b791a4b3dcece"
    );
    let value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert!(value.get("service_openai_request").is_none());
}

/// Row 1974, local 1082: a phone offers a better speech model beside the small one.
#[test]
fn dictation_1082_offers_a_better_model() {
    for command in [
        serde_json::json!({"op": "download_better_model", "mobile_data": false}),
        serde_json::json!({"op": "use_better_model", "on": true}),
    ] {
        let request = serde_json::json!({"Dictation": {"command": command}});
        let read: crate::local::LocalDaemonRequest =
            serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), request);
    }
    let status = |better: Option<serde_json::Value>| {
        let mut status = serde_json::json!({
            "configured": true, "key_state": "not_required", "service": "local", "vault_key": null,
            "model_id": "whisper-base-q5_1", "model_size_bytes": 59_707_625, "model": {"state": "ready"},
            "languages": ["en"], "auto_detect": false, "languages_chosen": false,
        });
        if let Some(better) = better {
            status["better"] = better;
        }
        serde_json::json!({"Dictation": {"result": {"event": "status", "status": status}}})
    };
    // A machine with one model says nothing about another one.
    for reply in [
        status(None),
        status(Some(serde_json::json!({
            "model_id": "parakeet-tdt-0.6b-v3-int8", "size_bytes": 522_887_288,
            "free_bytes_needed": 2_460_000_000_u64, "memory_bytes": 1_140_000_000,
            "model": {"state": "not_downloaded"}, "in_use": false, "small_model_ready": true,
        }))),
    ] {
        let read: LocalDaemonResponse = serde_json::from_value(reply.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), reply);
    }
}
