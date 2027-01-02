//! Row 1182: a remote assistant's App call that asks waits on the person's
//! own kernel-wide card on this machine: the Room's card, with no agent and in no Room, in the
//! person's Inbox. Only the person's answer from a terminal settles it.
use super::*;
use crate::local::KernelConnectionClass;
use crate::runtime::client_app_view_confirm::{Asker, REMOTE_ASSISTANT_OPERATION};
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::runtime::state::room_cards::AgentInteractionAnswer;
use crate::runtime::state::tool_dispatch::app::view_agent::remote_assistant::{
    person_card, RemoteCall,
};

/// A view id no open view has: the lease renewal finds nothing to keep.
const NO_VIEW: &str = "user-app-none";

fn frame(preview: bool) -> crate::local::AppConfirmationFrame {
    crate::local::AppConfirmationFrame {
        installation_id: APP.into(),
        app_id: "com.chariox.mail".into(),
        app_name: "Mail".into(),
        publisher_id: "com.chariox".into(),
        publisher_name: "Chariox".into(),
        action_name: "mail_preferences".into(),
        group_name: "Set up accounts".into(),
        labels: [chariox_app_package::v2::ActionLabel::Security].into(),
        input: String::new(),
        preview: preview.then(|| {
            vec![crate::local::AppConfirmationPreviewRow {
                label: "Theme".into(),
                value: "dark".into(),
            }]
        }),
    }
}

pub(super) fn owner(rig: &Rig) -> String {
    rig.runtime
        .owned
        .config_projection
        .local_owner_user_id()
        .to_owned()
}

fn card() -> RuntimeInteraction {
    person_card(
        &json!({"update": {"theme": "dark"}}),
        frame(true),
        Asker::AssistantOn("laptop"),
    )
}

fn call<'a>(owner: &'a str, view_id: &'a str) -> RemoteCall<'a> {
    RemoteCall {
        owner,
        view_id,
        actor: "assistant@laptop",
        actor_label: "Assistant on laptop",
        asker: Asker::AssistantOn("laptop"),
        not_the_owners: None,
    }
}

