// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Send across the turn boundary. The departing run has no live endpoint. The
//! replacement is a recording provider, so a second dispatch is observable.
use super::super::super::local_prompt_submission_owned_state::AFTER_ACTIVE_TURN_READ;
use super::super::super::prompt_dispatch::{
    AFTER_FIRST_LOCAL_ADMISSION_NONE, BEFORE_SECOND_LOCAL_ADMISSION,
};
use super::*;
use crate::durable_state::agent_lifecycle::{occurrence, Operation};

#[derive(Debug, Clone, Copy)]
enum Delivery {
    Queue,
    Steer,
    Urgent,
}

#[derive(Debug, Clone, Copy)]
enum When {
    BeforeCompletion,
    RunRetiredFirst,
    DuringHandoff,
    AfterRetirement,
}

#[tokio::test]
async fn row2885_before_completion() {
    exercise(When::BeforeCompletion).await;
}

#[tokio::test]
async fn row2885_queue_behind_a_turn_whose_run_has_already_retired() {
    send_at_boundary("claude", Delivery::Queue, When::RunRetiredFirst).await;
}

#[tokio::test]
async fn row2885_second_admission_falls_through_to_cold_launch_when_turn_and_run_vanish() {
    let root = crate::test_support::TestWorktree::new("prompt-dispatch-second-admission");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "orchard",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let room = session.id().to_string();
    let target = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let owned = runtime.owned.clone();

    let mut transient = crate::provider::RuntimeProviderRun::new(
        "transient",
        &LaunchProviderRequest::new(&room, "claude", "claude", "default", "model-a")
            .with_agent_id(&target),
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    transient.mark_running();

    {
        let owned = owned.clone();
        let room = room.clone();
        let target = target.clone();
        let attachment_id = attachment_id.clone();
        let transient = transient.clone();
        AFTER_FIRST_LOCAL_ADMISSION_NONE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .provider_store
                    .write()
                    .insert_run_for_test(transient.clone());
                owned.provider_run_projection.update(transient);
                let session = owned.session_store.get_session(&room).unwrap();
                let seed = PromptQueueItem::new(
                    "transient-seed",
                    &attachment_id,
                    &target,
                    "transient turn",
                    PromptStatus::Queued,
                );
                let outcome = owned
                    .prompt_state_owner
                    .submit_prepared_prompt(&session, seed, false)
                    .unwrap();
                assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));
            }));
        });
    }
    {
        let owned = owned.clone();
        let room = room.clone();
        let target = target.clone();
        BEFORE_SECOND_LOCAL_ADMISSION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .complete_local_prompt_without_advance(&room, &target, Some("transient"))
                    .unwrap()
                    .expect("transient turn ended");
                let ended = owned
                    .provider_store
                    .terminate_run_provider_only(&room, "transient")
                    .unwrap();
                owned
                    .clear_active_provider_run_session_pointer(&room, "transient")
                    .unwrap();
                owned.provider_run_projection.update(ended.into_run());
            }));
        });
    }

    let text = "PICK_QUINCES_SECOND_ADMISSION";
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "fruit-second",
                &attachment_id,
                &target,
                text,
                PromptStatus::Queued,
            )
            .with_durable_operation("op-second-admission", "fp-second-admission"),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("vanishing turn+run before second admission must fall through to cold launch");
    if let Some(dispatch) = submission.dispatch {
        runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
    }
    let fresh = owned
        .provider_store
        .get_run_for_agent(&room, &target)
        .expect("replacement run launched");
    assert_ne!(fresh.id(), "transient");
    assert_eq!(provider_inputs_containing(&runtime, text).len(), 1);
    owned
        .complete_local_prompt_without_advance(&room, &target, Some(fresh.id()))
        .unwrap()
        .expect("second turn ended");
    let session = owned.session_store.get_session(&room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, &target);
    assert!(active.is_none() && queue.is_empty());
    runtime
        .remove_terminated_provider_processes(vec![fresh.id().into()])
        .await;
}

