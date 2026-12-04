//! MP-08 / MP-09 / MP-10 / MP-11: ended tasks release the owner decision board.
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};

async fn blocked_tasks(
    f: &Fixture,
) -> Vec<crate::durable_state::agent_lifecycle::AgentTaskExecution> {
    let store = &f.state.owned.durable_state_store;
    let mut tasks = Vec::new();
    for index in 0..8 {
        let id = f.id(&format!("blocked-{index}"));
        store
            .agent_lifecycle(Operation::Begin {
                owner: DEFAULT_LOCAL_USER_ID.into(),
                room: f.session.clone(),
                agent: format!("agent-{index}"),
                prompt: id.clone(),
                run: None,
                now: 1,
            })
            .unwrap();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::BlockForQuestion {
                task: id.clone(),
                prompt: id,
                reason: "Owner decision required".into(),
                reply: None,
            })
            .unwrap()
        else {
            panic!()
        };
        f.state
            .ensure_task_owner_interaction(task.clone())
            .await
            .unwrap();
        tasks.push(task);
    }
    tasks
}

#[tokio::test]
async fn a12_cancelled_task_decisions_release_capacity_before_the_next_sweep() {
    let f = Fixture::with_room_tools();
    let tasks = blocked_tasks(&f).await;
    assert_eq!(f.active_ids().len(), 8);
    for task in tasks {
        f.state
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::CancelTask {
                task: task.task_id,
                owner: DEFAULT_LOCAL_USER_ID.into(),
                revision: task.revision,
            })
            .unwrap();
    }
    let receiver = f.register("new-owner-operation");
    assert!(
        receiver.is_ok(),
        "ended tasks must release capacity at admission: {:?}",
        receiver.err()
    );
    assert_eq!(f.active_ids(), vec![f.id("new-owner-operation")]);
}

#[tokio::test]
async fn a12_task_sweep_settles_ended_decisions() {
    let f = Fixture::with_room_tools();
    let mut tasks = blocked_tasks(&f).await;
    let task = tasks.remove(0);
    let store = &f.state.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::OwnerResponse {
            task: task.task_id.clone(),
            revision: task.blocked_revision,
            resume: false,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now: 2,
        })
        .unwrap();
    f.state.owned.sweep_kernel_operation_interactions(false);
    assert_eq!(
        f.active_ids().len(),
        7,
        "the ordinary interaction sweep must settle ended task cards"
    );
    assert!(!f.active_ids().iter().any(|id| id.contains(&task.task_id)));
}

#[tokio::test]
async fn a12_reblocked_task_replaces_its_card_without_cancelling_the_new_revision() {
    let f = Fixture::with_room_tools();
    let task = blocked_tasks(&f).await.remove(0);
    let old_card = format!("work-blocked-{}-{}", task.task_id, task.blocked_revision);
    let store = &f.state.owned.durable_state_store;
    let Outcome::Task(resumed) = store
        .agent_lifecycle(Operation::OwnerResponse {
            task: task.task_id.clone(),
            revision: task.blocked_revision,
            resume: true,
            initiator: crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
            now: 2,
        })
        .unwrap()
    else {
        panic!()
    };
    let prompt = resumed.pending_prompt_id.unwrap();
    store
        .agent_lifecycle(Operation::Begin {
            owner: DEFAULT_LOCAL_USER_ID.into(),
            room: f.session.clone(),
            agent: task.agent_id.clone(),
            prompt: prompt.clone(),
            run: None,
            now: 3,
        })
        .unwrap();
    let Outcome::Task(reblocked) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: task.task_id.clone(),
            prompt,
            reason: "A different owner decision is required".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!()
    };
    f.state
        .ensure_task_owner_interaction(reblocked.clone())
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(f.active_ids().len(), 8);
    assert!(!f.active_ids().contains(&old_card));
    assert!(f.active_ids().contains(&format!(
        "work-blocked-{}-{}",
        task.task_id, reblocked.blocked_revision
    )));
    let latest = store
        .agent_tasks(Some(&f.session), Some(&task.agent_id))
        .unwrap();
    assert_eq!(latest[0].state, reblocked.state);
    assert_eq!(latest[0].blocked_revision, reblocked.blocked_revision);
}

