// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 AM-ASK: authenticated non-blocking questions.
use super::*;

#[cfg(unix)]
#[path = "async_popup/local_card_factory.rs"]
mod local_card_factory;
#[path = "async_popup/working_question.rs"]
mod working_question;

#[path = "async_popup/row_1061.rs"]
mod row_1061;

fn browser_region() -> crate::session::RuntimeInteractionBrowserRegion {
    crate::session::RuntimeInteractionBrowserRegion {
        tab_id: "tab-one".into(),
        reference: "backend:42".into(),
        generation: 1,
        document_id: "doc-one".into(),
        origin: "https://en.wikipedia.org".into(),
        rect: crate::session::RuntimeInteractionBrowserRect {
            x: 10,
            y: 20,
            width: 200,
            height: 100,
        },
        viewport_width: 1280,
        viewport_height: 800,
        verification: None,
        verification_result: None,
        done_text: None,
    }
}

#[tokio::test]
async fn async_popup_browser_region_preserves_equal_timestamp_card_order() {
    let f = fixture("async-popup-region-equal-time-order", true).await;
    f.begin(&f.prompt_id);
    let first = ask(&f, serde_json::json!({})).await;
    let second = ask(&f, serde_json::json!({})).await;
    let first_id = first["interaction_id"].as_str().unwrap();
    let second_id = second["interaction_id"].as_str().unwrap();
    let region = browser_region();
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let first = session.remove_active_interaction(first_id).unwrap();
        let second = session.remove_active_interaction(second_id).unwrap();
        let mut second = serde_json::to_value(second).unwrap();
        second["requested_at_ms"] = first.requested_at_ms().into();
        session.add_interaction_fixture(first.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: region.clone(),
        }));
        session.add_interaction_fixture(serde_json::from_value(second).unwrap());
        sessions.restore_session(session);
    }
    let mut moved = region.clone();
    moved.rect.y = 2;
    f.runtime
        .owned
        .update_browser_region_card(&f.room, first_id, &region, moved)
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(
        session
            .active_interactions()
            .iter()
            .map(|card| card.id())
            .collect::<Vec<_>>(),
        vec![first_id, second_id]
    );
}

#[tokio::test]
async fn async_popup_browser_region_refuses_without_browser_authority_before_registering() {
    let f = fixture("async-popup-region-admission", true).await;
    f.begin(&f.prompt_id);
    let result = try_ask(
        &f,
        serde_json::json!({"view":{"browser_region":{"tab_id":"foreign-tab","ref":"backend:42"}}}),
    )
    .await;
    assert!(result.is_err(), "a popup cannot grant browser access");
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
    assert!(f
        .store()
        .agent_wakes(Some(&f.room), Some(&f.agent))
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn async_popup_browser_region_source_failure_is_unavailable_without_claiming_condition_met() {
    let f = fixture("async-popup-region-source-unavailable", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    f.runtime
        .close_unavailable_browser_region_card(&f.room, id, "Browser access was revoked".into())
        .unwrap();
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["status"], "unavailable");
    assert!(told[0]["choice_id"].is_null());
    assert_eq!(told[0]["reply"], "Browser access was revoked");
}

#[tokio::test]
async fn async_popup_browser_region_projects_movement_and_closes_exactly_once_on_condition_met() {
    let f = fixture("async-popup-region-projection", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let initial = browser_region();
    // Browser resolution is covered through the production controller entry
    // separately; this seeds its result to exercise the real card projection,
    // durable question settlement and attributed answer inbox.
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: initial.clone(),
        }));
        sessions.restore_session(session);
    }
    let mut moved = initial.clone();
    moved.rect.y = 4;
    moved.rect.height = 60;
    moved.viewport_height = 600;
    f.runtime
        .owned
        .update_browser_region_card(&f.room, id, &initial, moved.clone())
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(session.active_interactions().len(), 1);
    let card = &session.active_interactions()[0];
    assert_eq!(card.view().unwrap().browser_region, moved);
    assert!(card.choice("continue").is_some());
    assert!(card.choice("cancel").is_some());
    let mut replacement = moved.clone();
    replacement.document_id = "replacement-document".into();
    assert!(
        f.runtime
            .owned
            .update_browser_region_card(&f.room, id, &moved, replacement)
            .is_err(),
        "a browser read must not rebind the card to a new document"
    );
    f.runtime
        .close_browser_region_card(&f.room, id, "Browser document changed".into())
        .unwrap();
    f.runtime
        .close_browser_region_card(&f.room, id, "Browser document changed".into())
        .unwrap();
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
    assert_eq!(told[0]["reply"], "Browser document changed");
}

/// After a kernel restart the card's Tab is back with a new document: the card keeps its identity
/// and its Tab and is bound to the new page; it never changes Tab or takes on a proof.
#[tokio::test]
async fn a_browser_region_card_is_bound_again_to_the_page_a_restart_brought_back() {
    let f = fixture("async-popup-region-rebind", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let initial = browser_region();
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: initial.clone(),
        }));
        sessions.restore_session(session);
    }
    let mut fresh = initial.clone();
    fresh.generation += 2;
    fresh.document_id = "document-after-restart".into();
    fresh.reference = "backend:77".into();
    fresh.rect.x = 0;
    fresh.rect.y = 0;
    let mut other_tab = fresh.clone();
    other_tab.tab_id = "another-tab".into();
    assert!(f
        .runtime
        .owned
        .rebind_browser_region_card(&f.room, id, &initial, other_tab)
        .is_err());
    f.runtime
        .owned
        .rebind_browser_region_card(&f.room, id, &initial, fresh.clone())
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(session.active_interactions().len(), 1);
    let card = &session.active_interactions()[0];
    assert_eq!(card.id(), id, "the same card");
    assert_eq!(card.view().unwrap().browser_region, fresh);
    assert!(card.choice("continue").is_some());
    // The ordinary movement update still refuses a new document.
    let mut elsewhere = fresh.clone();
    elsewhere.document_id = "another-document".into();
    assert!(f
        .runtime
        .owned
        .update_browser_region_card(&f.room, id, &fresh, elsewhere)
        .is_err());
}

/// Rows 546 and 548: a person card survives any kernel restart while its Tab can be restored; when the Tab cannot be
/// restored (the page cannot be shown again) it ends, after the observation budget, with a plain reason: the agent is
/// told the card is unavailable, never `condition_met`. Whatever the card waits for.
async fn a_restarted_card_whose_tab_cannot_be_restored_ends_with_a_plain_reason(
    name: &str,
    region: crate::session::RuntimeInteractionBrowserRegion,
) {
    let f = fixture(name, true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap().to_owned();
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(&id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: region,
        }));
        sessions.restore_session(session);
    }
    // The controller answers every poll "Browser restarted" (unavailable for a card that waits for text or a proof, as the real
    // controller does) and refuses every rebind: the Tab cannot be restored.
    let agent = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
    let user = f
        .runtime
        .provider_account_authority_owner_user_id(agent.owner_user_id());
    let root = std::env::temp_dir().join(format!(
        "chariox-rebind-fails-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    f.runtime.install_kernel_browser_fixture(&user, &root);
    f.runtime.resume_browser_region_cards();
    let closed = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            let open = f
                .runtime
                .owned
                .session_store
                .get_session(&f.room)
                .unwrap()
                .active_interactions()
                .iter()
                .any(|card| card.id() == id);
            if !open {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "the card is settled once the budget runs out"
    );
    let told = answers(&f, &id);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["status"], "unavailable", "{told:?}");
    assert!(
        told[0]["choice_id"].is_null(),
        "never condition_met: {told:?}"
    );
    assert!(
        told[0]["reply"]
            .as_str()
            .unwrap()
            .contains("could not be shown again"),
        "{told:?}"
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_restarted_browser_card_whose_rebind_keeps_failing_settles_unavailable_not_done() {
    a_restarted_card_whose_tab_cannot_be_restored_ends_with_a_plain_reason(
        "async-popup-region-rebind-fails",
        browser_region(),
    )
    .await;
}

#[tokio::test]
async fn a_restarted_done_text_card_whose_tab_cannot_be_restored_ends_with_a_plain_reason() {
    let mut region = browser_region();
    region.done_text = Some("Welcome home".into());
    a_restarted_card_whose_tab_cannot_be_restored_ends_with_a_plain_reason(
        "async-popup-region-rebind-fails-text",
        region,
    )
    .await;
}

#[tokio::test]
async fn a_restarted_verification_card_whose_tab_cannot_be_restored_ends_with_a_plain_reason() {
    let mut region = browser_region();
    region.verification = Some(
        serde_json::from_value(serde_json::json!({
            "challenge_id": "c",
            "url": "https://example.com/verify",
            "accepted_json_pointer": "/accepted"
        }))
        .expect("verification config"),
    );
    a_restarted_card_whose_tab_cannot_be_restored_ends_with_a_plain_reason(
        "async-popup-region-rebind-fails-proof",
        region,
    )
    .await;
}

/// Kept, not a gate: the browser-region card is the person's step (CAPTCHA, consent, one-time
/// code). The owner answers it, it closes, and no browser-access card ever stands beside it.
#[tokio::test]
async fn a_browser_region_card_is_raised_answered_by_the_owner_and_closed() {
    let f = fixture("async-popup-region-answer", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: browser_region(),
        }));
        sessions.restore_session(session);
    }
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(session.active_interactions().len(), 1);
    assert_eq!(
        session.active_interactions()[0]
            .view()
            .unwrap()
            .browser_region,
        browser_region()
    );
    answer_through_router(&f, id, "local", "owner-client")
        .await
        .unwrap();
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["reply"], "Exact reply: continue.");
}

