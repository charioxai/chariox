// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// Row 1248 (`docs/VOICE.md`, Live voice conversations): the `VoiceConversation` request, its results and the
/// `voice_conversation` feed a client plays and shows.
#[test]
fn voice_conversation_protocol_shapes_and_hash() {
    let bytes = include_bytes!("voice-conversation-1041.json");
    assert_eq!(
        format!("{:x}", Sha256::digest(bytes)),
        "07b151df7418bb99f89d3552f6a6a4d57b90f5f134fac311b3c38fad7eaf5fd1"
    );
    let fixture: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    for wire in fixture["requests"].as_array().unwrap() {
        let parsed: LocalDaemonRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    for wire in fixture["responses"].as_array().unwrap() {
        let parsed: LocalDaemonResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    for wire in fixture["feed"].as_array().unwrap() {
        let parsed: crate::local::VoiceConversationFeedEvent =
            serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), *wire);
    }
    // A conversation is always with a named agent; an unknown op is refused, not guessed.
    for refused in [
        serde_json::json!({"VoiceConversation": {"command": {"op": "start"}}}),
        serde_json::json!({"VoiceConversation": {"command": {"op": "start", "target": {"session_id": "r", "agent_id": "a"}, "attachment_id": "x"}}}),
        serde_json::json!({"VoiceConversation": {"command": {"op": "mute_everyone"}}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(refused).is_err());
    }
}
