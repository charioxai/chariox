// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The one rule that says whether the owner stands behind a request.
use super::tests::{fixture, Fixture};
use crate::local::test_support::outside_agent_there;
use crate::local::{KernelConnectionClass, LocalDaemonRequest};
use crate::runtime::command::{ForwardedAgent, KernelCommand};
use crate::runtime::state::owner_consent::OwnerConsent;

/// The owner's agent gets a turn with the owner's words.
pub(super) async fn the_owner_writes(f: &Fixture) {
    let mut app = f.app.lock().await;
    let turn = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        &f.request.attachment_id,
        f.request.target_agent_id.as_deref().expect("fixture agent"),
        "do it",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(&f.request.session_id, turn, false)
        .unwrap();
}

/// A guest writes into the turn the agent works on.
pub(super) fn a_guest_writes(f: &Fixture) {
    f.state
        .note_someone_writes(
            &f.request.session_id,
            f.request.target_agent_id.as_deref().expect("fixture agent"),
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("the agent has a turn to write into");
}

fn from(class: Option<KernelConnectionClass>, caller_id: &str) -> KernelCommand {
    let request = LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest);
    let mut command = KernelCommand::from_local_request("consent", None, None, &request);
    command.caller.connection_class = class;
    command.caller.caller_id = caller_id.into();
    command
}

#[tokio::test]
async fn the_rule_tells_the_owner_and_their_agents_from_everyone_else() {
    use KernelConnectionClass::{ExternalAgent, Host, KernelAgent, Terminal, Unauthenticated};
    let f = fixture();
    let asks = |command: &KernelCommand| f.state.owner_consent(command);
    let reach = format!("reach:{}", f.run.id());

    // Nobody wrote: the agent works on a timer, a schedule or an event.
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentAutonomous
    );
    the_owner_writes(&f).await;
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentInTurn
    );
    a_guest_writes(&f);
    assert_eq!(asks(&from(Some(KernelAgent), &reach)), OwnerConsent::Guest);

    // What a guest writes to an agent changes nothing for the owner and the owner's machine.
    assert_eq!(
        asks(&from(Some(Terminal), "local-terminal:1")),
        OwnerConsent::OwnerDirect
    );
    for class in [Some(Host), None] {
        assert_eq!(asks(&from(class, "kernel")), OwnerConsent::OwnersMachine);
    }
    let accepted = f.state.insert_access_grant_for_test(&f.request.session_id);
    assert_eq!(
        asks(&from(Some(ExternalAgent), &accepted)),
        OwnerConsent::AcceptedOutsideAgent
    );

    let mut guest = from(Some(Terminal), "guest-terminal");
    guest.caller.user_id = Some("guest".into());
    assert_eq!(asks(&guest), OwnerConsent::Guest);

    // A run that has ended, an ended grant and a caller without an identity.
    for (class, id) in [
        (KernelAgent, "reach:ended-run"),
        (ExternalAgent, "ended-grant"),
        (Unauthenticated, "nobody"),
    ] {
        assert_eq!(
            asks(&from(Some(class), id)),
            OwnerConsent::Unverified,
            "{id}"
        );
    }

    // Its agent may work for the owner again; that says nothing about the run that has ended.
    let mut ended = from(Some(KernelAgent), "reach:ended-run");
    ended.caller.metaagent_id = f.request.target_agent_id.clone();
    assert_eq!(asks(&ended), OwnerConsent::Unverified);

    assert_eq!(
        f.state
            .require_owners_consent(&from(Some(KernelAgent), "reach:ended-run"))
            .unwrap_err(),
        "The agent that asked for this has stopped. Ask for it again in its Room."
    );

    // An agent on another machine: only that machine knows who wrote.
    let forwarded = |person_asked| {
        let mut command = from(Some(Terminal), "gateway");
        command.forwarded_for_agent = Some(ForwardedAgent::InChariox {
            kernel: "laptop".into(),
            grant_id: "reach:run-1".into(),
            person_asked,
            owners_consent: None,
        });
        command
    };
    assert_eq!(asks(&forwarded(true)), OwnerConsent::OwnerAgentInTurn);
    assert_eq!(asks(&forwarded(false)), OwnerConsent::Unverified);
    let mut assistant_of_an_unknown_version = forwarded(false);
    assistant_of_an_unknown_version.forwarded_assistant_origin = Some("Assistant".into());
    assert_eq!(
        asks(&assistant_of_an_unknown_version),
        OwnerConsent::Unverified
    );
    let mut outside = from(Some(Terminal), "gateway");
    outside.forwarded_for_agent = Some(ForwardedAgent::of(&outside_agent_there(None)));
    assert_eq!(asks(&outside), OwnerConsent::Unverified);

    // From v0.1.4 on the other machine says it itself, also for a timer and for an agent the owner
    // accepted there.
    for (owners_consent, in_chariox, outside_chariox) in [
        (
            true,
            OwnerConsent::OwnerAgentAutonomous,
            OwnerConsent::AcceptedOutsideAgent,
        ),
        (false, OwnerConsent::Guest, OwnerConsent::Guest),
    ] {
        let mut command = from(Some(Terminal), "gateway");
        command.forwarded_for_agent = Some(ForwardedAgent::InChariox {
            kernel: "laptop".into(),
            grant_id: "reach:run-1".into(),
            person_asked: false,
            owners_consent: Some(owners_consent),
        });
        assert_eq!(asks(&command), in_chariox);
        command.forwarded_for_agent = Some(ForwardedAgent::of(&outside_agent_there(Some(
            owners_consent,
        ))));
        assert_eq!(asks(&command), outside_chariox);
    }
}