async fn ask(f: &Fixture, extra: serde_json::Value) -> serde_json::Value {
    try_ask(f, extra).await.unwrap().payload
}

async fn try_ask(
    f: &Fixture,
    extra: serde_json::Value,
) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
    let token = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let mut args = serde_json::json!({"wait":false,"message":"Choose the next step", "choices":[
        {"id":"continue","label":"Continue","reply":"Exact reply: continue."}
    ]});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    tokio::time::timeout(
        Duration::from_secs(2),
        f.runtime.dispatch_authenticated_runtime_tool_call(
            &token,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            args,
        ),
    )
    .await
    .expect("AM-ASK-01: wait:false must return before the question is answered")
}

#[tokio::test]
async fn blocked_worker_can_ask_for_its_missing_owner_decision() {
    let f = fixture("blocked-popup", true).await;
    let task = f.begin(&f.prompt_id);
    f.store()
        .agent_lifecycle(Operation::Block {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            reason: "Choose the next step".into(),
        })
        .unwrap();
    let blocked = f
        .store()
        .agent_tasks(Some(&f.room), None)
        .unwrap()
        .remove(0);
    let result = ask(&f, serde_json::json!({"timeout_sec":300})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(session.active_interactions().iter().any(|i| i.id() == id));
    answer_through_router(&f, id, "local", "owner-client")
        .await
        .unwrap();
    assert_eq!(answers(&f, id)[0]["reply"], "Exact reply: continue.");
    let after = f
        .store()
        .agent_tasks(Some(&f.room), None)
        .unwrap()
        .remove(0);
    assert_eq!(after.state, ExecutionState::Blocked);
    assert_eq!(after.blocked_revision, blocked.blocked_revision);
    assert_eq!(after.reason, blocked.reason);
}

#[tokio::test]
async fn async_popup_returns_while_pending_and_uses_the_existing_wake_registry() {
    let f = fixture("async-popup", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(session.active_interactions().len(), 1);
    let wake = f
        .store()
        .agent_wake(id)
        .unwrap()
        .expect("question is a wake source");
    assert_eq!(wake.task_id, task.task_id);
    assert_eq!(result["registration_id"], wake.registration_id);
    assert_eq!(wake.kind, "interaction");
    let token = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let inbox = f
        .runtime
        .dispatch_authenticated_runtime_tool_call(
            &token,
            "chariox.events.inbox",
            serde_json::json!({
                "work_id": task.task_id, "origin_prompt_id": f.prompt_id
            }),
        )
        .await
        .unwrap()
        .payload;
    assert!(
        inbox["events"].is_array(),
        "the same turn can keep using tools"
    );
}

#[tokio::test]
async fn async_popup_reuses_a_key_for_a_fresh_ask_in_the_next_turn() {
    let f = fixture("async-popup-key-next-turn", true).await;
    let args = serde_json::json!({"idempotency_key": "deploy"});
    let first_task = f.begin(&f.prompt_id);
    let first = ask(&f, args.clone()).await;
    let first_id = first["interaction_id"].as_str().unwrap();
    answer_through_router(&f, first_id, "local", "owner-client")
        .await
        .unwrap();
    assert_eq!(answers(&f, first_id).len(), 1);

    let prompt = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .clone();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    f.runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
        .unwrap();
    {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
    }
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let second_task = f.begin(session.active_prompt_for_agent(&f.agent).unwrap().id());
    assert_ne!(first_task.task_id, second_task.task_id);

    let second = ask(&f, args.clone()).await;
    let second_id = second["interaction_id"].as_str().unwrap();
    assert_ne!(first_id, second_id, "a later turn must raise a new card");
    assert_ne!(first["registration_id"], second["registration_id"]);
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let [card] = session.active_interactions() else {
        panic!("one new card must be open")
    };
    assert_eq!(card.id(), second_id);
    assert_eq!(card.asking_task_id(), Some(second_task.task_id.as_str()));

    let retry = ask(&f, args).await;
    assert_eq!(retry["deduplicated"], true);
    assert_eq!(retry["interaction_id"], second_id);
    assert_eq!(retry["registration_id"], second["registration_id"]);

    answer_through_router(&f, second_id, "local", "owner-client")
        .await
        .unwrap();
    let wake = f.store().agent_wake(second_id).unwrap().unwrap();
    assert_eq!(wake.task_id, second_task.task_id);
    assert_eq!(second["registration_id"], wake.registration_id);
    assert_eq!(wake.state, "exited");
    let told = answers(&f, second_id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["reply"], "Exact reply: continue.");
}

fn answers(f: &Fixture, id: &str) -> Vec<serde_json::Value> {
    f.store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == id)
        .map(|e| e.payload["public_answer"].clone())
        .collect()
}

#[tokio::test]
async fn async_popup_cancellation_intent_does_not_fire_its_deadline() {
    let f = fixture("async-popup-cancelling-deadline", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({"timeout_sec":1})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let wake = f.store().agent_wake(id).unwrap().unwrap();
    // Model a crash after cancellation intent commits but before its driver
    // finishes removing the card. A deadline cannot answer a cancelled source.
    f.store()
        .agent_lifecycle(Operation::CancelWake {
            id: id.into(),
            task: task.task_id.clone(),
            prompt: Some(task.prompt_id.clone()),
            pending: true,
        })
        .unwrap();
    f.runtime
        .tick_interaction_wakes(wake.next_due_ms.unwrap())
        .unwrap();
    assert!(answers(&f, id).is_empty());
    assert_eq!(
        f.store().agent_wake(id).unwrap().unwrap().state,
        "cancelling"
    );
    f.runtime
        .cancel_wake_source(&wake, &task.task_id, Some(&task.prompt_id))
        .unwrap();
    assert_eq!(
        f.store().agent_wake(id).unwrap().unwrap().state,
        "cancelled"
    );
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
}

async fn answer_through_router(
    f: &Fixture,
    id: &str,
    user: &str,
    client: &str,
) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
    answer_choice_through_router(f, id, "continue", user, client).await
}

async fn answer_choice_through_router(
    f: &Fixture,
    id: &str,
    choice: &str,
    user: &str,
    client: &str,
) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
    answer_reply_through_router(f, id, choice, None, user, client).await
}

async fn answer_reply_through_router(
    f: &Fixture,
    id: &str,
    choice: &str,
    reply: Option<&str>,
    user: &str,
    client: &str,
) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(f.app.clone(), 8);
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.caller_id = client.into();
    caller.client_id = Some(client.into());
    caller.user_id = Some(user.into());
    let request = crate::local::LocalDaemonRequest::RespondToInteraction(
        crate::local::RespondToInteractionRequest {
            session_id: f.room.clone(),
            interaction_id: id.into(),
            choice_id: choice.into(),
            custom_reply: reply.map(str::to_owned),
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        },
    );
    let command = KernelCommand::from_local_request_with_caller(
        "async-answer",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &request,
    );
    router.dispatch(command, request).await
}

#[tokio::test]
async fn async_popup_returns_first_authorized_answer_wins_with_exact_reply_and_client() {
    let f = fixture("async-popup-answer", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    assert!(
        answer_through_router(&f, id, "stranger", "unauthorized-client")
            .await
            .is_err()
    );
    assert!(answers(&f, id).is_empty());
    answer_through_router(&f, id, "local", "owner-web-dpr2")
        .await
        .unwrap();
    assert!(answer_through_router(&f, id, "local", "owner-tui")
        .await
        .is_err());
    let answers = answers(&f, id);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["status"], "answered");
    assert_eq!(answers[0]["choice_id"], "continue");
    assert_eq!(answers[0]["reply"], "Exact reply: continue.");
    assert_eq!(answers[0]["answered_by"], "owner-web-dpr2");
    assert_eq!(answers[0]["client_id"], "owner-web-dpr2");
    assert_eq!(answers[0]["user_id"], "local");
}

// VUI-1: a card with only "Done" must still let the person decline, and the agent reads a definitive outcome.
#[tokio::test]
async fn async_popup_always_offers_cancel_and_cancel_is_a_definitive_outcome() {
    let f = fixture("async-popup-cancel-choice", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let card = session
        .active_interactions()
        .iter()
        .find(|card| card.id() == id)
        .expect("the question is pending");
    assert_eq!(
        card.choices()
            .iter()
            .map(|choice| choice.id())
            .collect::<Vec<_>>(),
        vec!["continue", "cancel"]
    );
    answer_choice_through_router(&f, id, "cancel", "local", "owner-web")
        .await
        .unwrap();
    let answers = answers(&f, id);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["status"], "cancelled");
    assert_eq!(answers[0]["choice_id"], "cancel");
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
}

#[tokio::test]
async fn async_popup_keeps_an_agents_own_cancel_choice_and_adds_none() {
    let f = fixture("async-popup-own-cancel", true).await;
    f.begin(&f.prompt_id);
    let result = ask(
        &f,
        serde_json::json!({"choices":[
            {"id":"continue","label":"Continue","reply":"go"},
            {"id":"cancel","label":"Stop here","reply":"stopped"}
        ]}),
    )
    .await;
    let id = result["interaction_id"].as_str().unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let card = session
        .active_interactions()
        .iter()
        .find(|card| card.id() == id)
        .unwrap();
    assert_eq!(card.choices().len(), 2);
    assert_eq!(card.choice("cancel").unwrap().label(), "Stop here");
}

