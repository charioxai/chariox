use super::*;

// APP-CONFIRM-01, local 1063 / peer 477: an App action the person is asked about is an `app-confirm-*` agent card that carries
// the kernel's own App and publisher frame, and its signed declaration names the compact view that previews the input.
#[test]
fn app_confirmation_shapes_are_pinned() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1063) };
    let frame = crate::local::AppConfirmationFrame {
        installation_id: "campaign".into(),
        app_id: "com.chariox.campaign".into(),
        app_name: "Campaign".into(),
        publisher_id: "com.chariox".into(),
        publisher_name: "Chariox".into(),
        action_name: "pay".into(),
        group_name: "Pay for campaigns".into(),
        labels: [chariox_app_package::v2::ActionLabel::Spends].into(),
        input: "{\n  \"amount\": 1200\n}".into(),
        preview: None,
    };
    let interaction = crate::session::RuntimeInteraction::new(
        "app-confirm-1",
        "agent",
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Campaign: Pay for campaigns?".into()),
        "It spends money.\nInput:\n{\n  \"amount\": 1200\n}",
        vec![
            crate::session::RuntimeInteractionChoice::new(
                "confirm",
                "Once",
                "confirm",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            crate::session::RuntimeInteractionChoice::new(
                "always",
                "Always for this agent",
                "always",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
            ),
            crate::session::RuntimeInteractionChoice::new(
                "cancel",
                "No",
                "cancel",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
            ),
        ],
        None,
        Some(300),
        Some("cancel".into()),
    )
    .with_app_confirmation(frame)
    .with_card_type("app_view_confirmation");
    let mut wire = serde_json::to_value(interaction).unwrap();
    wire["requested_at_ms"] = serde_json::json!(1);
    assert_eq!(
        wire["app_confirmation"],
        serde_json::json!({
            "installation_id": "campaign", "app_id": "com.chariox.campaign", "app_name": "Campaign",
            "publisher_id": "com.chariox", "publisher_name": "Chariox", "action_name": "pay",
            "group_name": "Pay for campaigns", "labels": ["spends"],
            "input": "{\n  \"amount\": 1200\n}"
        })
    );
    // The frame is the kernel's whole statement: a partial or extended frame is refused.
    for refused in [
        serde_json::json!({"installation_id": "campaign", "app_name": "Campaign"}),
        serde_json::json!({
            "installation_id": "campaign", "app_id": "a", "app_name": "A", "publisher_id": "p",
            "publisher_name": "P", "action_name": "pay", "group_name": "Pay", "labels": [], "input": "{}", "icon": "x"
        }),
    ] {
        assert!(serde_json::from_value::<crate::local::AppConfirmationFrame>(refused).is_err());
    }
    let action: chariox_app_package::v2::UiActionDeclaration =
        serde_json::from_value(serde_json::json!({
            "name": "pay", "description": "Pay for the campaign", "inputSchema": {"type": "object"},
            "confirmationView": "review_payment"
        }))
        .unwrap();
    let action = serde_json::to_value(action).unwrap();
    // The client reads these very shapes (`fixtures/app-confirmation-protocol.json`).
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../../fixtures/app-confirmation-protocol.json"
    ))
    .unwrap();
    assert_eq!(fixture["local"], LOCAL_DAEMON_PROTOCOL_VERSION);
    assert_eq!(
        fixture["peer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    assert_eq!(fixture["interaction"], wire);
    assert_eq!(fixture["action"], action);
    let snapshot = serde_json::json!({"action": action, "interaction": wire});
    let digest = Sha256::digest(serde_json::to_vec(&snapshot).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "547957182d38611e93910ff50840f03f15eb834096ec166d7511dba9fd3afe43"
    );
}

#[test]
fn app_confirmation_preview_time_range_shape_is_pinned() {
    const { assert!(LOCAL_DAEMON_PROTOCOL_VERSION >= 1142) };
    const { assert!(crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION >= 496) };

    let timed = crate::local::AppConfirmationPreviewRow {
        label: "When".into(),
        value: "Dec 29, 08:00 – 09:00 UTC".into(),
        time_range: Some(crate::local::AppConfirmationTimeRange {
            start_ms: 1_798_531_200_000,
            end_ms: 1_798_534_800_000,
            all_day: false,
        }),
    };
    assert_eq!(
        serde_json::to_value(&timed).unwrap(),
        serde_json::json!({
            "label": "When",
            "value": "Dec 29, 08:00 – 09:00 UTC",
            "time_range": { "start_ms": 1_798_531_200_000_i64, "end_ms": 1_798_534_800_000_i64 }
        })
    );

    let all_day = crate::local::AppConfirmationPreviewRow {
        label: "When".into(),
        value: "Dec 29".into(),
        time_range: Some(crate::local::AppConfirmationTimeRange {
            start_ms: 1_798_502_400_000,
            end_ms: 1_798_588_800_000,
            all_day: true,
        }),
    };
    assert_eq!(
        serde_json::to_value(&all_day).unwrap(),
        serde_json::json!({
            "label": "When",
            "value": "Dec 29",
            "time_range": {
                "start_ms": 1_798_502_400_000_i64,
                "end_ms": 1_798_588_800_000_i64,
                "all_day": true
            }
        })
    );

    let plain = crate::local::AppConfirmationPreviewRow {
        label: "To".into(),
        value: "guest@example.invalid".into(),
        time_range: None,
    };
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        serde_json::json!({ "label": "To", "value": "guest@example.invalid" })
    );

    for bad in [
        serde_json::json!({
            "label": "When",
            "value": "x",
            "time_range": { "start_ms": 1, "end_ms": 2, "extra": true }
        }),
        serde_json::json!({ "label": "When", "value": "x", "extra": 1 }),
    ] {
        assert!(serde_json::from_value::<crate::local::AppConfirmationPreviewRow>(bad).is_err());
    }
}