#[tokio::test]
async fn row2885_queued_prompt_behind_retired_run_survives_restart_and_runs_once() {
    let root = crate::test_support::TestWorktree::new("prompt-handoff-restart");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "orchard",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let room = session.id().to_string();
    let target = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let mut run = crate::provider::RuntimeProviderRun::new(
        "departing",
        &LaunchProviderRequest::new(&room, "claude", "claude", "default", "model-a")
            .with_agent_id(&target),
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run.clone());
    let seed = PromptQueueItem::new(
        "seed",
        &attachment_id,
        &target,
        "plant seeds",
        PromptStatus::Queued,
    );
    let PromptSubmissionOutcome::Started { .. } = app
        .prompt_owner_submit_prepared_prompt(&room, seed, false)
        .unwrap()
    else {
        panic!("first turn did not start");
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let owned = &runtime.owned;

    // Retire the departing run while turn 1 is still active, then queue prompt 2.
    let ended = owned
        .provider_store
        .terminate_run_provider_only(&room, run.id())
        .unwrap();
    owned
        .clear_active_provider_run_session_pointer(&room, run.id())
        .unwrap();
    owned.provider_run_projection.update(ended.into_run());

    let text = "PICK_QUINCES_AFTER_RESTART";
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "fruit-restart",
                &attachment_id,
                &target,
                text,
                PromptStatus::Queued,
            )
            .with_durable_operation("op-quince-restart", "fp-quince-restart"),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("prompt 2 must queue behind active turn whose run retired");
    assert!(matches!(
        submission.outcome,
        PromptSubmissionOutcome::Queued { .. }
    ));
    assert!(provider_inputs_containing(&runtime, text).is_empty());

    // First turn completes, then the kernel restarts before promotion runs.
    owned
        .complete_local_prompt_without_advance(&room, &target, Some("departing"))
        .unwrap()
        .expect("first turn ended");
    drop(runtime);
    drop(app);

    let restarted_app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let restarted_runtime = owned_runtime_state(&restarted_app).await;
    let restored_session = restarted_runtime
        .owned
        .session_store
        .get_session(&room)
        .unwrap();
    let (active, queue) = restarted_runtime
        .owned
        .prompt_state_owner
        .state_parts(&restored_session, &target);
    assert!(active.is_none());
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].prompt(), text);

    restarted_runtime
        .advance_project_queued_prompt_after_settlement(&room, &target)
        .await
        .expect("queued prompt promoted after restart");
    let fresh = restarted_runtime
        .owned
        .provider_store
        .get_run_for_agent(&room, &target)
        .expect("fresh run launched after restart");
    assert_ne!(fresh.id(), "departing");
    assert_eq!(
        provider_inputs_containing(&restarted_runtime, text).len(),
        1
    );
    restarted_runtime
        .owned
        .complete_local_prompt_without_advance(&room, &target, Some(fresh.id()))
        .unwrap()
        .expect("restarted turn ended");
    let restored_session = restarted_runtime
        .owned
        .session_store
        .get_session(&room)
        .unwrap();
    let (active, queue) = restarted_runtime
        .owned
        .prompt_state_owner
        .state_parts(&restored_session, &target);
    assert!(active.is_none() && queue.is_empty());
    restarted_runtime
        .remove_terminated_provider_processes(vec![fresh.id().into()])
        .await;
}

#[tokio::test]
async fn row2885_after_retirement() {
    exercise(When::AfterRetirement).await;
}

#[tokio::test]
async fn row2885_steer_and_urgent_during_handoff() {
    for provider in ["claude", "codex", "antigravity"] {
        for send in [Delivery::Steer, Delivery::Urgent] {
            send_at_boundary(provider, send, When::DuringHandoff).await;
        }
    }
}

#[tokio::test]
async fn row2885_codex_queue_during_handoff() {
    send_at_boundary("codex", Delivery::Queue, When::DuringHandoff).await;
}

#[tokio::test]
async fn row2885_antigravity_queue_during_handoff() {
    send_at_boundary("antigravity", Delivery::Queue, When::DuringHandoff).await;
}

async fn exercise(when: When) {
    for provider in ["claude", "codex", "antigravity"] {
        for send in [Delivery::Steer, Delivery::Urgent, Delivery::Queue] {
            eprintln!("{provider} {send:?} {when:?}");
            send_at_boundary(provider, send, when).await;
        }
    }
}

