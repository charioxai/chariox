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

/// The kernel's rule stands in here: `ask-1` offers a passkey choice, so only the person answers it.
fn listed(filter: &InboxCardFilter, now_ms: u64) -> Vec<InboxCardEntry> {
    listed_cards(inbox(), filter, now_ms)
}

fn listed_cards(
    cards: Vec<PersonInboxCard>,
    filter: &InboxCardFilter,
    now_ms: u64,
) -> Vec<InboxCardEntry> {
    let person_only = |interaction: &RuntimeInteraction| {
        (interaction.id() == "ask-1").then(|| "it needs the passkey".to_owned())
    };
    entries(cards, filter, now_ms, &person_only)
}

fn by_id<'a>(entries: &'a [InboxCardEntry], id: &str) -> &'a InboxCardEntry {
    entries
        .iter()
        .find(|entry| entry.card.card_id == id)
        .unwrap()
}

#[test]
fn the_battery_saving_question_offers_its_own_two_answers() {
    let question = notice(
        "device:battery_saving_question",
        "",
        json!({"kind": "chariox", "label": "Chariox"}),
        true,
        json!({"kind": "turn_on_battery_saving", "kernel_id": "k", "label": "Turn on", "dismiss_label": "Not now"}),
        false,
    );
    let entries = listed_cards(vec![question], &InboxCardFilter::default(), 1_000);
    let labels: Vec<_> = entries[0]
        .actions
        .iter()
        .map(|a| a.label.as_str())
        .collect();
    assert_eq!(labels, ["Turn on", "Not now"]);
    let InboxCardActionRun::Send { request, .. } = &entries[0].actions[0].run else {
        panic!("an agent of the person turns it on like the person");
    };
    assert_eq!(
        serde_json::to_value(request).unwrap(),
        json!({"Device": {"command": {"op": "power", "action": "set_battery_saving", "enabled": true}}})
    );
}

#[test]
fn lists_what_the_center_shows_with_its_sections_and_groups() {
    let entries = listed(&InboxCardFilter::default(), 1_000);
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
    assert_eq!(by_id(&entries, "ask-1").section, InboxSection::NeedsYou);
    assert_eq!(by_id(&entries, "sign-in").section, InboxSection::NeedsYou);
    assert_eq!(by_id(&entries, "missed-call").section, InboxSection::Apps);
    assert_eq!(
        by_id(&entries, "note-read").section,
        InboxSection::Information
    );
    assert_eq!(by_id(&entries, "ask-1").group.as_deref(), Some("Repo"));
    assert_eq!(
        by_id(&entries, "missed-call").group.as_deref(),
        Some("Phone")
    );
    assert_eq!(
        by_id(&entries, "access").group.as_deref(),
        Some("Machine access")
    );
    assert_eq!(by_id(&entries, "sign-in").group, None);
}

#[test]
fn rank_orders_needs_you_then_apps_then_high_priority_then_newest() {
    let mut high = notice(
        "old-high",
        "room-1",
        agent_origin(),
        false,
        json!(null),
        false,
    );
    let mut normal = notice(
        "new-normal",
        "room-1",
        agent_origin(),
        false,
        json!(null),
        false,
    );
    if let (PersonInboxCardBody::Notice(high), PersonInboxCardBody::Notice(normal)) =
        (&mut high.body, &mut normal.body)
    {
        high.priority = PersonInboxPriority::High;
        high.created_at_ms = 5;
        normal.created_at_ms = 9;
    }
    let mut entries = listed_cards(
        vec![normal, high, inbox().remove(5), inbox().remove(0)],
        &InboxCardFilter::default(),
        1_000,
    );
    entries.sort_by_key(|entry| entry.rank);
    assert_eq!(
        ids(&entries),
        ["ask-1", "missed-call", "old-high", "new-normal"]
    );
}

fn sent(action: &InboxCardAction) -> (serde_json::Value, bool) {
    match &action.run {
        InboxCardActionRun::Send {
            request,
            takes_reply,
        } => (serde_json::to_value(request).unwrap(), *takes_reply),
        InboxCardActionRun::PersonOnly { reason } => panic!("person only: {reason}"),
    }
}