#[tokio::test]
async fn a12_task_end_withdraws_a_restart_restored_card_without_a_responder() {
    let f = Fixture::with_room_tools();
    let task = blocked_tasks(&f).await.remove(0);
    let card = format!("work-blocked-{}-{}", task.task_id, task.blocked_revision);
    f.state.owned.pending_interactions.write().remove(&card);
    let Outcome::Task(_cancelled) = f
        .state
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::CancelTask {
            task: task.task_id,
            owner: DEFAULT_LOCAL_USER_ID.into(),
            revision: task.revision,
        })
        .unwrap()
    else {
        panic!()
    };
    f.state
        .retract_stale_task_owner_interactions(&f.session)
        .await;
    assert_eq!(
        f.active_ids().len(),
        7,
        "the normal task-end projection must also withdraw restored metadata"
    );
    assert!(!f.active_ids().contains(&card));
}

#[tokio::test]
async fn a12_a_new_decision_supersedes_the_abandoned_card_of_its_subject() {
    let f = Fixture::new();
    let orphan = f.register("orphan").unwrap();
    f.state
        .owned
        .pending_interactions
        .write()
        .remove(&f.id("orphan"));
    drop(orphan);
    let mut receivers = Vec::new();
    for index in 0..8 {
        receivers.push(f.register(&format!("live-{index}")).unwrap());
    }
    assert_eq!(f.active_ids().len(), 9);
    receivers.push(f.register("orphan").unwrap());
    assert_eq!(
        f.active_ids().len(),
        9,
        "the new card replaces the abandoned one instead of joining it"
    );
    drop(receivers);
}

#[tokio::test]
async fn a12_many_pending_decisions_never_block_a_new_one() {
    let f = Fixture::new();
    let mut receivers = Vec::new();
    for index in 0..40 {
        receivers.push(f.register(&format!("pending-{index}")).unwrap());
    }
    let elevation = format!("sudo:{}:after-forty", f.session);
    receivers.push(
        f.state
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &f.session,
                DEFAULT_LOCAL_USER_ID,
                RuntimeInteraction::for_kernel_operation(
                    &elevation,
                    &elevation,
                    "Run one request with sudo",
                    "Owner elevation",
                    vec![
                        RuntimeInteractionChoice::new("refuse", "Refuse", "refuse", None),
                        RuntimeInteractionChoice::new("approve", "Approve", "approve", None)
                            .requiring_passkey(),
                    ],
                )
                .with_timeout_sec(900),
            )
            .await
            .unwrap(),
    );
    receivers.push(f.register("agent-after-forty").unwrap());
    assert_eq!(f.active_ids().len(), 42);
    drop(receivers);
}

#[tokio::test]
async fn owner_task_decision_is_removed_when_its_task_is_missing() {
    let f = Fixture::with_room_tools();
    let id = "work-blocked-deleted-task-1";
    let (sender, _receiver) = oneshot::channel();
    f.state
        .owned
        .register_runtime_interaction(
            crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                RuntimeInteraction::for_kernel_operation(
                    id,
                    id,
                    "Agent needs your action",
                    "Continue?",
                    vec![RuntimeInteractionChoice::new(
                        "cancel", "Cancel", "cancel", None,
                    )],
                ),
            ),
            &f.session,
            sender,
            Some(DEFAULT_LOCAL_USER_ID),
            None,
            None,
        )
        .unwrap();
    assert_eq!(f.active_ids(), vec![id]);
    f.state.owned.sweep_stale_task_owner_interactions().unwrap();
    assert!(
        f.active_ids().is_empty(),
        "an orphaned decision must disappear instead of staying above current work"
    );
}