async fn send_at_boundary(provider: &str, send: Delivery, when: When) {
    let root = crate::test_support::TestWorktree::new("prompt-handoff");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "orchard",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let room = session.id();
    let target = agent.id();
    let mut run = crate::provider::RuntimeProviderRun::new(
        "departing",
        &LaunchProviderRequest::new(room, provider, provider, "default", "model-a")
            .with_agent_id(target),
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run.clone());
    let item = |id: &str, text: &str| {
        PromptQueueItem::new(id, attachment.id(), target, text, PromptStatus::Queued)
    };
    let PromptSubmissionOutcome::Started { prompt: first } = app
        .prompt_owner_submit_prepared_prompt(room, item("seed", "plant seeds"), false)
        .unwrap()
    else {
        panic!("first turn did not start");
    };
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    let owned = &runtime.owned;
    let complete = {
        let (owned, room, target) = (owned.clone(), room.to_owned(), target.to_owned());
        move || {
            owned
                .complete_local_prompt_without_advance(&room, &target, Some("departing"))
                .unwrap()
                .expect("first turn ended");
        }
    };
    let retire = {
        let (owned, room) = (owned.clone(), room.to_owned());
        move || {
            let ended = owned
                .provider_store
                .terminate_run_provider_only(&room, run.id())
                .unwrap();
            owned
                .clear_active_provider_run_session_pointer(&room, run.id())
                .unwrap();
            owned.provider_run_projection.update(ended.into_run());
        }
    };
    let text = "PICK_QUINCES";
    let submit = async {
        if matches!(send, Delivery::Urgent) {
            let mut notice = occurrence(
                room,
                target,
                "peer",
                "fruit",
                "message",
                serde_json::json!({"message": text}),
            );
            notice.urgent = true;
            owned
                .durable_state_store
                .agent_lifecycle(Operation::Occur(notice))
                .unwrap();
            runtime.deliver_agent_inbox(room, target).await.unwrap();
            return;
        }
        if matches!(send, Delivery::Steer) {
            let result = runtime
                .steer_active_prompt(&crate::local::SteerActivePromptRequest {
                    session_id: room.into(),
                    attachment_id: attachment.id().into(),
                    target_agent_id: target.into(),
                    expected_active_prompt_id: first.id().into(),
                    require_exact_turn: false,
                    prompt: text.into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
            assert!(result.is_none(), "the old turn cannot take a steer");
        }
        let submission = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: room.into(),
                prompt: item("fruit", text),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .unwrap();
        if let Some(dispatch) = submission.dispatch {
            runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
        }
    };

    match (when, send) {
        (When::BeforeCompletion, Delivery::Queue) | (When::RunRetiredFirst, _) => {
            if matches!(when, When::RunRetiredFirst) {
                retire();
            }
            submit.await;
            assert!(provider_inputs_containing(&runtime, text).is_empty());
            complete();
            if matches!(when, When::BeforeCompletion) {
                retire();
            }
            runtime
                .advance_project_queued_prompt_after_settlement(room, target)
                .await
                .expect("promoted");
        }
        (When::BeforeCompletion, _) => {
            let lane = runtime.provider_runtime_lanes.acquire("departing").await;
            let mut submit = std::pin::pin!(submit);
            assert!(futures_util::poll!(&mut submit).is_pending());
            complete();
            retire();
            drop(lane);
            submit.await;
        }
        (When::DuringHandoff, Delivery::Queue) => {
            AFTER_ACTIVE_TURN_READ.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    complete();
                    retire();
                }))
            });
            submit.await;
        }
        (When::DuringHandoff, _) => {
            complete();
            AFTER_ACTIVE_TURN_READ.with(|hook| *hook.borrow_mut() = Some(Box::new(retire)));
            submit.await;
        }
        (When::AfterRetirement, _) => {
            complete();
            retire();
            submit.await;
        }
    }
    let fresh = owned
        .provider_store
        .get_run_for_agent(room, target)
        .expect("replacement run");
    assert_ne!(fresh.id(), "departing");
    assert_eq!(provider_inputs_containing(&runtime, text).len(), 1);
    owned
        .complete_local_prompt_without_advance(room, target, Some(fresh.id()))
        .unwrap()
        .expect("second turn ended");
    let session = owned.session_store.get_session(room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, target);
    assert!(
        active.is_none() && queue.is_empty(),
        "still busy or duplicated"
    );
    runtime
        .remove_terminated_provider_processes(vec![fresh.id().into()])
        .await;
}