#[tokio::test]
async fn async_popup_returns_plain_turn_end_keeps_the_question_without_a_correction() {
    let f = fixture("async-popup-turn-end", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let Outcome::Settled { task, correction } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id,
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("settlement outcome");
    };
    assert!(
        !correction,
        "a question must not force the emitting turn to stay open"
    );
    assert_eq!(task.state, ExecutionState::Waiting);
    f.runtime.owned.withdraw_stale_agent_interactions();
    answer_through_router(&f, id, "local", "owner-tui")
        .await
        .unwrap();
    assert_eq!(answers(&f, id).len(), 1);
}

#[tokio::test]
async fn async_popup_returns_recovery_reattaches_the_same_pending_card_and_delivers_once() {
    let f = fixture("async-popup-recovery", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let wake = f.store().agent_wake(id).unwrap().unwrap();
    f.wait_on(&task, &wake.registration_id);
    // Lose only process-local responders, as a restart does. The source and
    // projected interaction stay in their durable stores.
    f.runtime.owned.pending_interactions.write().remove(id);
    let driver = f
        .runtime
        .owned
        .agent_wakes
        .drivers
        .get("interaction")
        .unwrap();
    assert_eq!(driver.recover(&wake), Recovery::Reattached);
    assert_eq!(driver.recover(&wake), Recovery::Reattached);
    assert_eq!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .len(),
        1
    );
    answer_through_router(&f, id, "local", "owner-after-restart")
        .await
        .unwrap();
    assert_eq!(answers(&f, id).len(), 1);
    assert_eq!(f.store().agent_wake(id).unwrap().unwrap().fire_count, 1);
}

#[tokio::test]
async fn async_popup_returns_timeouts_deliver_default_or_no_reply_once_and_close_the_card() {
    for default in [None, Some("continue")] {
        let f = fixture("async-popup-timeout", true).await;
        f.begin(&f.prompt_id);
        let result = ask(
            &f,
            serde_json::json!({"timeout_sec":1, "default_on_timeout":default}),
        )
        .await;
        let id = result["interaction_id"].as_str().unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        f.runtime
            .timeout_runtime_interaction(&f.room, id)
            .await
            .unwrap();
        f.runtime
            .timeout_runtime_interaction(&f.room, id)
            .await
            .unwrap();
        assert!(answer_through_router(&f, id, "local", "late-client")
            .await
            .is_err());
        let answers = answers(&f, id);
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["status"], "timed_out");
        assert_eq!(answers[0]["choice_id"].as_str(), default);
        assert_eq!(
            answers[0]["reply"].as_str(),
            default.map(|_| "Exact reply: continue.")
        );
        assert!(answers[0]["answered_by"].is_null());
        assert!(f
            .runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .is_empty());
    }
}

#[tokio::test]
async fn async_popup_returns_stop_withdraws_without_applying_a_timeout_default() {
    let f = fixture("async-popup-stop", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({"default_on_timeout":"continue"})).await;
    let id = result["interaction_id"].as_str().unwrap();
    f.runtime
        .owned
        .withdraw_agent_interactions(&f.room, Some(&f.agent))
        .unwrap();
    assert_eq!(f.wake_state(id), "lost");
    let withdrawn = answers(&f, id);
    assert_eq!(withdrawn.len(), 1);
    assert_eq!(withdrawn[0]["status"], "withdrawn");
    assert!(withdrawn[0]["reply"].is_null());
    assert!(answer_through_router(&f, id, "local", "late-client")
        .await
        .is_err());
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
}

#[tokio::test]
async fn async_popup_keeps_multiple_questions_and_prioritizes_a_blocking_card() {
    let f = fixture("async-popup-coexist", true).await;
    f.begin(&f.prompt_id);
    let first = ask(&f, serde_json::json!({"title":"first"})).await;
    let second = ask(&f, serde_json::json!({"title":"second"})).await;
    let blocking = crate::session::RuntimeInteraction::new(
        "blocking-card",
        &f.agent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        None,
        "Work needs this answer first",
        vec![crate::session::RuntimeInteractionChoice::new(
            "continue", "Continue", "continue", None,
        )],
        None,
        None,
        None,
    );
    let receiver = f
        .runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.room,
            blocking,
        )
        .await
        .unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert_eq!(session.active_interactions().len(), 3);
    assert_eq!(session.active_interactions()[0].id(), "blocking-card");
    assert!(session
        .active_interactions()
        .iter()
        .any(|q| Some(q.id()) == first["interaction_id"].as_str()));
    assert!(session
        .active_interactions()
        .iter()
        .any(|q| Some(q.id()) == second["interaction_id"].as_str()));
    f.runtime
        .resolve_runtime_interaction(&f.room, "blocking-card", "continue", None)
        .await
        .unwrap();
    assert_eq!(receiver.await.unwrap().reply.as_deref(), Some("continue"));
    assert_eq!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .len(),
        2
    );
}

#[tokio::test]
async fn row1216_cancelling_the_asking_work_keeps_the_question_and_its_answer_wakes_the_agent() {
    let f = fixture("async-popup-cancel-task", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({"default_on_timeout":"continue"})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let current = f.task(&task.task_id);
    f.store()
        .agent_lifecycle(Operation::CancelTask {
            task: task.task_id.clone(),
            owner: "local".into(),
            revision: current.revision,
        })
        .unwrap();
    f.runtime.owned.withdraw_stale_agent_interactions();
    // Row 1216 (owner decision 12-16, docs/NOTIFICATION_CENTER_PLAN.md section 17.3): the
    // owner's cancel ends the work, not the person's card; only an answer, expiry or the
    // asker's withdrawal or removal closes it.
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|card| card.id() == id));
    assert_eq!(f.wake_state(id), "running");
    answer_through_router(&f, id, "local", "late-client")
        .await
        .unwrap();
    let told = answers(&f, id);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["reply"], "Exact reply: continue.");
}

#[tokio::test]
async fn async_popup_kernel_shutdown_preserves_the_task_question_for_restart() {
    let f = fixture("async-popup-shutdown", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({"timeout_sec":300})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let wake = f.store().agent_wake(id).unwrap().unwrap();
    f.wait_on(&task, &wake.registration_id);
    f.runtime.shutdown_cleanup().await.unwrap();
    assert_eq!(
        f.wake_state(id),
        "running",
        "kernel shutdown is not an owner stop of the asking agent"
    );
    assert!(
        answers(&f, id).is_empty(),
        "shutdown must not manufacture a lost answer"
    );
    // Discard the process-local responder, then reattach through the same driver.
    f.runtime.owned.pending_interactions.write().remove(id);
    let driver = f
        .runtime
        .owned
        .agent_wakes
        .drivers
        .get("interaction")
        .unwrap();
    assert_eq!(driver.recover(&wake), Recovery::Reattached);
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|q| q.id() == id));
    f.runtime.owned.pending_interactions.write().remove(id);
}

#[tokio::test]
async fn async_popup_review_failed_turn_stays_blocked_with_question_pending() {
    let f = fixture("async-review-failure", true).await;
    let task = f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let reason =
        "Provider run failed: connection closed. Owner must reconcile and resume or cancel";
    crate::durable_state::agent_lifecycle::end_failed_turn(f.store(), &task, reason.into())
        .unwrap();
    let current = f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == task.task_id)
        .unwrap();
    assert_eq!(current.state, ExecutionState::Blocked);
    assert_eq!(current.reason, reason);
    assert!(current.wait.is_none());
    assert_eq!(f.wake_state(id), "running");
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|q| q.id() == id));
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    answer_through_router(&f, id, "local", "owner-after-failure")
        .await
        .unwrap();
    f.runtime
        .deliver_agent_inbox(&f.room, &f.agent)
        .await
        .unwrap();
    let receipt = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == id)
        .unwrap();
    assert_eq!(
        receipt.state, "expired",
        "blocked tasks do not automatically restart a failed provider"
    );
    assert_eq!(
        receipt.payload["public_answer"]["reply"],
        "Exact reply: continue."
    );
    let blocked = f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == task.task_id)
        .unwrap();
    assert_eq!(blocked.state, ExecutionState::Blocked);
    assert_eq!(blocked.reason, reason);
    f.store()
        .agent_lifecycle(Operation::OwnerResponse {
            task: task.task_id.clone(),
            revision: blocked.blocked_revision,
            resume: true,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: receipt.sequence,
            handled: true,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();
    let resumed = f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap()
        .into_iter()
        .find(|t| t.task_id == task.task_id)
        .unwrap();
    assert!(resumed.obligations.iter().all(|o| o.status == "satisfied"));
}

#[tokio::test]
async fn async_popup_review_finished_ticks_do_not_take_the_mutation_lock() {
    let f = fixture("async-review-finished", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    answer_through_router(&f, id, "local", "owner-tui")
        .await
        .unwrap();
    let sequence = f
        .store()
        .agent_wake(id)
        .unwrap()
        .unwrap()
        .last_sequence
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Expire {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence,
        })
        .unwrap();
    let guard = f
        .runtime
        .owned
        .pending_interactions
        .mutation
        .lock()
        .unwrap();
    let runtime = f.runtime.clone();
    let handle = tokio::runtime::Handle::current();
    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _entered = handle.enter();
        for _ in 0..65 {
            runtime
                .tick_interaction_wakes(crate::session::unix_epoch_ms())
                .unwrap();
        }
        send.send(()).unwrap();
    });
    let completed = receive.recv_timeout(Duration::from_secs(2)).is_ok();
    drop(guard);
    worker.join().unwrap();
    assert!(
        completed,
        "finished questions must not reacquire the interaction mutation lock each second"
    );
    assert_eq!(
        f.store()
            .agent_wake(id)
            .unwrap()
            .unwrap()
            .last_delivery
            .as_deref(),
        Some("expired")
    );
}

