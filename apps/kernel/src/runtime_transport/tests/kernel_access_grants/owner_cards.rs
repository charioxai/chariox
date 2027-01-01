// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An external agent's access grant answers the person's cards for them, through a real kernel
//! and a real grant holder process, while secret entry, passkeys and payments stay the person's.
use super::waiter::file_text;
use super::*;

fn answer(holder: &mut Client, id: &str, choice: &str) -> Value {
    holder.request(serde_json::json!({"RespondToInteraction":{
        "session_id":SESSION, "interaction_id":id, "choice_id":choice
    }}))
}

/// What `chariox interaction answer` sends for a listed card: the Room's answer, or the answer
/// to a card outside any Room.
fn settle(holder: &mut Client, card: &Value, choice: &str) -> Value {
    let id = &card["interaction_id"];
    holder.request(match card["session_id"].as_str() {
        Some(session) => serde_json::json!({"RespondToInteraction":{
            "session_id":session, "interaction_id":id, "choice_id":choice
        }}),
        None => serde_json::json!({"AnswerUserDomainInteraction":{
            "interaction_id":id, "choice_id":choice
        }}),
    })
}

#[tokio::test]
async fn a_grant_holder_answers_the_persons_cards_but_not_secrets_passkeys_or_payments() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    kernel.control("owner-cards").await;

    // Row 770 keeps a parent's decisions out of the owner's list until handed up.
    let before = holder.request(serde_json::json!({"ListOwnerInteractions":{}}));
    let visible = before["response"]["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap();
    assert!(visible
        .iter()
        .any(|card| card["interaction_id"] == "app-install-card"));
    assert!(!visible
        .iter()
        .any(|card| card["interaction_id"] == "sub-agent-question"));
    // A sub-agent's request to acquire a machine is a payment: no parent holds it (row 2823).
    assert!(visible
        .iter()
        .any(|card| card["interaction_id"] == "machine-acquisition-card"));
    kernel.control("hand-cards-to-owner").await;
    let listed = holder.request(serde_json::json!({"ListOwnerInteractions":{}}));
    let cards = listed["response"]["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"))
        .clone();
    let person_only = |id: &str| {
        cards
            .iter()
            .find(|card| card["interaction_id"] == id)
            .unwrap_or_else(|| panic!("{id} not listed: {listed}"))["person_only"]
            .clone()
    };
    // Every card listed as answerable is one the grant holder settles: in a Room, from a sub-agent
    // two levels down, an install, and an App's host offer outside any Room.
    let answerable = [
        ("capability-request-card", "allow"),
        ("agent-deadline-ended-access-sub-agent-1000", "dismiss"),
        ("app-install-card", "approve"),
        ("sub-agent-question", "green"),
        ("app_host_detached", "decline"),
    ];
    let listed_answerable = cards
        .iter()
        .filter(|card| card["person_only"].is_null())
        .map(|card| card["interaction_id"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        listed_answerable,
        answerable.iter().map(|(id, _)| *id).collect(),
        "{listed}"
    );
    let detached = cards
        .iter()
        .find(|card| card["interaction_id"] == "app_host_detached")
        .unwrap();
    assert!(detached.get("session_id").is_none(), "{detached}");
    for (id, reason) in [
        ("vault-card-payment", "it approves a payment"),
        ("machine-acquisition-card", "it approves a payment"),
        ("secret-card", "it asks for a secret"),
        ("critical-test", "it needs the passkey"),
    ] {
        assert_eq!(person_only(id), reason, "{listed}");
    }

    let attachment = holder.attach();
    for (id, choice) in answerable {
        let card = cards
            .iter()
            .find(|card| card["interaction_id"] == id)
            .unwrap();
        let result = settle(&mut holder, card, choice);
        assert!(result["error"].is_null(), "{id}: {result}");
        assert_eq!(
            serde_json::from_str::<Value>(
                &file_text(kernel.root.join(format!("answered-{id}"))).await
            )
            .unwrap(),
            choice
        );
    }
    // Every client of the Room is told who answered for the person.
    let notices = holder.request(serde_json::json!({"PollRuntimeNotices":{
        "session_id":SESSION, "attachment_id":attachment
    }}));
    assert!(
        notices
            .to_string()
            .contains("answered \\\"Chariox resource access\\\" on the owner's behalf: Allow."),
        "{notices}"
    );

    // Payments, secrets and passkeys stay open for the person, for every choice.
    for id in [
        "vault-card-payment",
        "machine-acquisition-card",
        "secret-card",
        "critical-test",
    ] {
        let refused = answer(&mut holder, id, "deny");
        assert_eq!(
            refused["error"]["code"], "kernel_access_human_only",
            "{id}: {refused}"
        );
        // The refusal says the person keeps the card and where to read why, not the generic text.
        assert_eq!(
            refused["error"]["message"],
            crate::runtime::kernel_access::Refusal::PersonCard.message(),
            "{id}: {refused}"
        );
    }
    let open = holder.request(serde_json::json!({"ListOwnerInteractions":{}}));
    let open = open["response"]["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["interaction_id"].as_str().unwrap().to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        open,
        [
            "critical-test",
            "machine-acquisition-card",
            "secret-card",
            "vault-card-payment"
        ]
        .map(str::to_owned)
        .into()
    );
}