#[test]
fn only_the_owner_in_person_is_owner_direct_and_a_guest_never_brings_consent() {
    use OwnerConsent::*;
    for (consent, direct, carries) in [
        (OwnerDirect, true, true),
        (OwnersMachine, false, true),
        (OwnerAgentInTurn, false, true),
        (OwnerAgentAutonomous, false, true),
        (AcceptedOutsideAgent, false, true),
        (Guest, false, false),
        (Unverified, false, false),
    ] {
        assert_eq!(consent.is_owner_direct(), direct, "{consent:?}");
        assert_eq!(consent.carries_owners_consent(), carries, "{consent:?}");
    }
}

#[tokio::test]
async fn idle_provider_run_keeps_guest_mark_between_turns_and_across_hot_reload_until_owners_next_turn(
) {
    use KernelConnectionClass::KernelAgent;
    let f = fixture();
    let asks = |command: &KernelCommand| f.state.owner_consent(command);
    let reach = format!("reach:{}", f.run.id());
    let agent = f.request.target_agent_id.as_deref().expect("fixture agent");

    // Fresh owner run between turns acts for the owner autonomously.
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentAutonomous
    );

    // Owner turn -> settles -> between turns stays OwnerAgentAutonomous.
    the_owner_writes(&f).await;
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentInTurn
    );
    f.app
        .lock()
        .await
        .prompt_owner_complete_active_prompt_only(&f.request.session_id, agent)
        .unwrap();
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentAutonomous
    );

    // Turn takes in a guest's words, arms a guest background process, and finishes.
    the_owner_writes(&f).await;
    a_guest_writes(&f);
    assert_eq!(asks(&from(Some(KernelAgent), &reach)), OwnerConsent::Guest);

    let guest_wake_id = format!("wake-guest-bg-{:032x}", rand::random::<u128>());
    let now = crate::session::unix_epoch_ms();
    let store = &f.state.owned.durable_state_store;
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: f.request.session_id.clone(),
            agent: agent.into(),
            prompt: "guest-bg-task".into(),
            run: Some(f.run.id().into()),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::MarkForAGuest {
                task: "guest-bg-task".into(),
            },
        )
        .unwrap();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::ArmWake {
            task: "guest-bg-task".into(),
            prompt: "guest-bg-task".into(),
            wake: Box::new(crate::durable_state::agent_lifecycle::AgentWake {
                id: guest_wake_id.clone(),
                task_id: "guest-bg-task".into(),
                room_id: f.request.session_id.clone(),
                agent_id: agent.into(),
                registration_id: format!("completion-{guest_wake_id}"),
                kind: "process".into(),
                label: "guest-bg".into(),
                state: "starting".into(),
                created_at_ms: now,
                verified_at_ms: None,
                next_due_ms: None,
                interval_ms: None,
                command: vec!["sleep".into(), "60".into()],
                match_text: None,
                matched_at_ms: None,
                pid: None,
                exit_code: None,
                summary: String::new(),
                detail: serde_json::json!({}),
                fire_count: 0,
                missed_fires: 0,
                last_fired_at_ms: None,
                last_sequence: None,
                last_delivery: None,
                last_delivered_at_ms: None,
                last_acknowledged_at_ms: None,
                alerted_sequence: None,
                for_a_guest: true,
            }),
        })
        .unwrap();
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::WakeVerified {
                id: guest_wake_id.clone(),
                now,
            },
        )
        .unwrap();

    // End the guest turn: no turn is active now, yet the provider run took in guest words.
    f.app
        .lock()
        .await
        .prompt_owner_complete_active_prompt_only(&f.request.session_id, agent)
        .unwrap();
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::Guest,
        "between turns after a guest turn must stay Guest"
    );

    // Hot reload while idle preserves the guest mark on RunIdentity.
    let current_run = f.state.owned.provider_store.get_run(f.run.id()).unwrap();
    assert!(current_run.took_guest_words_since_owner_turn());
    let handed_over = crate::hot_reload::RunIdentity::of(&current_run);
    let json = serde_json::to_string(&handed_over).unwrap();
    let restored: crate::hot_reload::RunIdentity = serde_json::from_str(&json).unwrap();
    assert!(restored.into_run().took_guest_words_since_owner_turn());

    // Owner starts a new own turn: the agent's own turn is OwnerAgentInTurn again,
    // while the process started in the earlier guest turn keeps Guest beside it.
    the_owner_writes(&f).await;
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentInTurn
    );
    let mut guest_bg_cmd = from(Some(KernelAgent), &reach);
    guest_bg_cmd.caller.background_work = Some(guest_wake_id);
    assert_eq!(
        asks(&guest_bg_cmd),
        OwnerConsent::Guest,
        "process started in marked turn keeps Guest even while owner's new turn runs beside it"
    );

    // After the owner's new turn ends, between turns is back to OwnerAgentAutonomous.
    f.app
        .lock()
        .await
        .prompt_owner_complete_active_prompt_only(&f.request.session_id, agent)
        .unwrap();
    assert_eq!(
        asks(&from(Some(KernelAgent), &reach)),
        OwnerConsent::OwnerAgentAutonomous
    );
}