#[tokio::test]
async fn async_popup_review_finished_recovery_cleans_the_remaining_card_once() {
    let f = fixture("async-review-finished-recovery", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: id.into(),
            occurrence: "resolved-before-crash".into(),
            kind: "interaction_resolved".into(),
            summary: None,
            payload: serde_json::json!({"status":"answered"}),
            end: Some(WakeEnd::Succeeded),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    assert!(f
        .runtime
        .owned
        .pending_interactions
        .write()
        .contains_key(id));
    f.runtime
        .tick_interaction_wakes(crate::session::unix_epoch_ms())
        .unwrap();
    assert!(!f
        .runtime
        .owned
        .pending_interactions
        .write()
        .contains_key(id));
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
    f.runtime
        .tick_interaction_wakes(crate::session::unix_epoch_ms())
        .unwrap();
    assert_eq!(f.store().agent_wake(id).unwrap().unwrap().fire_count, 1);
}

#[tokio::test]
async fn async_popup_review_bad_question_does_not_stall_other_questions_or_timers() {
    let f = fixture("async-review-isolation", true).await;
    let task = f.begin(&f.prompt_id);
    let bad = ask(&f, serde_json::json!({"timeout_sec":1})).await;
    let good = ask(&f, serde_json::json!({"timeout_sec":1})).await;
    let bad_id = bad["interaction_id"].as_str().unwrap();
    let good_id = good["interaction_id"].as_str().unwrap();
    let mut session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    session.remove_active_interaction(bad_id);
    f.runtime
        .owned
        .session_store
        .write()
        .restore_session(session);
    let now = crate::session::unix_epoch_ms();
    let mut timer = f.wake(&task, "review-independent-timer");
    timer.kind = "timer".into();
    timer.state = "scheduled".into();
    timer.next_due_ms = Some(now + 1_000);
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id,
            prompt: task.prompt_id,
            wake: Box::new(timer),
        })
        .unwrap();
    f.runtime.tick_interaction_wakes(now + 20_000).unwrap();
    assert_eq!(
        answers(&f, good_id).len(),
        1,
        "one bad question must not block another timeout"
    );
    f.runtime.sweep_agent_wakes(now + 20_000).await.unwrap();
    assert_eq!(
        f.store()
            .agent_wake("review-independent-timer")
            .unwrap()
            .unwrap()
            .fire_count,
        1
    );
}

#[tokio::test]
async fn async_popup_review_wait_deadline_follows_the_latest_question() {
    for seconds in [Some(60), Some(10 * 86_400), None] {
        let f = fixture("async-review-deadline", true).await;
        let task = f.begin(&f.prompt_id);
        let result = ask(&f, serde_json::json!({"timeout_sec":seconds})).await;
        ask(&f, serde_json::json!({"timeout_sec":1})).await;
        let wake = f
            .store()
            .agent_wake(result["interaction_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        let now = crate::session::unix_epoch_ms();
        let Outcome::Settled { task, .. } = f
            .store()
            .agent_lifecycle(Operation::Settle {
                room: f.room.clone(),
                agent: f.agent.clone(),
                prompt: task.prompt_id,
                run: f.run.clone(),
                has_answer: true,
                cancelled: false,
                now,
            })
            .unwrap()
        else {
            panic!("settlement outcome")
        };
        // A question without a timeout waits the default wait timeout, like every wait.
        assert_eq!(
            task.wait.unwrap().deadline_ms,
            Some(
                wake.next_due_ms.unwrap_or(
                    now + crate::durable_state::agent_lifecycle::DEFAULT_WAIT_TIMEOUT_MS
                )
            )
        );
    }
}

// PCD-03: a card names a wake source the agent armed; the source occurring closes the card.
#[tokio::test]
async fn async_popup_follows_a_wake_source_and_closes_when_it_occurs() {
    let f = fixture("async-popup-until", true).await;
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-a").unwrap();
    let result = ask(&f, serde_json::json!({"until":{"wake_id":wake.id}})).await;
    let id = result["interaction_id"].as_str().unwrap();
    assert_eq!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)
            .and_then(|card| card.closes_with_wake().map(str::to_owned)),
        Some(wake.id.clone()),
        "the card carries the wake it follows"
    );
    f.driver
        .sink
        .occurred(f.occurrence(&wake.id, "o-1", None))
        .unwrap();
    for _ in 0..40 {
        if f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .is_empty(),
        "the card closes within 2 s of the event"
    );
    let told = answers(&f, id);
    assert_eq!(told.len(), 1, "the agent is told once");
    assert_eq!(told[0]["status"], "answered");
    assert_eq!(told[0]["choice_id"], "condition_met");
    assert!(
        told[0]["reply"].as_str().unwrap().contains("occurred"),
        "{}",
        told[0]
    );
}

#[tokio::test]
async fn async_popup_refuses_a_condition_it_cannot_follow() {
    let f = fixture("async-popup-until-refused", true).await;
    let task = f.begin(&f.prompt_id);
    let ended = f.arm(&task, "wake-ended").unwrap();
    f.driver
        .sink
        .occurred(f.occurrence(&ended.id, "o-1", Some(WakeEnd::Succeeded)))
        .unwrap();
    let live = f.arm(&task, "wake-live").unwrap();
    for (until, wait, why) in [
        ("no-such-wake", None, "not a wake source you armed"),
        (ended.id.as_str(), None, "already ended"),
        (live.id.as_str(), Some(true), "needs wait:false"),
    ] {
        let mut extra = serde_json::json!({"until":{"wake_id":until}});
        if let Some(wait) = wait {
            extra["wait"] = wait.into();
        }
        let error = try_ask(&f, extra).await.unwrap_err().to_string();
        assert!(error.contains(why), "{until}: {error}");
    }
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .is_empty());
}

// PCD-03: the kernel clock is a wake source too; its firing closes the card.
#[tokio::test]
async fn async_popup_reconciles_cancelled_timer_condition_once() {
    let f = fixture("async-popup-cancelled-until-timer", true).await;
    let task = f.begin(&f.prompt_id);
    let token = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"completion timer","delay_ms":60_000}),
    )
    .await
    .unwrap()
    .payload;
    let source = timer["wake_id"].as_str().unwrap();
    let result = ask(&f, serde_json::json!({"until":{"wake_id":source}})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let cancelled = call(
        &f,
        &token,
        "chariox.events.cancel_wake",
        &task,
        serde_json::json!({"wake_id":source}),
    )
    .await
    .unwrap()
    .payload;
    assert_eq!(cancelled["settled"], true);
    assert!(
        !f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|card| card.id() == id),
        "cancelling a source must close its dependent card without ending the asking task"
    );
    for _ in 0..2 {
        f.runtime
            .tick_interaction_wakes(crate::session::unix_epoch_ms())
            .unwrap();
    }
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
    assert!(told[0]["reply"].as_str().unwrap().contains("cancelled"));
}

#[tokio::test]
async fn async_popup_reconciles_source_lost_before_first_occurrence_from_current_ledger() {
    let f = fixture("async-popup-lost-before-first-until", true).await;
    let task = f.begin(&f.prompt_id);
    let source = f.arm(&task, "wake-lost-before-first").unwrap();
    assert!(source.last_sequence.is_none());
    let result = ask(&f, serde_json::json!({"until":{"wake_id":source.id}})).await;
    let id = result["interaction_id"].as_str().unwrap();
    f.runtime
        .report_lost_wake(
            &source,
            crate::session::unix_epoch_ms(),
            "source disappeared before its first occurrence",
        )
        .unwrap();
    // Lost-source and restart paths can queue delivery with their pre-transition
    // snapshot. The completion condition must read the authoritative ledger.
    f.runtime.close_cards_following(&source);
    assert!(!f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|card| card.id() == id));
    for _ in 0..2 {
        f.runtime
            .tick_interaction_wakes(crate::session::unix_epoch_ms())
            .unwrap();
        f.runtime.close_cards_following(&source);
    }
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
    assert!(told[0]["reply"].as_str().unwrap().contains("lost"));
}

#[tokio::test]
async fn async_popup_reconciles_source_ended_during_card_registration() {
    let f = fixture("async-popup-until-registration-race", true).await;
    let task = f.begin(&f.prompt_id);
    let source = f.arm(&task, "wake-ended-before-register").unwrap();
    // Model the source ending after request_popup's initial live-source check,
    // but before the durable question is registered.
    f.runtime
        .cancel_wake_source(&source, &task.task_id, Some(&task.prompt_id))
        .unwrap();
    let card = crate::session::RuntimeInteraction::new(
        "registration-race-card",
        &f.agent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        None,
        "Wait for completion",
        vec![crate::session::RuntimeInteractionChoice::new(
            "cancel", "Cancel", "cancel", None,
        )],
        None,
        None,
        None,
    )
    .with_question_reply(crate::session::RuntimeInteractionCustomChoice::new(
        "reply",
        "Reply",
        None,
        Some(1),
        None,
    ))
    .closing_with_wake(source.id);
    f.runtime
        .arm_interaction_wake(&f.room, &f.agent, card)
        .unwrap();
    assert!(!f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|card| card.id() == "registration-race-card"));
    for _ in 0..2 {
        f.runtime
            .tick_interaction_wakes(crate::session::unix_epoch_ms())
            .unwrap();
    }
    let told = answers(&f, "registration-race-card");
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
}