struct RetiredTurnFixture {
    _root: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    room: String,
    target: String,
    attachment_id: String,
    agent: crate::agent::AgentInstance,
    first: PromptQueueItem,
}

async fn retired_turn_fixture(label: &str) -> RetiredTurnFixture {
    let root = crate::test_support::TestWorktree::new(label);
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "orchard",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let room = session.id().to_string();
    let target = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let mut run = crate::provider::RuntimeProviderRun::new(
        "departing",
        &LaunchProviderRequest::new(&room, "claude", "claude", "default", "model-a")
            .with_agent_id(&target),
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run);
    let first = PromptQueueItem::new(
        "seed",
        &attachment_id,
        &target,
        "first turn",
        PromptStatus::Queued,
    );
    let session = app.sessions().get_session(&room).unwrap();
    assert!(matches!(
        app.prompt_state_owner()
            .submit_prepared_prompt(&session, first.clone(), false)
            .unwrap(),
        PromptSubmissionOutcome::Started { .. }
    ));
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    RetiredTurnFixture {
        _root: root,
        runtime,
        room,
        target,
        attachment_id,
        agent,
        first,
    }
}

fn retire_departing_run(owned: &KernelRuntimeOwnedState, room: &str) {
    let ended = owned
        .provider_store
        .terminate_run_provider_only(room, "departing")
        .unwrap();
    owned
        .clear_active_provider_run_session_pointer(room, "departing")
        .unwrap();
    owned.provider_run_projection.update(ended.into_run());
}

#[tokio::test]
async fn row2885_after_active_turn_read_queues_behind_older_queued_message() {
    let fx = retired_turn_fixture("row2885-older-queued").await;
    let owned = fx.runtime.owned.clone();
    let session = owned.session_store.get_session(&fx.room).unwrap();
    assert!(matches!(
        owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "older",
                    &fx.attachment_id,
                    &fx.target,
                    "older waiting message",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap(),
        PromptSubmissionOutcome::Queued { .. }
    ));

    {
        let (owned, room, target) = (owned.clone(), fx.room.clone(), fx.target.clone());
        AFTER_ACTIVE_TURN_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .complete_local_prompt_without_advance(&room, &target, Some("departing"))
                    .unwrap()
                    .expect("seed turn ended");
                retire_departing_run(&owned, &room);
            }));
        });
    }

    let submission = owned
        .submit_local_prepared_prompt_with_queue_policy(
            &crate::app::KernelPreparedPromptSubmission {
                session_id: fx.room.clone(),
                prompt: PromptQueueItem::new(
                    "newer",
                    &fx.attachment_id,
                    &fx.target,
                    "newer message",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            },
            true,
        )
        .unwrap()
        .expect("must queue behind older queued message instead of returning None");
    assert!(matches!(
        submission.outcome,
        PromptSubmissionOutcome::Queued { ref prompt } if prompt.prompt() == "newer message"
    ));
    let session = owned.session_store.get_session(&fx.room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, &fx.target);
    assert!(active.is_none());
    let texts: Vec<&str> = queue.iter().map(PromptQueueItem::prompt).collect();
    assert_eq!(texts, vec!["older waiting message", "newer message"]);
}

