// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2000: the local address of an agent carries a key that only its owner is told.
use super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt;
use super::*;
use crate::session::{AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerSource, RuntimeSession};

fn key(trigger: &AgentTrigger) -> String {
    let AgentTriggerSource::Http { ingress_id, .. } = trigger.source() else {
        panic!("an HTTP trigger");
    };
    ingress_id.clone()
}

fn create(runtime: &KernelRuntimeState, room: &str, agent: &str) -> AgentTrigger {
    let options = crate::session::AgentHttpOptions::from_request(Default::default()).unwrap();
    let port = std::num::NonZeroU16::new(32123).unwrap();
    let mut sessions = runtime.owned.session_store.write();
    sessions
        .create_agent_http_trigger(
            room,
            agent,
            "local",
            port,
            options,
            AgentTriggerBusyPolicy::Queue,
            None,
        )
        .unwrap()
}

#[tokio::test]
async fn row2000_every_address_has_its_own_key_which_is_not_the_triggers_id() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let (one, two) = (
        create(&runtime, &room, &agent),
        create(&runtime, &room, &agent),
    );
    assert_ne!(key(&one), key(&two));
    for trigger in [&one, &two] {
        assert_eq!(key(trigger).len(), 43, "256 bits");
        assert!(!key(trigger).contains(trigger.id()));
    }
    runtime.key_guessable_agent_addresses();
    let kept = runtime.owned.session_snapshot(&room).unwrap();
    assert_eq!(key(&kept.agent_triggers()[0]), key(&one), "a key stays");
}

#[tokio::test]
async fn row2000_an_address_of_an_earlier_kernel_gets_a_key_once_and_keeps_it() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let stored = |runtime: &KernelRuntimeState| -> AgentTrigger {
        let session = runtime.owned.session_snapshot(&room).unwrap();
        let session: RuntimeSession =
            serde_json::from_value(serde_json::to_value(&session).unwrap()).unwrap();
        session.agent_triggers()[0].clone()
    };
    runtime
        .owned
        .session_store
        .write()
        .replace_agent_trigger_for_test(&room, made.clone().with_guessable_address());
    assert_eq!(key(&stored(&runtime)), made.id());

    runtime.key_guessable_agent_addresses();
    let first = key(&stored(&runtime));
    assert_eq!(first.len(), 43);
    assert_eq!(stored(&runtime).id(), made.id(), "the trigger is the same");
    assert_eq!(
        stored(&runtime).last_error(),
        Some(crate::session::ADDRESS_IS_NEW),
        "the owner is told that programs need the new address"
    );
    runtime.key_guessable_agent_addresses();
    assert_eq!(key(&stored(&runtime)), first);
}

fn update(
    room: &str,
    trigger: &AgentTrigger,
    new_key: bool,
) -> crate::local::UpdateAgentTriggerRequest {
    crate::local::UpdateAgentTriggerRequest {
        session_id: room.into(),
        trigger_id: trigger.id().into(),
        busy_policy: None,
        prompt: None,
        enabled: None,
        new_key,
        visitor_access: None,
        open_to_everybody: None,
    }
}

#[tokio::test]
async fn row2000_a_new_key_is_for_the_owners_http_trigger_only() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let now = || runtime.owned.session_snapshot(&room).unwrap();
    assert!(runtime
        .update_agent_trigger(update(&room, &made, true), "someone-else")
        .await
        .is_err());
    assert_eq!(key(&now().agent_triggers()[0]), key(&made));

    // A name the machine does not know refuses the whole request, and with it the new key.
    let mut unknown = update(&room, &made, true);
    unknown.visitor_access = Some([("everything".to_string(), true)].into());
    assert!(runtime
        .update_agent_trigger(unknown, "local")
        .await
        .is_err());
    assert_eq!(key(&now().agent_triggers()[0]), key(&made));

    let schedule = runtime
        .owned
        .session_store
        .write()
        .create_agent_schedule_trigger(
            &room,
            &agent,
            "local",
            crate::session::AgentSchedule::interval(60, crate::session::AgentTriggerRepeat::Every),
            AgentTriggerBusyPolicy::Queue,
            None,
        )
        .unwrap();
    let refused = runtime
        .update_agent_trigger(update(&room, &schedule, true), "local")
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("only an HTTP trigger"),
        "{refused}"
    );
}

#[tokio::test]
async fn row2000_the_key_is_masked_in_the_history_until_the_address_has_another() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let shown = |text: &str| {
        runtime
            .owned
            .room_secret_observations
            .scrub_text_or_withhold(&room, text)
    };
    let address = |key: &str| format!("curl http://127.0.0.1:32123/{key}/");
    let first = key(&made);
    assert!(shown(&address(&first)).contains(&first), "not masked yet");
    // The test kernel has no gateway to start; the key is masked before that is tried.
    let _ = runtime.start_agent_trigger_gateway(&room, &made).await;
    assert!(!shown(&address(&first)).contains(&first));
    assert!(shown(&address(&first)).starts_with("curl http://127.0.0.1:32123/"));

    runtime
        .owned
        .session_store
        .write()
        .renew_agent_address_key(&room, made.id())
        .unwrap();
    // `made` still has the old key, as a caller's older copy can.
    let _ = runtime.start_agent_trigger_gateway(&room, &made).await;
    let second = key(&runtime
        .owned
        .session_snapshot(&room)
        .unwrap()
        .agent_triggers()[0]);
    assert_ne!(first, second);
    assert!(!shown(&address(&second)).contains(&second));
    assert!(
        shown(&address(&first)).contains(&first),
        "a dead key is forgotten"
    );

    runtime
        .owned
        .session_store
        .write()
        .delete_agent_trigger(&room, made.id())
        .unwrap();
    runtime.reconcile_agent_trigger_gateways().await;
    assert!(shown(&address(&second)).contains(&second));
}