#[tokio::test]
async fn async_popup_reconciles_recovered_card_with_already_cancelled_source() {
    let f = fixture("async-popup-until-recovered-cancel", true).await;
    let task = f.begin(&f.prompt_id);
    let source = f.arm(&task, "wake-cancelled-offline").unwrap();
    let result = ask(&f, serde_json::json!({"until":{"wake_id":source.id}})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let question = f.store().agent_wake(id).unwrap().unwrap();
    f.runtime.owned.pending_interactions.write().remove(id);
    // A durable cancellation while no process-local question source is attached.
    f.store()
        .agent_lifecycle(Operation::CancelWake {
            id: source.id,
            task: task.task_id,
            prompt: Some(task.prompt_id),
            pending: false,
        })
        .unwrap();
    let driver = f
        .runtime
        .owned
        .agent_wakes
        .drivers
        .get("interaction")
        .unwrap();
    assert_eq!(driver.recover(&question), Recovery::Reattached);
    for _ in 0..2 {
        f.runtime
            .tick_interaction_wakes(crate::session::unix_epoch_ms())
            .unwrap();
    }
    assert!(!f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|card| card.id() == id));
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
}

// PCD-03: the kernel clock is a wake source too; its firing closes the card.
#[tokio::test]
async fn async_popup_follows_a_timer_the_scheduler_fires() {
    let f = fixture("async-popup-until-timer", true).await;
    let task = f.begin(&f.prompt_id);
    let token = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"card timer","delay_ms":1_000}),
    )
    .await
    .unwrap()
    .payload;
    let wake_id = timer["wake_id"].as_str().unwrap().to_owned();
    let result = ask(&f, serde_json::json!({"until":{"wake_id":wake_id}})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let scheduler = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_agent_wake_scheduler().await })
    };
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if f.runtime
                .owned
                .session_store
                .get_session(&f.room)
                .unwrap()
                .active_interactions()
                .is_empty()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    scheduler.abort();
    assert!(closed.is_ok(), "the card closes when its timer fires");
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
}

/// MP-09: a managed kernel counts the unresolved cards as work. Answering one records that change after the
/// Room is updated; recording it while the Room store is still locked waited for the answerer itself, so the
/// kernel stopped heartbeating (found creating the Vault on a remote machine).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_a_card_on_a_managed_kernel_does_not_wait_for_itself() {
    let f = fixture("managed-answer", true).await;
    f.runtime
        .ensure_managed_activity_tracking("kernel-managed")
        .unwrap();
    let card = crate::session::RuntimeInteraction::new(
        "blocking-card",
        &f.agent,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Info,
        None,
        "Work needs this answer",
        vec![crate::session::RuntimeInteractionChoice::new(
            "continue", "Continue", "continue", None,
        )],
        None,
        None,
        None,
    );
    let receiver = f
        .runtime
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &f.room,
            card,
        )
        .await
        .unwrap();
    let runtime = f.runtime.clone();
    let room = f.room.clone();
    let (done, answered) = std::sync::mpsc::channel();
    // A wedge blocks its thread for good, so the answer runs on its own thread and the test waits with a deadline.
    std::thread::spawn(move || {
        let outcome = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(runtime.resolve_runtime_interaction(
                &room,
                "blocking-card",
                "continue",
                None,
            ));
        let _ = done.send(outcome.is_ok());
    });
    assert_eq!(
        answered.recv_timeout(Duration::from_secs(20)),
        Ok(true),
        "answering the card never finished"
    );
    assert_eq!(receiver.await.unwrap().reply.as_deref(), Some("continue"));
}

// MP-08 / MP-09 / MP-10 / MP-11: a page disappearing is not a verification result.
#[tokio::test]
async fn async_popup_browser_verification_requires_this_cards_positive_receipt() {
    let f = fixture("async-popup-verification-receipt", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap();
    let mut region = browser_region();
    region.verification = Some(crate::session::RuntimeInteractionBrowserVerification {
        challenge_id: "challenge-one".into(),
        url: "https://en.wikipedia.org/verify".into(),
        accepted_json_pointer: "/accepted".into(),
    });
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: region.clone(),
        }));
        sessions.restore_session(session);
    }
    assert!(f
        .runtime
        .close_browser_region_card(&f.room, id, "Browser element disappeared".into())
        .is_err());
    let proof = serde_json::json!({
        "card_id":id,"tab_id":region.tab_id,"document_id":region.document_id,"generation":region.generation,
        "verification_result":{"challenge_id":"challenge-one","request_id":"request-one","input_delivered":true,"http_status":200,"result":"accepted"}
    });
    for pointer in [
        "/card_id",
        "/tab_id",
        "/document_id",
        "/verification_result/challenge_id",
    ] {
        let mut foreign = proof.clone();
        *foreign.pointer_mut(pointer).unwrap() = "foreign".into();
        assert!(f
            .runtime
            .close_browser_region_card(&f.room, id, foreign.to_string())
            .is_err());
    }
    for replacement in [
        serde_json::json!({"challenge_id":"challenge-one","request_id":"request-one","input_delivered":true,"http_status":422,"result":"rejected"}),
        serde_json::json!({"challenge_id":"challenge-one","request_id":"request-one","input_delivered":false,"http_status":200,"result":"accepted"}),
    ] {
        let mut rejected = proof.clone();
        rejected["verification_result"] = replacement;
        assert!(f
            .runtime
            .close_browser_region_card(&f.room, id, rejected.to_string())
            .is_err());
    }
    assert!(answers(&f, id).is_empty());
    assert_eq!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .len(),
        1
    );
    f.runtime
        .close_browser_region_card(&f.room, id, proof.to_string())
        .unwrap();
    f.runtime
        .close_browser_region_card(&f.room, id, proof.to_string())
        .unwrap();
    let told = answers(&f, id);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["choice_id"], "condition_met");
}

#[tokio::test]
async fn async_popup_browser_verification_refuses_confirm_and_blocking_calls() {
    let f = fixture("async-popup-verification-shape", true).await;
    f.begin(&f.prompt_id);
    let view = serde_json::json!({"browser_region":{"tab_id":"tab","ref":"backend:42","verification":{"challenge_id":"one","url":"https://example.com/verify","accepted_json_pointer":"/accepted"}}});
    for extra in [
        serde_json::json!({"view":view}),
        serde_json::json!({"view":view,"wait":true,"choices":[{"id":"cancel","label":"Cancel","reply":"cancel"}]}),
    ] {
        let error = try_ask(&f, extra).await.unwrap_err().to_string();
        assert!(
            error.contains("verification cards require wait:false and only Cancel"),
            "{error}"
        );
    }
}

/// Row 655: an agent choice that only repeats the card's own Cancel under another id leaves ONE Cancel, and pressing it
/// is the definitive decline.
#[tokio::test]
async fn row655_a_cancel_choice_with_another_id_leaves_one_cancel() {
    let f = fixture("async-popup-one-cancel", true).await;
    f.begin(&f.prompt_id);
    let result = ask(
        &f,
        serde_json::json!({"choices":[
            {"id":"cancel_note","label":"Cancel","reply":"cancelled","style":"secondary"},
            {"id":"done","label":"Done","reply":"done"}
        ],"default_on_timeout":"cancel_note"}),
    )
    .await;
    let id = result["interaction_id"].as_str().unwrap();
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let card = session
        .active_interactions()
        .iter()
        .find(|card| card.id() == id)
        .unwrap();
    let cancels: Vec<_> = card
        .choices()
        .iter()
        .filter(|choice| choice.label().trim().eq_ignore_ascii_case("cancel"))
        .map(|choice| choice.id().to_owned())
        .collect();
    assert_eq!(
        cancels,
        vec!["cancel".to_owned()],
        "exactly one Cancel, the card's own"
    );
    assert!(card.choice("done").is_some());
    assert!(card.choice("cancel_note").is_none());
}

/// Row 655: a card whose element has no visible area (the empty crop) tells the agent so; a visible one adds nothing.
#[test]
fn row655_a_card_on_an_element_without_visible_area_tells_the_agent_it_is_not_open() {
    let mut region = browser_region();
    let visible = crate::session::RuntimeInteractionView {
        room_browser: None,
        browser_region: region.clone(),
    };
    assert_eq!(
        super::super::tool_dispatch::hidden_region_note(Some(&visible)),
        None
    );
    region.rect = crate::session::RuntimeInteractionBrowserRect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    let hidden = crate::session::RuntimeInteractionView {
        room_browser: None,
        browser_region: region,
    };
    let note = super::super::tool_dispatch::hidden_region_note(Some(&hidden)).unwrap();
    assert!(note.contains("not visible"));
    assert!(note.contains("Do not tell the person"));
    assert_eq!(super::super::tool_dispatch::hidden_region_note(None), None);
}