// Row 754 (D189/D190b): a time limit is the parent agent's setting, so an ended limit raises no
// card for the person. The owner's external agent extends or clears the reached limit itself,
// where no parent can: the kernel_access_human_only refusal must not apply to it.
#[tokio::test]
async fn an_ended_time_limit_raises_no_person_card_and_the_holder_extends_or_clears_it() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    kernel.control("deadline-reached").await;

    // The holder sees the expired limit in the agent pane. Only the bootstrap
    // prompt requires the person, even while the deadline is outstanding.
    let listed = holder.request(serde_json::json!({"ListOwnerInteractions":{}}));
    let cards = listed["response"]["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(cards.len(), 2, "{listed}");
    let person_cards = cards
        .iter()
        .filter(|card| !card["person_only"].is_null())
        .map(|card| card["interaction_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(person_cards, ["critical-test"], "{listed}");
    let deadline = cards
        .iter()
        .find(|card| {
            card["interaction_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("agent-deadline-ended-access-vault-agent-"))
        })
        .unwrap_or_else(|| panic!("missing agent deadline status: {listed}"));
    assert_eq!(deadline["session_id"], SESSION);
    assert!(deadline["person_only"].is_null());
    assert!(deadline["choices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|choice| choice["id"] == "extend_limit"));

    // The holder extends the reached limit for the owner: no kernel_access_human_only.
    let extended = holder.request(serde_json::json!({"SetAgentDeadline":{
        "session_id":SESSION,
        "agent_id":"access-vault-agent",
        "deadline_ms": crate::session::unix_epoch_ms() + 3_600_000
    }}));
    assert!(extended["error"].is_null(), "{extended}");
    assert_eq!(
        extended["response"]["AgentDeadline"]["deadline"]["state"], "armed",
        "{extended}"
    );

    let after = holder.request(serde_json::json!({"ListOwnerInteractions":{}}));
    let remaining = after["response"]["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap();
    assert_eq!(remaining.len(), 1, "{after}");
    assert_eq!(remaining[0]["interaction_id"], "critical-test");

    // Letting the agent stay stopped is the same edit with no new limit.
    let cleared = holder.request(serde_json::json!({"SetAgentDeadline":{
        "session_id":SESSION,
        "agent_id":"access-vault-agent",
        "deadline_ms": null
    }}));
    assert!(cleared["error"].is_null(), "{cleared}");
    assert!(
        cleared["response"]["AgentDeadline"]["deadline"].is_null(),
        "{cleared}"
    );
}

// Row 931: a provider-stall decision is marked critical for severity, not because it is a
// payment or a secret, and it shows in the agent's pane instead of as a card. An agent acting for
// the owner still finds it in the owner's list and answers it there (Resume / Cancel / Start
// fresh), the way `chariox interaction list` and `chariox interaction answer` do, while real
// critical/passkey cards remain refused.
#[tokio::test]
async fn a_grant_holder_finds_and_answers_a_provider_stall_decision_but_not_critical_cards() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    kernel.control("provider-stall").await;

    let listed = holder.request(serde_json::json!({"ListOwnerInteractions":{}}));
    let cards = listed["response"]["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap_or_else(|| panic!("{listed}"));
    let stall = cards
        .iter()
        .find(|card| card["interaction_id"] == "provider-stall-row931")
        .unwrap_or_else(|| {
            panic!("the owner's list must name the stalled turn's decision: {listed}")
        });
    assert!(stall["person_only"].is_null(), "{stall}");
    assert_eq!(stall["title"], "Agent stalled", "{stall}");
    assert_eq!(
        stall["choices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|choice| choice["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["resume", "cancel", "start_fresh"],
        "{stall}"
    );

    // What `chariox interaction answer` sends for the listed decision, over the access socket.
    let resolved = settle(&mut holder, stall, "cancel");
    assert!(resolved["error"].is_null(), "{resolved}");
    assert_eq!(
        serde_json::from_str::<Value>(
            &file_text(kernel.root.join("answered-provider-stall-row931")).await
        )
        .unwrap(),
        "cancel"
    );

    // Negative control: a real critical passkey card stays strictly kernel_access_human_only.
    let refused = answer(&mut holder, "critical-test", "deny");
    assert_eq!(
        refused["error"]["code"], "kernel_access_human_only",
        "{refused}"
    );
}

// Row 931: an agent that follows the Room hears of a stalled turn's decision as it hears of a
// card, with the question it can answer.
#[tokio::test]
async fn a_followed_room_tells_its_holder_of_a_provider_stall_decision() {
    let mut kernel = Kernel::start().await;
    let mut holder = Client::start(&kernel.root);
    grant(&mut kernel, &mut holder).await;
    kernel.control("provider-stall").await;
    let subscribed = holder.request(serde_json::json!({"SubscribeEvents":{"targets":[{"kernel":"local","session_id":SESSION}]}}));
    assert!(subscribed["error"].is_null(), "{subscribed}");
    let waited = holder.request(serde_json::json!({"WaitEvents":{"since":0,"timeout_ms":5000}}));
    let events = waited["response"]["EventsListed"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("{waited}"));
    let told = events
        .iter()
        .find(|event| event["refs"]["interaction_id"] == "provider-stall-row931")
        .unwrap_or_else(|| {
            panic!("the follower must hear of the stalled turn's decision: {waited}")
        });
    assert_eq!(
        told["value"]["question"]["choices"]
            .as_array()
            .unwrap_or_else(|| panic!("the decision is answerable: {told}"))
            .iter()
            .map(|choice| choice["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["resume", "cancel", "start_fresh"],
        "{told}"
    );
}