/// The gateway cannot start here: there is no `chariox-cli` beside the test program.
#[tokio::test]
async fn row2000_a_new_key_is_given_and_said_even_when_the_gateway_does_not_start() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let stored = || {
        let session = runtime.owned.session_snapshot(&room).unwrap();
        session.agent_triggers()[0].clone()
    };
    let answer = runtime
        .update_agent_trigger(update(&room, &made, true), "local")
        .await
        .expect("the key is saved: that is the answer");
    let crate::local::LocalDaemonResponse::AgentTriggerUpdated { trigger, .. } = answer else {
        panic!("an updated trigger");
    };
    assert_ne!(key(&trigger), key(&made));
    assert_eq!(key(&stored()), key(&trigger));

    let new = crate::session::ADDRESS_IS_NEW;
    for _ in 0..2 {
        runtime
            .owned
            .session_store
            .write()
            .mark_agent_gateway_failed(&room, made.id(), 1, "no gateway".into())
            .unwrap();
        assert_eq!(
            stored().last_error(),
            Some(format!("{new} no gateway").as_str())
        );
    }
    let started = || {
        let mut sessions = runtime.owned.session_store.write();
        sessions
            .mark_agent_gateway_started(&room, made.id())
            .unwrap()
    };
    assert!(started());
    assert_eq!(stored().last_error(), Some(new), "still to be read");
    assert!(!started(), "nothing to write the second time");
}

#[tokio::test]
async fn row2000_the_key_in_a_visitors_page_is_for_this_kernels_own_gateway() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let answer = runtime
        .read_agent_trigger_transcript(
            crate::local::ReadAgentTriggerTranscriptRequest {
                session_id: room.clone(),
                trigger_id: made.id().into(),
                visitor: None,
                before: None,
            },
            "local",
        )
        .await
        .unwrap();
    let crate::local::LocalDaemonResponse::AgentTriggerTranscript { page } = answer else {
        panic!("a visitor's page");
    };
    assert_eq!(page.ingress_id, key(&made));
}

#[tokio::test]
async fn row2208_room_collaborator_with_full_collaboration_cannot_update_owners_agent_trigger() {
    let (_root, runtime, room, agent, _, _, _) = runtime_with_active_prompt().await;
    let made = create(&runtime, &room, &agent);
    let mut session = runtime.owned.session_store.get_session(&room).unwrap();
    session.add_member(
        "collaborator",
        None,
        crate::session::CollaborationLevel::Full,
    );
    runtime.owned.session_store.write().restore_session(session);
    let session = runtime.owned.session_store.get_session(&room).unwrap();
    assert!(
        runtime
            .owned
            .can_prompt_agent_owned_by(&session, "collaborator", "local"),
        "Full collaborator can prompt the agent, so prompt access alone must not authorize trigger changes"
    );

    let mut turn_on_files = update(&room, &made, false);
    turn_on_files.visitor_access = Some([("change_files".to_string(), true)].into());
    let mut disable = update(&room, &made, false);
    disable.enabled = Some(false);
    for request in [turn_on_files.clone(), update(&room, &made, true), disable] {
        let err = runtime
            .update_agent_trigger(request, "collaborator")
            .await
            .expect_err("Room collaborator must not update the owner's agent trigger");
        assert!(
            matches!(err, DaemonError::OwnershipAccessDenied { .. }),
            "expected OwnershipAccessDenied, got {err:?}"
        );
    }
    let renew_err = runtime
        .renew_agent_address(&room, made.id(), "collaborator")
        .expect_err("Room collaborator must not renew the owner's address key");
    assert!(
        matches!(renew_err, DaemonError::OwnershipAccessDenied { .. }),
        "expected OwnershipAccessDenied, got {renew_err:?}"
    );
    let stored = runtime
        .owned
        .session_snapshot(&room)
        .unwrap()
        .agent_triggers()[0]
        .clone();
    assert_eq!(key(&stored), key(&made));
    assert!(stored.enabled());
    assert!(
        !stored.visitor_access().unwrap().change_files,
        "visitor access must remain unchanged"
    );

    // Owner still succeeds.
    let LocalDaemonResponse::AgentTriggerUpdated { trigger, .. } = runtime
        .update_agent_trigger(turn_on_files, "local")
        .await
        .expect("owner may update their own agent's trigger")
    else {
        panic!("expected AgentTriggerUpdated");
    };
    assert!(trigger.visitor_access().unwrap().change_files);
}