/// Rows 574 / 655: a plain browser card gives the person Done (the agent hears choice_id "done"); a card that closes
/// by itself on page text or a verification gets none, and an agent's own Done is never doubled.
#[test]
fn row574_a_plain_browser_card_gets_a_done_choice_and_a_self_closing_one_does_not() {
    let view = |done_text: Option<&str>| crate::transport::runtime_tools::RequestPopupViewArgs {
        room_environment_id: None,
        browser_region: crate::transport::runtime_tools::RequestPopupBrowserRegionArgs {
            tab_id: "tab-one".into(),
            reference: "backend:42".into(),
            verification: None,
            done_text: done_text.map(str::to_owned),
        },
    };
    let cancel = || {
        crate::session::RuntimeInteractionChoice::new(
            "cancel",
            "Cancel",
            "cancel",
            Some(crate::session::RuntimeInteractionChoiceStyle::Secondary),
        )
    };
    let ids = |choices: &[crate::session::RuntimeInteractionChoice]| {
        choices
            .iter()
            .map(|c| c.id().to_owned())
            .collect::<Vec<_>>()
    };
    let mut plain = vec![cancel()];
    super::super::tool_dispatch::add_person_done(Some(&view(None)), &mut plain);
    assert_eq!(ids(&plain), ["cancel", "done"]);
    assert_eq!(plain[1].label(), "Done");
    let mut waiting = vec![cancel()];
    super::super::tool_dispatch::add_person_done(Some(&view(Some("Signed in"))), &mut waiting);
    assert_eq!(
        ids(&waiting),
        ["cancel"],
        "a done_text card closes by itself"
    );
    let mut own = vec![
        crate::session::RuntimeInteractionChoice::new("finished", " done ", "finished", None),
        cancel(),
    ];
    super::super::tool_dispatch::add_person_done(Some(&view(None)), &mut own);
    assert_eq!(
        ids(&own),
        ["finished", "cancel"],
        "the agent's own Done is kept, not doubled"
    );
    let mut no_view = vec![cancel()];
    super::super::tool_dispatch::add_person_done(None, &mut no_view);
    assert_eq!(
        ids(&no_view),
        ["cancel"],
        "a question without a page gets no Done"
    );
}

/// Row 655 (one card per Tab, Mac 11-26): the agent's newer plain card on the same Tab replaces its open plain card
/// (the older one ends unavailable, so card and durable wake stay one record); a page-text, verification or
/// condition-bound card is never replaced.
#[tokio::test]
async fn row655_a_newer_card_on_the_same_tab_replaces_the_open_one_but_never_a_special_card() {
    let f = fixture("async-popup-one-card-per-tab", true).await;
    f.begin(&f.prompt_id);
    let first = seed_card(&f, browser_region()).await;
    let agent = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()[0]
        .agent_id()
        .unwrap()
        .to_owned();
    let request = |region: crate::session::RuntimeInteractionBrowserRegion| {
        crate::session::RuntimeInteraction::new(
            format!("interaction-new-{:x}", rand::random::<u64>()),
            &agent,
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Info,
            None,
            "Now type the code from the email".to_owned(),
            vec![crate::session::RuntimeInteractionChoice::new(
                "cancel", "Cancel", "cancel", None,
            )],
            None,
            None,
            None,
        )
        .with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: region,
        })
    };
    let replaced = f
        .runtime
        .one_card_per_tab(&f.room, &agent, &request(browser_region()))
        .unwrap();
    assert_eq!(
        replaced.as_deref(),
        Some(first.as_str()),
        "the open plain card on the Tab is replaced"
    );
    let open = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(
        open.active_interactions()
            .iter()
            .all(|card| card.id() != first),
        "the older card is closed"
    );
    let told = answers(&f, &first);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0]["status"], "unavailable");
    assert_eq!(
        told[0]["reply"],
        "Replaced by the agent's newer card on the same page"
    );
    // A page-text card on the Tab keeps its own lifecycle; so does a new request that waits for page text.
    let mut waiting = browser_region();
    waiting.done_text = Some("Signed in".into());
    let text_card = seed_card(&f, waiting.clone()).await;
    assert_eq!(
        f.runtime
            .one_card_per_tab(&f.room, &agent, &request(browser_region()))
            .unwrap(),
        None
    );
    assert_eq!(
        f.runtime
            .one_card_per_tab(&f.room, &agent, &request(waiting))
            .unwrap(),
        None
    );
    assert!(f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .any(|card| card.id() == text_card));
}

async fn seed_card(f: &Fixture, region: crate::session::RuntimeInteractionBrowserRegion) -> String {
    let id = ask(f, serde_json::json!({})).await["interaction_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut sessions = f.runtime.owned.session_store.write();
    let mut session = sessions.get_session(&f.room).unwrap();
    let card = session.remove_active_interaction(&id).unwrap();
    session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
        room_browser: None,
        browser_region: region,
    }));
    sessions.restore_session(session);
    id
}

#[tokio::test]
async fn taxonomy_question_both_answer_shapes_use_one_type_and_deliver_exact_free_text() {
    for (label, extra, fixed_count) in [
        ("taxonomy-question-choices", serde_json::json!({}), 2),
        (
            "taxonomy-question-text-only",
            serde_json::json!({"choices":[]}),
            1,
        ),
    ] {
        let f = fixture(label, true).await;
        f.begin(&f.prompt_id);
        let result = ask(&f, extra).await;
        let id = result["interaction_id"].as_str().unwrap();
        let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
        let card = session
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)
            .unwrap();
        assert_eq!(card.card_type(), "Question");
        assert_eq!(
            crate::session::runtime_card_class(card.card_type()),
            Some("person action or answer")
        );
        assert_eq!(card.choices().len(), fixed_count);
        let reply = card.custom_choice().expect("both shapes offer free text");
        answer_reply_through_router(
            &f,
            id,
            reply.id(),
            Some("Something else exactly"),
            "local",
            "owner-client",
        )
        .await
        .unwrap();
        assert_eq!(answers(&f, id)[0]["reply"], "Something else exactly");
        assert!(f
            .runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .is_empty());
    }
}

// Internal view-state mutation only; the A/B controller fixture proves admission/factory authority.
#[tokio::test]
async fn room_popup_observation_and_rebind_preserve_the_original_room_authority() {
    let f = fixture("room-popup-preserve-binding", true).await;
    f.begin(&f.prompt_id);
    let region = browser_region();
    let id = seed_card(&f, region.clone()).await;
    let authority = crate::session::RuntimeInteractionRoomBrowser {
        session_id: f.room.clone(),
        environment_id: "reserved-room-environment".into(),
    };
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(&id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: Some(authority.clone()),
            browser_region: region.clone(),
        }));
        sessions.restore_session(session);
    }
    let current_view = || {
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .iter()
            .find(|card| card.id() == id)
            .unwrap()
            .view()
            .unwrap()
            .clone()
    };
    let mut moved = region.clone();
    moved.rect.y += 1;
    f.runtime
        .owned
        .update_browser_region_card(&f.room, &id, &region, moved.clone())
        .unwrap();
    assert_eq!(current_view().room_browser.as_ref(), Some(&authority));
    assert_eq!(current_view().browser_region, moved);
    let mut navigated = moved.clone();
    navigated.document_id = "next-document".into();
    navigated.reference = "next-room-reference".into();
    navigated.generation += 1;
    f.runtime
        .owned
        .rebind_browser_region_card(&f.room, &id, &moved, navigated.clone())
        .unwrap();
    assert_eq!(current_view().room_browser.as_ref(), Some(&authority));
    assert_eq!(current_view().browser_region, navigated);
    let mut other_tab = navigated.clone();
    other_tab.tab_id = "another-tab".into();
    assert!(f
        .runtime
        .owned
        .rebind_browser_region_card(&f.room, &id, &navigated, other_tab)
        .is_err());
    assert_eq!(current_view().room_browser.as_ref(), Some(&authority));
    assert_eq!(current_view().browser_region, navigated);
}

/// Row 691: when a cold restart drops a sign-in popup's `window.opener`, the card watcher settles
/// immediately as `unavailable` with the plain restart guidance instead of retrying for 15 s or
/// rebinding to a dead popup.
#[tokio::test]
async fn row691_restarted_oauth_popup_card_settles_unavailable_immediately_with_plain_guidance() {
    let f = fixture("async-popup-row691-oauth-cold-restart", true).await;
    f.begin(&f.prompt_id);
    let result = ask(&f, serde_json::json!({})).await;
    let id = result["interaction_id"].as_str().unwrap().to_owned();
    {
        let mut sessions = f.runtime.owned.session_store.write();
        let mut session = sessions.get_session(&f.room).unwrap();
        let card = session.remove_active_interaction(&id).unwrap();
        session.add_interaction_fixture(card.with_view(crate::session::RuntimeInteractionView {
            room_browser: None,
            browser_region: browser_region(),
        }));
        sessions.restore_session(session);
    }
    let agent = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
    let user = f
        .runtime
        .provider_account_authority_owner_user_id(agent.owner_user_id());
    let root = std::env::temp_dir().join(format!(
        "chariox-row691-popup-{:032x}",
        rand::random::<u128>()
    ));
    std::fs::create_dir(&root).unwrap();
    let script = root.join("row691-controller.sh");
    std::fs::write(
        &script,
        r##"set -eu
while IFS= read -r request; do
 id=${request#*:}; id=${id%%,*}
 case "$request" in
  *'"method":"health"'*) printf '{"id":%s,"ok":true,"result":{"state":"ready","process_id":%s,"diagnostic_code":null}}\n' "$id" "$$" ;;
  *'"method":"host.protect"'*|*'"method":"host.revoke_subscriptions"'*|*'"method":"host.downloads.cleanup"'*|*'"method":"host.computer.retire"'*|*'"method":"host.browser.retire_input"'*) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  *'"release":true'*) printf '{"id":%s,"ok":true,"result":{"released":true}}\n' "$id" ;;
  *'"rebind":true'*) printf '{"id":%s,"ok":true,"result":{"state":"unavailable","reason":"The sign-in popup was interrupted by a restart. Start the sign-in again from the original page."}}\n' "$id" ;;
  *'"op":"popup_region"'*) printf '{"id":%s,"ok":true,"result":{"state":"condition_met","reason":"Browser restarted"}}\n' "$id" ;;
  *'"method":"shutdown"'*) printf '{"id":%s,"ok":true,"result":{"state":"stopped","process_id":null,"diagnostic_code":null}}\n' "$id"; exit 0 ;;
  *) printf '{"id":%s,"ok":true,"result":{"generation":2,"tabs":[]}}\n' "$id" ;;
 esac
