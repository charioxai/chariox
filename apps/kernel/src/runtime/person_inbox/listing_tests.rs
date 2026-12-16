use super::*;
use serde_json::json;

fn question(
    card_id: &str,
    snoozed_until_ms: Option<u64>,
    choices: serde_json::Value,
) -> PersonInboxCard {
    serde_json::from_value(json!({
        "card_id": card_id, "session_id": "room-1", "snoozed_until_ms": snoozed_until_ms,
        "origin": {"kind": "room_agent", "label": "Reviewer · Repo", "agent_id": "agent-1", "agent_name": "Reviewer", "room_title": "Repo"},
        "delivery": "banner_and_sound",
        "body": {"needs_you": {"interaction": {"id": card_id, "agent_id": "agent-1", "kind": "permission", "level": "info",
            "message": "Run the tests", "choices": choices, "requested_at_ms": 2, "surface": "card", "card_type": "provider_native_permission"}}}
    }))
    .unwrap()
}

fn notice(
    card_id: &str,
    session_id: &str,
    origin: serde_json::Value,
    kernel: bool,
    action: serde_json::Value,
    read: bool,
) -> PersonInboxCard {
    serde_json::from_value(json!({
        "card_id": card_id, "session_id": session_id, "snoozed_until_ms": null, "origin": origin, "delivery": "center_only",
        "body": {"notice": {"card_type": "notify_person_notice_origin_agent", "agent_id": "agent-1", "agent_name": null,
            "title": card_id, "body": "Full text", "link": null, "origin": if kernel { "kernel" } else { "agent" },
            "action": action, "priority": "normal", "created_at_ms": 5, "read": read, "folded": 0}}
    }))
    .unwrap()
}

fn agent_origin() -> serde_json::Value {
    json!({"kind": "room_agent", "label": "Reviewer · Repo", "agent_id": "agent-1", "room_title": "Repo"})
}

fn inbox() -> Vec<PersonInboxCard> {
    vec![
        question(
            "ask-1",
            None,
            json!([{"id": "yes", "label": "Approve", "reply": "yes"}, {"id": "no", "label": "Deny", "reply": "no", "requires_passkey": true}]),
        ),
        question(
            "ask-snoozed",
            Some(9_000),
            json!([{"id": "yes", "label": "Approve", "reply": "yes"}]),
        ),
        notice(
            "note-unread",
            "room-1",
            agent_origin(),
            false,
            json!(null),
            false,
        ),
        notice(
            "note-read",
            "room-1",
            agent_origin(),
            false,
            json!(null),
            true,
        ),
        notice(
            "sign-in",
            "",
            json!({"kind": "chariox", "label": "Chariox"}),
            true,
            json!({"kind": "provider_sign_in", "kernel_id": "k", "provider": "codex", "account_profile": "p", "label": "Sign in"}),
            false,
        ),
        notice(
            "missed-call",
            "",
            json!({"kind": "app", "label": "Phone", "app_id": "builtin:phone", "app_name": "Phone"}),
            true,
            json!(null),
            false,
        ),
        notice(
            "access",
            ACCESS_INTERACTION_SCOPE,
            json!({"kind": "chariox", "label": "Chariox"}),
            true,
            json!(null),
            true,
        ),
    ]
}

fn ids(entries: &[InboxCardEntry]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry.card.card_id.as_str())
        .collect()
}

#[test]
fn lists_what_the_center_shows_with_its_sections_and_groups() {
    let entries = entries(inbox(), &InboxCardFilter::default(), 1_000);
    assert_eq!(
        ids(&entries),
        [
            "ask-1",
            "note-unread",
            "note-read",
            "sign-in",
            "missed-call",
            "access"
        ]
    );
    let by_id = |id: &str| {
        entries
            .iter()
            .find(|entry| entry.card.card_id == id)
            .unwrap()
    };
    assert_eq!(by_id("ask-1").section, InboxSection::NeedsYou);
    assert_eq!(by_id("sign-in").section, InboxSection::NeedsYou);
    assert_eq!(by_id("missed-call").section, InboxSection::Apps);
    assert_eq!(by_id("note-read").section, InboxSection::Information);
    assert_eq!(by_id("ask-1").group.as_deref(), Some("Repo"));
    assert_eq!(by_id("missed-call").group.as_deref(), Some("Phone"));
    assert_eq!(by_id("access").group.as_deref(), Some("Machine access"));
    assert_eq!(by_id("sign-in").group, None);
}

#[test]
fn a_decision_offers_its_choices_and_a_notice_read_or_unread() {
    let entries = entries(inbox(), &InboxCardFilter::default(), 1_000);
    let by_id = |id: &str| {
        entries
            .iter()
            .find(|entry| entry.card.card_id == id)
            .unwrap()
            .actions
            .clone()
    };
    assert_eq!(
        by_id("ask-1"),
        [
            InboxCardAction::Answer {
                choice_id: "yes".into(),
                label: "Approve".into(),
                needs_passkey: false
            },
            InboxCardAction::Answer {
                choice_id: "no".into(),
                label: "Deny".into(),
                needs_passkey: true
            },
            InboxCardAction::Snooze,
        ]
    );
    assert_eq!(
        by_id("note-unread"),
        [
            InboxCardAction::Read,
            InboxCardAction::Dismiss,
            InboxCardAction::Snooze
        ]
    );
    assert_eq!(
        by_id("note-read"),
        [
            InboxCardAction::Unread,
            InboxCardAction::Dismiss,
            InboxCardAction::Snooze
        ]
    );
    let choiceless = entries_of(question("ask-free", None, json!([])));
    assert_eq!(
        choiceless[0].actions,
        [InboxCardAction::Dismiss, InboxCardAction::Snooze]
    );
}

fn entries_of(card: PersonInboxCard) -> Vec<InboxCardEntry> {
    entries(vec![card], &InboxCardFilter::default(), 1_000)
}

#[test]
fn filters_by_origin_app_section_and_unread() {
    let list = |filter: InboxCardFilter| {
        ids(&entries(inbox(), &filter, 1_000))
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        list(InboxCardFilter {
            origin: Some(PersonInboxCardOriginKind::App),
            ..Default::default()
        }),
        ["missed-call"]
    );
    assert_eq!(
        list(InboxCardFilter {
            app_id: Some("builtin:phone".into()),
            ..Default::default()
        }),
        ["missed-call"]
    );
    assert_eq!(
        list(InboxCardFilter {
            section: Some(InboxSection::NeedsYou),
            ..Default::default()
        }),
        ["ask-1", "sign-in"]
    );
    assert_eq!(
        list(InboxCardFilter {
            unread: true,
            ..Default::default()
        }),
        ["ask-1", "note-unread", "sign-in", "missed-call"]
    );
}

#[test]
fn one_card_is_found_even_while_snoozed() {
    let filter = InboxCardFilter {
        card_id: Some("ask-snoozed".into()),
        ..Default::default()
    };
    assert_eq!(ids(&entries(inbox(), &filter, 1_000)), ["ask-snoozed"]);
    // Its snooze over, it is listed again.
    assert!(ids(&entries(inbox(), &InboxCardFilter::default(), 9_000)).contains(&"ask-snoozed"));
}