#[test]
fn each_action_is_the_request_the_center_sends() {
    let entries = listed(&InboxCardFilter::default(), 1_000);
    let read = &by_id(&entries, "note-unread").actions;
    assert_eq!(
        read.iter()
            .map(|action| action.id.as_str())
            .collect::<Vec<_>>(),
        ["read", "dismiss"]
    );
    assert_eq!(
        sent(&read[0]).0,
        json!({"SetInboxCardState": {"card_ids": ["note-unread"], "change": {"read": {"read": true}}}})
    );
    assert_eq!(
        sent(&read[1]).0,
        json!({"SetInboxCardState": {"card_ids": ["note-unread"], "change": {"dismiss": {}}}})
    );
    let unread = &by_id(&entries, "note-read").actions;
    assert_eq!(unread[0].id, "unread");

    let open = listed_cards(
        vec![question(
            "ask-2",
            None,
            json!([{"id": "yes", "label": "Approve", "reply": "yes"}]),
        )],
        &InboxCardFilter::default(),
        1_000,
    );
    let (request, takes_reply) = sent(&open[0].actions[0]);
    assert_eq!(open[0].actions[0].label, "Approve");
    assert_eq!(
        request,
        json!({"RespondToInteraction": {"session_id": "room-1", "interaction_id": "ask-2", "choice_id": "yes"}})
    );
    assert!(!takes_reply);
}

/// Row 3229: such as the question about an App update, which belongs to no Room.
#[test]
fn a_decision_outside_any_room_is_answered_without_naming_a_room() {
    let mut card = question(
        "ask-4",
        None,
        json!([{"id": "approve", "label": "Update", "reply": "approve"}]),
    );
    card.session_id = String::new();
    let open = listed_cards(vec![card], &InboxCardFilter::default(), 1_000);
    let (request, takes_reply) = sent(&open[0].actions[0]);
    assert_eq!(
        request["AnswerUserDomainInteraction"]["interaction_id"],
        "ask-4"
    );
    assert_eq!(
        request["AnswerUserDomainInteraction"]["choice_id"],
        "approve"
    );
    assert!(!takes_reply);
}

#[test]
fn a_free_reply_without_a_label_is_called_reply() {
    let mut card = question(
        "ask-3",
        None,
        json!([{"id": "yes", "label": "Approve", "reply": "yes"}]),
    );
    if let PersonInboxCardBody::NeedsYou { interaction } = &mut card.body {
        *interaction = serde_json::from_value(json!({"id": "ask-3", "agent_id": "agent-1", "kind": "permission", "level": "info",
            "message": "Ship it?", "choices": [{"id": "yes", "label": "Approve", "reply": "yes"}], "custom_choice": {"id": "other", "label": ""},
            "requested_at_ms": 2, "surface": "card", "card_type": "provider_native_permission"}))
        .unwrap();
    }
    let entries = listed_cards(vec![card], &InboxCardFilter::default(), 1_000);
    let reply = &entries[0].actions[1];
    assert_eq!(
        (reply.id.as_str(), reply.label.as_str()),
        ("other", "Reply")
    );
    assert!(sent(reply).1, "it takes the typed answer");
}

#[test]
fn a_decision_only_the_person_answers_offers_no_request() {
    let entries = listed(&InboxCardFilter::default(), 1_000);
    for action in &by_id(&entries, "ask-1").actions {
        assert_eq!(
            action.run,
            InboxCardActionRun::PersonOnly {
                reason: "it needs the passkey".into()
            },
            "{}: even the choice without a passkey is the person's",
            action.label
        );
    }
}

#[test]
fn filters_by_origin_app_section_and_unread() {
    let list = |filter: InboxCardFilter| {
        ids(&listed(&filter, 1_000))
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
fn a_decision_without_choices_is_dismissed_but_never_cleared() {
    let entries = listed_cards(
        vec![question("ask-free", None, json!([]))],
        &InboxCardFilter::default(),
        1_000,
    );
    let actions = &entries[0].actions;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].id, "dismiss_decision");
    assert_eq!(
        sent(&actions[0]).0,
        json!({"SetInboxCardState": {"card_ids": ["ask-free"], "change": {"dismiss": {}}}})
    );
}

#[test]
fn snoozed_lists_only_what_the_center_hides_until_its_time() {
    let filter = InboxCardFilter {
        snoozed: true,
        ..Default::default()
    };
    assert_eq!(ids(&listed(&filter, 1_000)), ["ask-snoozed"]);
    assert!(ids(&listed(&filter, 9_000)).is_empty());
}

#[test]
fn named_cards_are_found_even_while_snoozed() {
    let filter = InboxCardFilter {
        card_ids: vec!["ask-snoozed".into(), "note-read".into()],
        ..Default::default()
    };
    assert_eq!(ids(&listed(&filter, 1_000)), ["ask-snoozed", "note-read"]);
    // Its snooze over, it is listed again.
    assert!(ids(&listed(&InboxCardFilter::default(), 9_000)).contains(&"ask-snoozed"));
}