/// The person's one open kernel-wide card, as their Inbox reads it.
pub(super) async fn in_the_inbox(rig: &Rig, owner: &str) -> RuntimeInteraction {
    for _ in 0..400 {
        if let Some((scope, _, card)) = rig
            .runtime
            .open_kernel_wide_inbox_interactions(owner)
            .into_iter()
            .next()
        {
            assert_eq!(scope, ACCESS_INTERACTION_SCOPE);
            return card;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the person's Inbox shows no card");
}

pub(super) async fn person_answers(rig: &Rig, owner: &str, id: &str, choice: &str) {
    rig.runtime
        .answer_terminal_runtime_interaction(
            ACCESS_INTERACTION_SCOPE,
            id,
            choice,
            None,
            Some(owner),
            None,
            None,
            Some(KernelConnectionClass::Terminal),
        )
        .await
        .unwrap();
}

fn no_agent_answers(rig: &Rig, owner: &str, card: &RuntimeInteraction, choice: &str) {
    for answer in [
        AgentInteractionAnswer::Holder(rig.agent.id()),
        AgentInteractionAnswer::Owner(rig.agent.id()),
    ] {
        let refused = rig.runtime.owned.resolve_runtime_interaction_routed(
            ACCESS_INTERACTION_SCOPE,
            card.id(),
            choice,
            None,
            Some(owner),
            false,
            None,
            false,
            false,
            None,
            Some(answer),
        );
        assert!(refused.is_err(), "an agent answered the person's card");
    }
    let pending = rig.runtime.owned.pending_interactions.write();
    let entry = pending.get(card.id()).unwrap();
    assert!(
        entry.person_only(card).is_some(),
        "an external agent may not answer it either"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_assistants_confirmation_waits_on_the_persons_card_in_their_inbox() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({"update": {"theme": "dark"}});
    let asked = card();
    let ask = rig
        .runtime
        .wait_for_the_person(call(&owner, NO_VIEW), asked, &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = in_the_inbox(&rig, &owner).await;
        assert!(card.id().starts_with("app-confirm-"), "{}", card.id());
        assert_eq!(card.agent_id(), None);
        assert_eq!(card.card_type(), "app_view_confirmation");
        assert_eq!(card.kind(), crate::session::RuntimeInteractionKind::Choice);
        assert_eq!(card.title(), Some("Mail: Set up accounts?"));
        assert!(
            card.message()
                .starts_with("Your assistant on laptop asks for this on this machine."),
            "{}",
            card.message()
        );
        let shown = card.app_confirmation().unwrap();
        assert_eq!(shown.preview.as_ref().unwrap()[0].value, "dark");
        assert!(shown.input.contains("dark"), "{}", shown.input);
        // In no Room: the agent's Room shows nothing.
        let room = rig
            .runtime
            .owned
            .session_store
            .get_session(&rig.session)
            .unwrap();
        assert!(room.active_interactions().is_empty());
        no_agent_answers(&rig, &owner, &card, "confirm");
        person_answers(&rig, &owner, card.id(), "confirm").await;
    });
    assert_eq!(outcome.unwrap().as_deref(), Some("confirm"));
    assert!(rig
        .runtime
        .open_kernel_wide_inbox_interactions(&owner)
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wait_ends_with_the_persons_choice_or_with_none() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({"update": {"theme": "dark"}});
    for choice in [Some("cancel"), Some("always"), None] {
        let ask = rig
            .runtime
            .wait_for_the_person(call(&owner, NO_VIEW), card(), &input);
        let (outcome, ()) = tokio::join!(ask, async {
            let card = in_the_inbox(&rig, &owner).await;
            match choice {
                Some(choice) => person_answers(&rig, &owner, card.id(), choice).await,
                None => {
                    rig.runtime
                        .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, card.id())
                        .await
                        .unwrap();
                }
            }
        });
        assert_eq!(outcome.unwrap().as_deref(), choice);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abandoned_call_withdraws_its_card() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({"update": {"theme": "dark"}});
    let asked = card();
    let ask = rig
        .runtime
        .wait_for_the_person(call(&owner, NO_VIEW), asked, &input);
    tokio::select! {
        _ = ask => panic!("nobody answered"),
        _ = in_the_inbox(&rig, &owner) => {}
    }
    for _ in 0..400 {
        if rig
            .runtime
            .open_kernel_wide_inbox_interactions(&owner)
            .is_empty()
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the abandoned call's card stayed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_kernel_wide_board_takes_only_an_agentless_app_card_of_the_person() {
    let rig = rig();
    let owner = owner(&rig);
    let good = card();
    let with_agent = good.clone().with_agent_id(rig.agent.id());
    let without_frame = {
        RuntimeInteraction::for_kernel_operation(
            "app-confirm-bare",
            format!("{REMOTE_ASSISTANT_OPERATION}app-confirm-bare"),
            "Confirm mail_preferences",
            "x",
            vec![],
        )
        .into_choice()
    };
    for (bad, owner) in [
        (with_agent, owner.as_str()),
        (without_frame, owner.as_str()),
        (good, "mallory"),
    ] {
        let refused = rig
            .runtime
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("app_view_confirmation"),
                ACCESS_INTERACTION_SCOPE,
                owner,
                bad,
            )
            .await;
        assert!(refused.is_err(), "{owner}");
    }
}

/// Live finding on the exact head: the person's view (a 60 s client lease) closed while a
/// remote assistant's call waited on the card, so the person's Confirm met "unknown_view".
/// While the call waits, it keeps the view it uses leased.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_view_stays_open_while_the_person_decides() {
    let rig = rig();
    let owner = owner(&rig);
    // On a machine the person's view and the person's card have one owner.
    let mut binding = rig.context(declared()).binding;
    binding.owner = owner.clone();
    let views = rig.runtime.app_control().user_views();
    let view = views.open(&owner, binding, "mail").unwrap();
    // A lease that would lapse in ten seconds.
    let started = tokio::time::Instant::now() - std::time::Duration::from_secs(50);
    assert!(views.lease(&owner, &view.view_id, started));
    let lapses = views.lease_deadline(&view.view_id).unwrap();
    let input = json!({"update": {"theme": "dark"}});
    let asked = card();
    let ask = rig
        .runtime
        .wait_for_the_person(call(&owner, &view.view_id), asked, &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = in_the_inbox(&rig, &owner).await;
        let mut renewed = false;
        for _ in 0..80 {
            renewed = views.lease_deadline(&view.view_id).unwrap()
                > lapses + std::time::Duration::from_secs(30);
            if renewed {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(renewed, "the waiting call renewed the view's lease");
        person_answers(&rig, &owner, card.id(), "confirm").await;
    });
    assert_eq!(outcome.unwrap().as_deref(), Some("confirm"));
    assert!(views.get(&owner, &view.view_id).is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row1384_remote_assistant_mail_send_uses_plain_send_cancel_card_without_raw_json() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({
        "accountId": "acc-1",
        "identityId": "ident-1",
        "from": "alice@example.com",
        "to": ["bob@example.com"],
        "cc": [],
        "bcc": [],
        "subject": "Lunch tomorrow",
        "hideUserAgent": true,
        "hideTimezone": false,
        "textBody": "Want to grab lunch at 1pm?",
        "parts": [],
        "messageDigest": "sha256-deadbeef"
    });
    let mut frame = frame(false);
    frame.action_name = "mail_send".into();
    frame.group_name = "Send mail".into();
    frame.labels = [chariox_app_package::v2::ActionLabel::ReachesPeople].into();
    frame.preview = Some(vec![
        crate::local::AppConfirmationPreviewRow {
            label: "To".into(),
            value: "bob@example.com".into(),
        },
        crate::local::AppConfirmationPreviewRow {
            label: "Subject".into(),
            value: "Lunch tomorrow".into(),
        },
        crate::local::AppConfirmationPreviewRow {
            label: "Text".into(),
            value: "Want to grab lunch at 1pm?".into(),
        },
    ]);
    let asked = person_card(&input, frame, Asker::AssistantOn("laptop"));
    assert_eq!(asked.title(), Some("Send email to bob@example.com?"));
    assert!(
        !asked.message().contains("identityId")
            && !asked.message().contains("messageDigest")
            && !asked.message().contains("hideUserAgent")
            && !asked.message().contains("Confirm mail_send"),
        "remote assistant mail_send card must show plain email summary without raw JSON: {}",
        asked.message()
    );
    assert!(asked.message().contains("To: bob@example.com"));
    assert!(asked.message().contains("Subject: Lunch tomorrow"));
    assert!(asked.message().contains("Text: Want to grab lunch at 1pm?"));
    let labels = asked
        .choices()
        .iter()
        .map(|choice| (choice.id(), choice.label(), choice.style()))
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        vec![
            (
                "confirm",
                "Send",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary)
            ),
            (
                "always",
                "Always for this agent",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary)
            ),
            (
                "cancel",
                "No",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary)
            ),
        ]
    );
    assert!(asked
        .app_confirmation()
        .and_then(|c| c.preview.as_ref())
        .is_some_and(|rows| rows.len() == 3));

    let ask = rig
        .runtime
        .wait_for_the_person(call(&owner, NO_VIEW), asked, &input);
    let (outcome, ()) = tokio::join!(ask, async {
        let card = in_the_inbox(&rig, &owner).await;
        no_agent_answers(&rig, &owner, &card, "confirm");
        person_answers(&rig, &owner, card.id(), "confirm").await;
    });
    assert_eq!(
        outcome.unwrap().as_deref(),
        Some("confirm"),
        "Send on the card lets the mail go"
    );
}