#[tokio::test]
async fn row2885_after_active_turn_read_queues_or_refuses_busy_behind_held_ended_turn() {
    for allow_queue in [false, true] {
        let fx = retired_turn_fixture("row2885-held-ended-turn").await;
        let owned = fx.runtime.owned.clone();
        {
            let (owned, room, target, first) = (
                owned.clone(),
                fx.room.clone(),
                fx.target.clone(),
                fx.first.clone(),
            );
            AFTER_ACTIVE_TURN_READ.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    owned
                        .complete_local_prompt_without_advance(&room, &target, Some("departing"))
                        .unwrap()
                        .expect("seed turn ended");
                    retire_departing_run(&owned, &room);
                    owned.prompt_state_owner.hold_ended_turn(
                        &room,
                        &target,
                        Some(crate::durable_prompt_state::EndedTurnSettlement {
                            prompt: first,
                            provider_run_id: Some("departing".into()),
                            failure: None,
                            failed_thread: None,
                            provider_termination: None,
                            workflow_step: None,
                        }),
                    );
                }));
            });
        }

        let result = owned.submit_local_prepared_prompt_with_queue_policy(
            &crate::app::KernelPreparedPromptSubmission {
                session_id: fx.room.clone(),
                prompt: PromptQueueItem::new(
                    "after-held",
                    &fx.attachment_id,
                    &fx.target,
                    "message while ended turn is held",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            },
            allow_queue,
        );
        let session = owned.session_store.get_session(&fx.room).unwrap();
        let (active, queue) = owned.prompt_state_owner.state_parts(&session, &fx.target);
        assert!(active.is_none());
        if allow_queue {
            let submission = result
                .unwrap()
                .expect("must queue behind held ended turn instead of returning None");
            assert!(matches!(
                submission.outcome,
                PromptSubmissionOutcome::Queued { ref prompt }
                    if prompt.prompt() == "message while ended turn is held"
            ));
            let texts: Vec<&str> = queue.iter().map(PromptQueueItem::prompt).collect();
            assert_eq!(texts, vec!["message while ended turn is held"]);
        } else {
            let Err(err) = result else {
                panic!("non-queueable caller (e.g. sudo) must get busy error");
            };
            assert!(
                matches!(
                    err,
                    DaemonError::LocalTransport { ref message, .. }
                        if message == crate::runtime::prompt_state::TARGET_BUSY_MESSAGE
                ),
                "expected TARGET_BUSY_MESSAGE, got {err:?}"
            );
            assert!(queue.is_empty());
        }
    }
}

#[tokio::test]
async fn row2885_after_active_turn_read_preserves_order_against_second_message_during_launch() {
    let fx = retired_turn_fixture("row2885-order-during-launch").await;
    let owned = fx.runtime.owned.clone();
    let session = owned.session_store.get_session(&fx.room).unwrap();
    assert!(matches!(
        owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "older",
                    &fx.attachment_id,
                    &fx.target,
                    "older message",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap(),
        PromptSubmissionOutcome::Queued { .. }
    ));

    {
        let (owned, room, target) = (owned.clone(), fx.room.clone(), fx.target.clone());
        AFTER_ACTIVE_TURN_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .complete_local_prompt_without_advance(&room, &target, Some("departing"))
                    .unwrap()
                    .expect("seed turn ended");
                retire_departing_run(&owned, &room);
            }));
        });
    }

    let first_submission = fx
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: fx.room.clone(),
            prompt: PromptQueueItem::new(
                "msg-1",
                &fx.attachment_id,
                &fx.target,
                "first arriving message",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    assert!(matches!(
        first_submission.outcome,
        PromptSubmissionOutcome::Queued { ref prompt } if prompt.prompt() == "first arriving message"
    ));

    // A concurrent launch begins (`Starting` run) while a second message arrives.
    let starting = crate::provider::RuntimeProviderRun::new(
        "starting-replacement",
        &LaunchProviderRequest::new(&fx.room, "claude", "claude", "default", "model-a")
            .with_agent_id(&fx.target),
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    owned
        .provider_store
        .write()
        .insert_run_for_test(starting.clone());
    owned.provider_run_projection.update(starting);

    let second_submission = fx
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: fx.room.clone(),
            prompt: PromptQueueItem::new(
                "msg-2",
                &fx.attachment_id,
                &fx.target,
                "second arriving message",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .unwrap();
    assert!(matches!(
        second_submission.outcome,
        PromptSubmissionOutcome::Queued { ref prompt } if prompt.prompt() == "second arriving message"
    ));

    let session = owned.session_store.get_session(&fx.room).unwrap();
    let (_, queue) = owned.prompt_state_owner.state_parts(&session, &fx.target);
    let texts: Vec<&str> = queue.iter().map(PromptQueueItem::prompt).collect();
    assert_eq!(
        texts,
        vec![
            "older message",
            "first arriving message",
            "second arriving message",
        ]
    );
}

#[tokio::test]
async fn row2885_after_active_turn_read_queues_metaagent_event_instead_of_failing() {
    let fx = retired_turn_fixture("row2885-metaagent-event").await;
    let owned = fx.runtime.owned.clone();
    // Retire the departing run before the metaagent event checks for steer so it enters
    // `submit_local_prepared_prompt` with `active_prompt = Some` and `provider_run_id = None`.
    retire_departing_run(&owned, &fx.room);
    let session = owned.session_store.get_session(&fx.room).unwrap();
    assert!(matches!(
        owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    "older",
                    &fx.attachment_id,
                    &fx.target,
                    "older queued prompt",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap(),
        PromptSubmissionOutcome::Queued { .. }
    ));

    {
        let (owned, room, target) = (owned.clone(), fx.room.clone(), fx.target.clone());
        AFTER_ACTIVE_TURN_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .complete_local_prompt_without_advance(&room, &target, Some("departing"))
                    .unwrap()
                    .expect("seed turn ended");
            }));
        });
    }

    let _dispatches = owned.metaagent_event_prompt_for_metaagent(
        &fx.room,
        &fx.agent,
        "turn_completed",
        None,
        &fx.attachment_id,
        "Turn finished",
        "Summary",
        serde_json::json!({}),
        "test".to_string(),
    );

    let events = owned
        .metaagent_events
        .list(&fx.target, Some("turn_completed"), None, 10);
    assert_eq!(events.len(), 1);
    let record = &events[0];
    assert_eq!(
        record.prompt_delivery_status,
        crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Queued,
        "metaagent event must be queued, not failed (err={:?})",
        record.prompt_delivery_error
    );
    assert!(record.prompt_delivery_error.is_none());
    assert!(record.injected_prompt_id.is_some(), "event has prompt id");
    let session = owned.session_store.get_session(&fx.room).unwrap();
    let (_, queue) = owned.prompt_state_owner.state_parts(&session, &fx.target);
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0].prompt(), "older queued prompt");
    assert_eq!(queue[1].prompt(), "<metaagent-event/>");
    assert!(
        queue[1].hidden_system_context().contains("Turn finished"),
        "expected queued metaagent event hidden context, got {:?}",
        queue[1].hidden_system_context()
    );
}