done
"##,
    )
    .unwrap();
    f.runtime
        .owned
        .kernel_browser_host
        .install_fixture_backend(&user, &script, &root);
    f.runtime.resume_browser_region_cards();
    // Must settle immediately (well under the 15 s retry budget).
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let open = f
                .runtime
                .owned
                .session_store
                .get_session(&f.room)
                .unwrap()
                .active_interactions()
                .iter()
                .any(|card| card.id() == id);
            if !open {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "cold-restarted popup card must settle immediately without waiting 15 s"
    );
    let told = answers(&f, &id);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["status"], "unavailable", "{told:?}");
    assert!(told[0]["choice_id"].is_null(), "{told:?}");
    let reply = told[0]["reply"].as_str().unwrap_or("");
    assert!(
        reply.contains("interrupted by a restart") && reply.contains("Start the sign-in again"),
        "expected plain sign-in restart guidance, got: {told:?}"
    );
    f.runtime.shutdown_cleanup().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn row1295_reasking_across_popup_and_blocked_modes_keeps_all_question_cards_open() {
    let f = fixture("row1295-reask-cross-mode", true).await;
    let first_task = f.begin(&f.prompt_id);
    let first = ask(&f, serde_json::json!({"message": "First async question?"})).await;
    let first_id = first["interaction_id"].as_str().unwrap().to_owned();
    let prompt = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .clone();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settled = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settled, &prompt)
        .await
        .unwrap();
    assert_eq!(f.task(&first_task.task_id).state, ExecutionState::Waiting);

    // Next turn on the same agent asks a second async question: both cards stay open.
    {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
    }
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let second_prompt = session
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .id()
        .to_owned();
    let second_task = f.begin(&second_prompt);
    let second = ask(&f, serde_json::json!({"message": "Second async question?"})).await;
    let second_id = second["interaction_id"].as_str().unwrap().to_owned();

    let active: Vec<String> = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect();
    assert!(
        active.contains(&first_id) && active.contains(&second_id),
        "both async question cards must stay open independently: {active:?}"
    );
    assert_eq!(f.wake_state(&first_id), "running");

    // Cross-mode: calling chariox.events.blocked in a later turn keeps prior async cards open.
    let token = f
        .runtime
        .owned
        .provider_store
        .get_run(&f.run)
        .unwrap()
        .runtime_mcp_auth_token()
        .unwrap()
        .to_owned();
    let prompt2 = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .clone();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settled2 = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt2, &f.run, false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settled2, &prompt2)
        .await
        .unwrap();
    assert_eq!(f.task(&second_task.task_id).state, ExecutionState::Waiting);

    {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
    }
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let third_prompt = session
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .id()
        .to_owned();
    let third_task = f.begin(&third_prompt);
    call(
        &f,
        &token,
        "chariox.events.blocked",
        &third_task,
        serde_json::json!({"reason": "Blocked question alongside open async cards"}),
    )
    .await
    .unwrap();
    let active_after_blocked: Vec<String> = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect();
    assert!(
        active_after_blocked.contains(&first_id) && active_after_blocked.contains(&second_id),
        "events.blocked in a later turn must not close prior async question cards: {active_after_blocked:?}"
    );
    let blocked_card_id = active_after_blocked
        .iter()
        .find(|id| id.starts_with("work-blocked-"))
        .cloned()
        .expect("blocked question card is open");
    assert_eq!(f.wake_state(&second_id), "running");

    // Cross-mode reverse: calling request_popup(wait:false) in a later turn keeps prior
    // work-blocked-* question card open too.
    let prompt3 = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .clone();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let settled3 = f
        .runtime
        .owned
        .settle_agent_task(&f.room, &f.agent, &prompt3, &f.run, false)
        .unwrap();
    f.runtime
        .finish_agent_task_settlement(settled3, &prompt3)
        .await
        .unwrap();
    {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
    }
    let session = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    let fourth_prompt = session
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .id()
        .to_owned();
    f.begin(&fourth_prompt);
    let fourth = ask(
        &f,
        serde_json::json!({"message": "Fourth question alongside open blocked card"}),
    )
    .await;
    let fourth_id = fourth["interaction_id"].as_str().unwrap().to_owned();
    let active_after_fourth: Vec<String> = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect();
    for id in [&first_id, &second_id, &blocked_card_id, &fourth_id] {
        assert!(
            active_after_fourth.contains(id),
            "card {id} must stay open alongside newer question cards: {active_after_fourth:?}"
        );
    }
    assert_eq!(f.task(&third_task.task_id).state, ExecutionState::Blocked);
}

#[tokio::test]
async fn row1216_a_question_outlives_a_wait_deadline_turn_that_ends_without_reyielding() {
    let f = fixture("row1049-wait-end-answer", true).await;
    let task = f.begin(&f.prompt_id);
    // Question with no explicit timeout_sec: wait gets DEFAULT_WAIT_TIMEOUT_MS at Settle.
    let asked = ask(
        &f,
        serde_json::json!({"message": "Need answer before moving on"}),
    )
    .await;
    let id = asked["interaction_id"].as_str().unwrap().to_owned();
    let prompt = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .clone();
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    let Outcome::Settled { task: waiting, .. } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled");
    };
    assert_eq!(waiting.state, ExecutionState::Waiting);
    let deadline = waiting.wait.as_ref().unwrap().deadline_ms.unwrap();

    // Wait deadline elapses -> Sweep emits deadline_reached -> wake turn begins (new prompt id).
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now: deadline + 1,
            busy_recipients: vec![],
            vault_wait_recipients: vec![],
            held_work: vec![],
        })
        .unwrap();
    let wake_event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "deadline_reached")
        .expect("deadline_reached event");
    let wake_prompt_id = format!("agent-event-{}-{}", f.agent, wake_event.sequence);
    f.store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: wake_event.sequence,
            prompt: wake_prompt_id.clone(),
            target: None,
            run: Some(f.run.clone()),
            now: deadline + 2,
            work: None,
            through: wake_event.sequence,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: wake_event.sequence,
            state: "accepted".into(),
            now: deadline + 3,
        })
        .unwrap();
    f.begin(&wake_prompt_id);

    // Agent replies and finishes without re-yielding on the old question.
    let Outcome::Settled {
        task: finished,
        correction,
    } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: wake_prompt_id,
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: deadline + 4,
        })
        .unwrap()
    else {
        panic!("settled");
    };
    assert!(!correction);
    assert_eq!(
        finished.state,
        ExecutionState::Done,
        "finishing after a wait timeout must not re-trap in retain_question_wait"
    );
    f.runtime
        .finish_agent_task_settlement(Some((finished, correction)), &prompt)
        .await
        .unwrap();

    // Row 1216 (owner decision 12-16, docs/NOTIFICATION_CENTER_PLAN.md section 17.3): the end of
    // its wait is not the end of the person's card; only an answer, expiry or withdrawal is.
    assert_card_outlived_its_wait(&f, &id).await;
}

async fn assert_card_outlived_its_wait(f: &Fixture, id: &str) {
    assert!(
        f.runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_interactions()
            .iter()
            .any(|card| card.id() == id),
        "the question card stays open after its wait ended"
    );
    assert_eq!(f.wake_state(id), "running");
    answer_through_router(f, id, "local", "owner-client")
        .await
        .unwrap();
    let told = answers(f, id);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["reply"], "Exact reply: continue.");
}