#[tokio::test]
async fn owner_task_decision_restores_its_reply_channel_after_reload() {
    let f = Fixture::with_room_tools();
    let task = blocked_tasks(&f).await.remove(0);
    let id = format!("work-blocked-{}-{}", task.task_id, task.blocked_revision);
    f.state.owned.pending_interactions.write().remove(&id);
    f.state
        .ensure_task_owner_interaction(task.clone())
        .await
        .unwrap();
    f.state
        .owned
        .resolve_runtime_interaction(
            &f.session,
            &id,
            "stop",
            None,
            Some(DEFAULT_LOCAL_USER_ID),
            false,
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let tasks = f
                .state
                .owned
                .durable_state_store
                .agent_tasks(Some(&f.session), Some(&task.agent_id))
                .unwrap();
            if tasks[0].state == crate::durable_state::agent_lifecycle::ExecutionState::Cancelled {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the owner can answer the restored decision without a second Resume");
}

// A generic blocked task retains its work and recovery channel without generating UI.
#[tokio::test]
async fn a_generic_blocked_task_keeps_its_hidden_agent_and_retained_queued_work() {
    use crate::session::{PromptQueueItem, PromptStatus};
    let f = Fixture::with_room_tools();
    let agent = native_goal_agent(&f);
    let store = &f.state.owned.durable_state_store;
    let prompt = f.id("hidden-active");
    store
        .agent_lifecycle(Operation::Begin {
            owner: DEFAULT_LOCAL_USER_ID.into(),
            room: f.session.clone(),
            agent: agent.clone(),
            prompt: prompt.clone(),
            run: None,
            now: 1,
        })
        .unwrap();
    f.state
        .owned
        .session_store
        .mirror_agent_prompt_state(
            &f.session,
            &agent,
            Some(PromptQueueItem::new(
                prompt.clone(),
                "attachment",
                &agent,
                "work",
                PromptStatus::Running,
            )),
            std::collections::VecDeque::from([PromptQueueItem::new(
                f.id("hidden-queued"),
                "attachment",
                &agent,
                "more work",
                PromptStatus::Queued,
            )]),
        )
        .unwrap();
    f.state
        .owned
        .agent_store
        .set_agent_hidden(&agent, true)
        .unwrap();
    let Outcome::Task(blocked) = store
        .agent_lifecycle(Operation::Block {
            task: prompt.clone(),
            prompt,
            reason: "Owner decision required".into(),
        })
        .unwrap()
    else {
        panic!()
    };
    f.state
        .ensure_task_owner_interaction(blocked.clone())
        .await
        .unwrap();
    assert!(
        f.state
            .owned
            .agent_store
            .get_agent(&agent)
            .unwrap()
            .hidden(),
        "a generic blocked task never reveals the hidden agent"
    );
    let session = f.state.owned.session_store.get_session(&f.session).unwrap();
    assert!(session
        .active_interactions()
        .iter()
        .all(|interaction| interaction.card_type().is_empty() && !interaction.is_pane_status()));
    assert_eq!(
        store.agent_task(&blocked.task_id).unwrap().unwrap().state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked
    );
    assert_eq!(
        session
            .queued_prompts_for_agent(&agent)
            .map(|held| held.len()),
        Some(1),
        "the queued work is retained"
    );
}

#[tokio::test]
async fn taxonomy_a_genuine_task_question_keeps_its_card_reply_and_existing_authority_level() {
    let f = Fixture::with_room_tools();
    let task = blocked_tasks(&f).await.remove(0);
    let session = f.state.owned.session_store.get_session(&f.session).unwrap();
    let question = session
        .active_interactions()
        .iter()
        .find(|item| item.related_agent_id() == Some(task.agent_id.as_str()))
        .unwrap();
    assert_eq!(question.card_type(), "Question");
    assert!(!question.is_pane_status());
    assert_ne!(
        question.level(),
        crate::session::RuntimeInteractionLevel::Critical,
        "presentation must not change eligible parent authority to person-only"
    );
    assert_eq!(question.custom_choice().unwrap().id(), "reply");
    assert_eq!(
        f.state
            .owned
            .durable_state_store
            .agent_task(&task.task_id)
            .unwrap()
            .unwrap()
            .state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked
    );
}