#[tokio::test]
async fn row2885_idle_run_parked_during_turn_end_takes_message_once() {
    let root = crate::test_support::TestWorktree::new("row2885-parked-turn-end");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "orchard",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let room = session.id().to_string();
    let target = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    let owned = runtime.owned.clone();

    let first_text = "SEED_BEFORE_PARK";
    let first_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "seed-park",
                &attachment_id,
                &target,
                first_text,
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("seed turn admitted");
    if let Some(dispatch) = first_sub.dispatch {
        runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
    }
    let initial_run = owned
        .provider_store
        .get_run_for_agent(&room, &target)
        .expect("seed run live");
    let initial_run_id = initial_run.id().to_string();

    {
        let owned = owned.clone();
        let room = room.clone();
        let target = target.clone();
        let run_id = initial_run_id.clone();
        AFTER_ACTIVE_TURN_READ.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                owned
                    .complete_local_prompt_without_advance(&room, &target, Some(&run_id))
                    .unwrap()
                    .expect("seed turn ended");
                let parked = owned
                    .provider_store
                    .park_run_provider_only(&room, &run_id)
                    .unwrap();
                owned
                    .clear_active_provider_run_session_pointer(&room, &run_id)
                    .unwrap();
                owned.provider_run_projection.update(parked.into_run());
            }));
        });
    }

    let text = "PICK_QUINCES_PARKED_AT_TURN_END";
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "fruit-park-turn-end",
                &attachment_id,
                &target,
                text,
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("second prompt admitted when run parked at turn end");
    let dispatch = submission.dispatch.expect("dispatch returned");
    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("dispatch must resume or replace a run parked at turn end");

    assert_eq!(provider_inputs_containing(&runtime, text).len(), 1);
    let current_run = owned
        .provider_store
        .get_run_for_agent(&room, &target)
        .expect("run live after dispatch");
    owned
        .complete_local_prompt_without_advance(&room, &target, Some(current_run.id()))
        .unwrap()
        .expect("second turn ended");
    let session = owned.session_store.get_session(&room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, &target);
    assert!(active.is_none() && queue.is_empty());
    runtime
        .remove_terminated_provider_processes(vec![current_run.id().into()])
        .await;
}