#[tokio::test]
async fn row1216_a_question_outlives_a_turn_that_yields_on_another_source() {
    let f = fixture("row1049-wait-end-other-yield", true).await;
    let task = f.begin(&f.prompt_id);
    let asked = ask(&f, serde_json::json!({"message": "Old question"})).await;
    let id = asked["interaction_id"].as_str().unwrap().to_owned();
    let prompt = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .clone();
    let now = crate::session::unix_epoch_ms();
    let Outcome::Settled { task: waiting, .. } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: task.prompt_id.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .unwrap()
    else {
        panic!("settled");
    };
    let deadline = waiting.wait.as_ref().unwrap().deadline_ms.unwrap();
    f.store()
        .agent_lifecycle(Operation::Sweep {
            now: deadline + 1,
            busy_recipients: vec![],
            vault_wait_recipients: vec![],
            held_work: vec![],
        })
        .unwrap();
    let wake_event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "deadline_reached")
        .unwrap();
    let wake_prompt_id = format!("agent-event-{}-{}", f.agent, wake_event.sequence);
    f.store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: wake_event.sequence,
            prompt: wake_prompt_id.clone(),
            target: None,
            run: Some(f.run.clone()),
            now: deadline + 2,
            work: None,
            through: wake_event.sequence,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: wake_event.sequence,
            state: "accepted".into(),
            now: deadline + 3,
        })
        .unwrap();
    let resumed = f.begin(&wake_prompt_id);
    // Agent moves on to a new timer wait without including the old question registration.
    let mut timer = f.wake(&resumed, "next-timer");
    timer.kind = "timer".into();
    timer.state = "scheduled".into();
    timer.next_due_ms = Some(deadline + 60_000);
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: resumed.task_id.clone(),
            prompt: wake_prompt_id.clone(),
            wake: Box::new(timer),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: resumed.task_id.clone(),
            prompt: wake_prompt_id.clone(),
            registrations: vec!["completion-next-timer".into()],
            cursor: wake_event.sequence,
            deadline: Some(deadline + 120_000),
            reason: "waiting on timer instead".into(),
            now: deadline + 4,
        })
        .unwrap();
    let Outcome::Settled {
        task: moved_on,
        correction,
    } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: wake_prompt_id,
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: deadline + 5,
        })
        .unwrap()
    else {
        panic!("settled");
    };
    assert!(!correction);
    assert_eq!(moved_on.state, ExecutionState::Waiting);
    f.runtime
        .finish_agent_task_settlement(Some((moved_on, correction)), &prompt)
        .await
        .unwrap();

    // Row 1216: waiting on something else does not withdraw the person's card.
    assert_card_outlived_its_wait(&f, &id).await;
}

/// Row 1295: concurrent question cards raised by one agent across turns must stay independent and
/// remain open and answerable, including urgent (`level: "critical"`) question cards answered by
/// the person's delegated agent (local access grant or forwarded `on_behalf_of` gateway request).
#[tokio::test]
async fn row1295_concurrent_question_cards_from_one_agent_stay_independent_and_delegated_agent_can_answer(
) {
    let f = fixture("row1295-independent-cards", true).await;
    let first_task = f.begin(&f.prompt_id);
    let first = ask(
        &f,
        serde_json::json!({
            "title": "Duplex status",
            "message": "Did Miguel ring yet?",
            "level": "critical",
            "choices": [
                {"id": "not_yet", "label": "Not yet", "reply": "not_yet"},
                {"id": "rang", "label": "Rang", "reply": "rang"}
            ]
        }),
    )
    .await;
    let first_id = first["interaction_id"].as_str().unwrap().to_owned();

    async fn settle_turn(f: &Fixture) {
        let prompt = f
            .runtime
            .owned
            .session_store
            .get_session(&f.room)
            .unwrap()
            .active_prompt_for_agent(&f.agent)
            .unwrap()
            .clone();
        f.runtime
            .owned
            .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
            .unwrap();
        let settled = f
            .runtime
            .owned
            .settle_agent_task(&f.room, &f.agent, &prompt, &f.run, false)
            .unwrap();
        f.runtime
            .finish_agent_task_settlement(settled, &prompt)
            .await
            .unwrap();
    }
    settle_turn(&f).await;
    assert_eq!(f.task(&first_task.task_id).state, ExecutionState::Waiting);

    // Turn 2 raises a second independent question card.
    {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
    }
    let second_prompt = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .id()
        .to_owned();
    let second_task = f.begin(&second_prompt);
    let second = ask(
        &f,
        serde_json::json!({
            "title": "Card-type decision",
            "message": "Approve app_capacity_pause card type?",
            "choices": [{"id": "approve", "label": "Approve", "reply": "approve"}]
        }),
    )
    .await;
    let second_id = second["interaction_id"].as_str().unwrap().to_owned();
    settle_turn(&f).await;
    assert_eq!(f.task(&second_task.task_id).state, ExecutionState::Waiting);

    // Turn 3 raises a third independent question card.
    {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
    }
    let third_prompt = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_prompt_for_agent(&f.agent)
        .unwrap()
        .id()
        .to_owned();
    let _third_task = f.begin(&third_prompt);
    let third = ask(
        &f,
        serde_json::json!({
            "title": "Drill command",
            "message": "Start the drill runs now?",
            "choices": [{"id": "run", "label": "Run", "reply": "run"}]
        }),
    )
    .await;
    let third_id = third["interaction_id"].as_str().unwrap().to_owned();

    // All three cards must stay open and independent in active_interactions and owner card listing.
    let active: Vec<String> = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect();
    for id in [&first_id, &second_id, &third_id] {
        assert!(
            active.contains(id),
            "older open question card {id} must not be silently replaced: {active:?}"
        );
    }
    let owner = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let owner_cards = f.runtime.list_owner_interactions(&owner);
    for id in [&first_id, &second_id, &third_id] {
        let card = owner_cards
            .iter()
            .find(|card| card.interaction_id == *id)
            .unwrap_or_else(|| panic!("card {id} missing from owner listing: {owner_cards:?}"));
        assert_eq!(
            card.person_only, None,
            "agent question card {id} must be delegated-agent answerable (not person_only)"
        );
    }

    // Delegated agent (both via on_behalf_of gateway forward and via local access grant) must be
    // allowed to answer the older critical question card with "not_yet".
    let first_answer = crate::local::RespondToInteractionRequest {
        session_id: f.room.clone(),
        interaction_id: first_id.clone(),
        choice_id: "not_yet".into(),
        custom_reply: None,
        username: None,
        passkey: None,
        passkey_remember_minutes: None,
        files: None,
    };
    let first_request =
        crate::local::LocalDaemonRequest::RespondToInteraction(first_answer.clone());
    let on_behalf_of = crate::local::OnBehalfOf {
        origin_kernel: "kernel-mac".into(),
        origin_name: Some("Mac".into()),
        grant_id: "owner-grant-mac".into(),
        harness: "coordinator".into(),
        assistant: false,
        person_asked: false,
        owners_consent: None,
        agent_id: None,
    };
    f.runtime
        .authorize_on_behalf_of_request(&on_behalf_of, &first_request)
        .expect("delegated agent on_behalf_of must be allowed to answer critical question card");
    let grant = f.runtime.insert_access_grant_for_test(&f.room);
    f.runtime
        .authorize_external_request(&grant, &first_request)
        .expect("local access grant holder must be allowed to answer critical question card");

    let answerer = crate::runtime::command::KernelCaller {
        caller_id: grant.clone(),
        caller_kind: crate::runtime::command::KernelCallerKind::LocalClient,
        connection_class: Some(crate::local::KernelConnectionClass::ExternalAgent),
        user_id: Some(owner.clone()),
        ..crate::runtime::command::KernelCaller::default()
    };
    f.runtime
        .with_interaction_answerer(&answerer)
        .answer_terminal_runtime_interaction(
            &f.room,
            &first_id,
            "not_yet",
            None,
            Some(&owner),
            None,
            None,
            Some(crate::local::KernelConnectionClass::ExternalAgent),
        )
        .await
        .expect("delegated agent answer to first question card succeeds");

    let first_inbox: Vec<_> = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .filter(|e| e.source_id == first_id)
        .collect();
    assert!(
        first_inbox
            .iter()
            .any(|e| e.payload["public_answer"]["choice_id"] == "not_yet"),
        "answer to older card must arrive in the agent's inbox: {first_inbox:?}"
    );

    // Cards 2 and 3 remain open and independently answerable.
    for (id, choice) in [(&second_id, "approve"), (&third_id, "run")] {
        f.runtime
            .with_interaction_answerer(&answerer)
            .answer_terminal_runtime_interaction(
                &f.room,
                id,
                choice,
                None,
                Some(&owner),
                None,
                None,
                Some(crate::local::KernelConnectionClass::ExternalAgent),
            )
            .await
            .unwrap_or_else(|err| panic!("answering independent card {id} failed: {err}"));
        let inbox: Vec<_> = f
            .store()
            .agent_inbox(&f.room, &f.agent, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.source_id == *id)
            .collect();
        assert!(
            inbox
                .iter()
                .any(|e| e.payload["public_answer"]["choice_id"] == choice),
            "answer {choice} to card {id} must arrive in inbox: {inbox:?}"
        );
    }

    // Security boundary preserved: a Critical Permission card stays strictly person_only.
    let (perm_tx, _perm_rx) = tokio::sync::oneshot::channel();
    f.runtime
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                crate::session::RuntimeInteraction::new(
                    "row1295-critical-permission",
                    &f.agent,
                    crate::session::RuntimeInteractionKind::Permission,
                    crate::session::RuntimeInteractionLevel::Critical,
                    Some("Dangerous tool".into()),
                    "Confirm irreversible tool call",
                    vec![crate::session::RuntimeInteractionChoice::new(
                        "allow", "Allow", "allow", None,
                    )],
                    None,
                    Some(300),
                    None,
                ),
            ),
            &f.room,
            perm_tx,
            None,
            None,
            None,
        )
        .expect("critical permission registers");
    let perm_request = crate::local::LocalDaemonRequest::RespondToInteraction(
        crate::local::RespondToInteractionRequest {
            session_id: f.room.clone(),
            interaction_id: "row1295-critical-permission".into(),
            choice_id: "allow".into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        },
    );
    let perm_err = f
        .runtime
        .authorize_on_behalf_of_request(&on_behalf_of, &perm_request)
        .expect_err("Critical Permission card must remain person_only");
    assert_eq!(
        crate::runtime::kernel_access::Refusal::of(&perm_err),
        crate::runtime::kernel_access::Refusal::PersonCard
    );
}
