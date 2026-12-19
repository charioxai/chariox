//! Row 1182: a remote assistant's approval or person_confirmed App call waits on the person's
//! own kernel-wide card on this machine: the Room's card, with no agent and in no Room, in the
//! person's Inbox. Only the person's answer from a terminal settles it.
use super::*;
use crate::local::KernelConnectionClass;
use crate::runtime::client_app_view_confirm::REMOTE_ASSISTANT_OPERATION;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::runtime::state::room_cards::AgentInteractionAnswer;
use crate::runtime::state::tool_dispatch::app::view_agent::remote_assistant::{
    person_card, PersonStep,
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
        input: String::new(),
        preview: preview.then(|| {
            vec![crate::local::AppConfirmationPreviewRow {
                label: "Theme".into(),
                value: "dark".into(),
            }]
        }),
    }
}

fn owner(rig: &Rig) -> String {
    rig.runtime
        .owned
        .config_projection
        .local_owner_user_id()
        .to_owned()
}

fn card(step: PersonStep, name: &str, effect: UiActionEffect) -> RuntimeInteraction {
    person_card(
        step,
        &action(name, effect),
        &json!({"update": {"theme": "dark"}}),
        frame(true),
        "laptop",
    )
    .unwrap()
}

/// The person's one open kernel-wide card, as their Inbox reads it.
async fn in_the_inbox(rig: &Rig, owner: &str) -> RuntimeInteraction {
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

async fn person_answers(rig: &Rig, owner: &str, id: &str, choice: &str) {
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
    let asked = card(
        PersonStep::Confirmation,
        "mail_preferences",
        UiActionEffect::PersonConfirmed,
    );
    let ask = rig.runtime.wait_for_the_person(
        &owner,
        NO_VIEW,
        PersonStep::Confirmation,
        "mail_preferences",
        asked,
        &input,
    );
    let (outcome, ()) = tokio::join!(ask, async {
        let card = in_the_inbox(&rig, &owner).await;
        assert!(card.id().starts_with("app-confirm-"), "{}", card.id());
        assert_eq!(card.agent_id(), None);
        assert_eq!(card.card_type(), "app_view_confirmation");
        assert_eq!(card.kind(), crate::session::RuntimeInteractionKind::Choice);
        assert_eq!(card.title(), Some("Confirm mail_preferences"));
        assert!(
            card.message()
                .starts_with("Your assistant on laptop asks to run mail_preferences in Mail"),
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
    outcome.unwrap();
    assert!(rig
        .runtime
        .open_kernel_wide_inbox_interactions(&owner)
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_or_unanswered_confirmation_runs_nothing() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({"update": {"theme": "dark"}});
    for (cancel, code) in [
        (true, "confirmation_declined"),
        (false, "confirmation_expired"),
    ] {
        let asked = card(
            PersonStep::Confirmation,
            "mail_preferences",
            UiActionEffect::PersonConfirmed,
        );
        let ask = rig.runtime.wait_for_the_person(
            &owner,
            NO_VIEW,
            PersonStep::Confirmation,
            "mail_preferences",
            asked,
            &input,
        );
        let (outcome, ()) = tokio::join!(ask, async {
            let card = in_the_inbox(&rig, &owner).await;
            if cancel {
                person_answers(&rig, &owner, card.id(), "cancel").await;
            } else {
                rig.runtime
                    .timeout_runtime_interaction(ACCESS_INTERACTION_SCOPE, card.id())
                    .await
                    .unwrap();
            }
        });
        let error = outcome.unwrap_err();
        assert_eq!(error.code, code);
        assert!(error.message.contains("Nothing ran"), "{}", error.message);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_assistants_approval_is_the_persons_allow_once_or_deny() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({"sender": "news@example.com"});
    for (choice, outcome_code) in [("allow_once", None), ("deny", Some("approval_denied"))] {
        let asked = card(
            PersonStep::Approval,
            "mail_unsubscribe",
            UiActionEffect::Approval,
        );
        let ask = rig.runtime.wait_for_the_person(
            &owner,
            NO_VIEW,
            PersonStep::Approval,
            "mail_unsubscribe",
            asked,
            &input,
        );
        let (outcome, ()) = tokio::join!(ask, async {
            let card = in_the_inbox(&rig, &owner).await;
            assert!(card.id().starts_with("app-view-action-"), "{}", card.id());
            assert_eq!(card.agent_id(), None);
            assert_eq!(card.card_type(), "provider_native_permission");
            assert_eq!(
                card.kind(),
                crate::session::RuntimeInteractionKind::Permission
            );
            assert!(card.app_confirmation().is_none());
            let choices = card.choices().iter().map(|c| c.id()).collect::<Vec<_>>();
            assert_eq!(choices, ["allow_once", "deny"]);
            // The words are the card's registered copy (docs/runtime-card-types.json).
            assert_eq!(card.title(), Some("Approve mail_unsubscribe in Mail?"));
            let labels = card.choices().iter().map(|c| c.label()).collect::<Vec<_>>();
            assert_eq!(labels, ["Allow once", "Deny"]);
            assert!(
                card.message().contains("Why it needs approval: "),
                "{}",
                card.message()
            );
            no_agent_answers(&rig, &owner, &card, "allow_once");
            person_answers(&rig, &owner, card.id(), choice).await;
        });
        assert_eq!(
            outcome.err().map(|error| error.code),
            outcome_code.map(String::from)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abandoned_call_withdraws_its_card() {
    let rig = rig();
    let owner = owner(&rig);
    let input = json!({"update": {"theme": "dark"}});
    let asked = card(
        PersonStep::Confirmation,
        "mail_preferences",
        UiActionEffect::PersonConfirmed,
    );
    let ask = rig.runtime.wait_for_the_person(
        &owner,
        NO_VIEW,
        PersonStep::Confirmation,
        "mail_preferences",
        asked,
        &input,
    );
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

#[test]
fn a_confirmation_without_the_apps_preview_never_becomes_a_card() {
    let refused = person_card(
        PersonStep::Confirmation,
        &action("mail_preferences", UiActionEffect::PersonConfirmed),
        &json!({}),
        frame(false),
        "laptop",
    )
    .unwrap_err();
    assert_eq!(refused.code, "confirmation_unavailable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_kernel_wide_board_takes_only_an_agentless_app_card_of_the_person() {
    let rig = rig();
    let owner = owner(&rig);
    let good = card(
        PersonStep::Confirmation,
        "mail_preferences",
        UiActionEffect::PersonConfirmed,
    );
    let with_agent = good.clone().with_agent_id(rig.agent.id());
    let without_preview = {
        let mut bare = frame(true);
        bare.preview = None;
        RuntimeInteraction::for_kernel_operation(
            "app-confirm-bare",
            format!("{REMOTE_ASSISTANT_OPERATION}app-confirm-bare"),
            "Confirm mail_preferences",
            "x",
            vec![],
        )
        .into_choice()
        .with_app_confirmation(bare)
    };
    for (bad, owner) in [
        (with_agent, owner.as_str()),
        (without_preview, owner.as_str()),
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
    let asked = card(
        PersonStep::Confirmation,
        "mail_preferences",
        UiActionEffect::PersonConfirmed,
    );
    let ask = rig.runtime.wait_for_the_person(
        &owner,
        &view.view_id,
        PersonStep::Confirmation,
        "mail_preferences",
        asked,
        &input,
    );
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
    outcome.unwrap();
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
    let asked = person_card(
        PersonStep::Confirmation,
        &action("mail_send", UiActionEffect::PersonConfirmed),
        &input,
        frame,
        "laptop",
    )
    .unwrap();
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
                "cancel",
                "Cancel",
                Some(crate::session::RuntimeInteractionChoiceStyle::Secondary)
            ),
        ]
    );
    assert!(asked
        .app_confirmation()
        .and_then(|c| c.preview.as_ref())
        .is_some_and(|rows| rows.len() == 3));

    let ask = rig.runtime.wait_for_the_person(
        &owner,
        NO_VIEW,
        PersonStep::Confirmation,
        "mail_send",
        asked,
        &input,
    );
    let (outcome, ()) = tokio::join!(ask, async {
        let card = in_the_inbox(&rig, &owner).await;
        no_agent_answers(&rig, &owner, &card, "confirm");
        person_answers(&rig, &owner, card.id(), "confirm").await;
    });
    outcome.expect("owner clicking Send on remote assistant mail_send card approves it");
}