#[tokio::test]
async fn row2885_idle_run_parked_between_admission_and_dispatch_takes_message_once() {
    let root = crate::test_support::TestWorktree::new("row2885-parked-before-dispatch");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, _) = KernelSessionService::new(&mut app)
        .create_session(root.session_request())
        .unwrap();
    let agent = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let sibling = KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_model("model-a"))
        .unwrap();
    let attachment = KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "orchard",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let room = session.id().to_string();
    let target = agent.id().to_string();
    let sibling_id = sibling.id().to_string();
    let attachment_id = attachment.id().to_string();
    let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
    let owned = runtime.owned.clone();

    let first_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "seed-park-2",
                &attachment_id,
                &target,
                "SEED_BEFORE_PARK_2",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("seed turn admitted");
    if let Some(dispatch) = first_sub.dispatch {
        runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
    }
    let initial_run = owned
        .provider_store
        .get_run_for_agent(&room, &target)
        .expect("seed run live");
    owned
        .complete_local_prompt_without_advance(&room, &target, Some(initial_run.id()))
        .unwrap()
        .expect("seed turn ended");

    let text = "PICK_QUINCES_PARKED_BEFORE_DISPATCH";
    let submission = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "fruit-park-before-dispatch",
                &attachment_id,
                &target,
                text,
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("second prompt admitted");
    let dispatch = submission.dispatch.expect("dispatch returned");

    // Idle sweep puts the run aside between admission and dispatch, while a sibling agent's
    // run is active in the same multi-agent Room.
    let sibling_sub = runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: room.clone(),
            prompt: PromptQueueItem::new(
                "sibling-seed",
                &attachment_id,
                &sibling_id,
                "SIBLING_STAY_RUNNING",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("sibling turn admitted");
    if let Some(sibling_dispatch) = sibling_sub.dispatch {
        runtime
            .enqueue_prompt_dispatch(&sibling_dispatch)
            .await
            .unwrap();
    }
    let sibling_run = owned
        .provider_store
        .get_run_for_agent(&room, &sibling_id)
        .expect("sibling run live");
    owned
        .complete_local_prompt_without_advance(&room, &sibling_id, Some(sibling_run.id()))
        .unwrap()
        .expect("sibling turn ended");
    assert_eq!(
        owned
            .provider_store
            .get_run(sibling_run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Running
    );

    let parked = owned
        .provider_store
        .park_run_provider_only(&room, initial_run.id())
        .unwrap();
    owned.provider_run_projection.update(parked.into_run());

    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("dispatch must handle a run parked before dispatch");

    assert_eq!(
        owned
            .provider_store
            .get_run(sibling_run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Running,
        "resuming a parked run for one agent must not park or terminate a sibling agent's run"
    );

    assert_eq!(provider_inputs_containing(&runtime, text).len(), 1);
    let current_run = owned
        .provider_store
        .get_run_for_agent(&room, &target)
        .expect("run live after dispatch");
    owned
        .complete_local_prompt_without_advance(&room, &target, Some(current_run.id()))
        .unwrap()
        .expect("second turn ended");
    let session = owned.session_store.get_session(&room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, &target);
    assert!(active.is_none() && queue.is_empty());
    runtime
        .remove_terminated_provider_processes(vec![
            current_run.id().into(),
            sibling_run.id().into(),
        ])
        .await;
}

#[tokio::test]
async fn row2885_run_ends_right_after_answer_before_queued_advance_takes_message_once() {
    let fx = retired_turn_fixture("row2885-ended-after-answer").await;
    let owned = fx.runtime.owned.clone();
    let text = "PICK_QUINCES_ENDED_AFTER_ANSWER";
    let queued_item = PromptQueueItem::new(
        "fruit-after-answer",
        &fx.attachment_id,
        &fx.target,
        text,
        PromptStatus::Queued,
    );
    let submission = fx
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: fx.room.clone(),
            prompt: queued_item,
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("second prompt queues behind active turn");
    let PromptSubmissionOutcome::Queued { prompt: queued } = submission.outcome else {
        panic!("expected queued outcome");
    };

    // Program ends right after its answer, before settlement calls queued advance.
    retire_departing_run(&owned, &fx.room);

    // Low-level queued-advance leaves Turn 2 deferred (started_next=None) so
    // provider_prompt_settlement_runtime runs Turn 1 post-settlement hooks before
    // promoting Turn 2 once via advance_project_queued_prompt_after_settlement.
    let completion = fx
        .runtime
        .complete_local_prompt_with_queued_advance_if_matches(
            &fx.room,
            &fx.target,
            Some("departing"),
            &queued,
            Some(fx.first.id()),
        )
        .await
        .expect("settlement must not fail when run ended right after answer")
        .expect("first turn must still complete when run ended right after answer");
    assert_eq!(completion.completion.completed.id(), fx.first.id());
    assert!(
        completion.completion.started_next.is_none(),
        "Turn 2 must not be promoted before Turn 1 post-settlement hooks run"
    );
    assert!(
        provider_inputs_containing(&fx.runtime, text).is_empty(),
        "Turn 2 must not be dispatched before post-settlement promotion"
    );

    let promoted = fx
        .runtime
        .advance_project_queued_prompt_after_settlement(&fx.room, &fx.target)
        .await
        .expect("post-settlement promotion launches replacement run once");
    assert_eq!(promoted.id(), queued.id());

    let fresh = owned
        .provider_store
        .get_run_for_agent(&fx.room, &fx.target)
        .expect("replacement run launched for queued message");
    assert_ne!(fresh.id(), "departing");
    assert_eq!(provider_inputs_containing(&fx.runtime, text).len(), 1);
    owned
        .complete_local_prompt_without_advance(&fx.room, &fx.target, Some(fresh.id()))
        .unwrap()
        .expect("second turn ended");
    let session = owned.session_store.get_session(&fx.room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, &fx.target);
    assert!(active.is_none() && queue.is_empty());
    fx.runtime
        .remove_terminated_provider_processes(vec![fresh.id().into()])
        .await;
}

#[tokio::test]
async fn row2885_run_ends_during_structured_dispatch_preparation_takes_message_once() {
    let fx = retired_turn_fixture("row2885-ended-during-prep").await;
    let owned = fx.runtime.owned.clone();
    owned
        .complete_local_prompt_without_advance(&fx.room, &fx.target, Some("departing"))
        .unwrap()
        .expect("seed turn ended");

    let text = "PICK_QUINCES_ENDED_DURING_PREP";
    let submission = fx
        .runtime
        .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
            session_id: fx.room.clone(),
            prompt: PromptQueueItem::new(
                "fruit-during-prep",
                &fx.attachment_id,
                &fx.target,
                text,
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .await
        .expect("second prompt admitted onto departing run");
    let dispatch = submission.dispatch.expect("dispatch returned");
    assert_eq!(dispatch.provider_run_id, "departing");

    // Hold the room barrier so structured dispatch pauses after dispatch_off_ended_run.
    let barrier = owned
        .room_secret_observations
        .barrier(&fx.room)
        .expect("room barrier")
        .write_owned()
        .await;
    let runtime_for_dispatch = fx.runtime.clone();
    let dispatch_handle = tokio::spawn(async move {
        runtime_for_dispatch
            .enqueue_prompt_dispatch(&dispatch)
            .await
    });
    // Wait until dispatch reaches the room barrier (after dispatch_off_ended_run passed).
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    retire_departing_run(&owned, &fx.room);
    drop(barrier);

    dispatch_handle
        .await
        .expect("dispatch task joined")
        .expect("dispatch must reroute when run ends during preparation");

    let fresh = owned
        .provider_store
        .get_run_for_agent(&fx.room, &fx.target)
        .expect("replacement run launched");
    assert_ne!(fresh.id(), "departing");
    assert_eq!(provider_inputs_containing(&fx.runtime, text).len(), 1);
    owned
        .complete_local_prompt_without_advance(&fx.room, &fx.target, Some(fresh.id()))
        .unwrap()
        .expect("second turn ended");
    let session = owned.session_store.get_session(&fx.room).unwrap();
    let (active, queue) = owned.prompt_state_owner.state_parts(&session, &fx.target);
    assert!(active.is_none() && queue.is_empty());
    assert!(
        owned.active_turns.get("departing").is_none(),
        "departing run must not leave a stale active_turns entry after preparation retry"
    );
    assert!(
        !owned.prompt_activity.read().contains_key("departing"),
        "departing run must not leave a stale prompt_activity entry after preparation retry"
    );
    fx.runtime
        .remove_terminated_provider_processes(vec![fresh.id().into()])
        .await;
}
