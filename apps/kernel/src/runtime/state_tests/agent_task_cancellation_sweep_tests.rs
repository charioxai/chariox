//! MP-08 / MP-09 / MP-10 / MP-11: a sweep re-cancels nothing for a cancelled task whose
//! resources are settled, so its writes do not grow with the cancelled tasks a room keeps.
use super::*;
use crate::durable_state::agent_lifecycle::{
    ExecutionState, Operation, Outcome, DELIVERY_TIMEOUT_MS,
};

/// Writer requests made by a second sweep over `cancelled` settled, cancelled turns.
async fn second_sweep_writes(cancelled: usize) -> u64 {
    let worktree = crate::test_support::TestWorktree::new("cancelled-sweep");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let store = &runtime.owned.durable_state_store;
    for i in 0..cancelled {
        let prompt = format!("turn-{i}");
        store
            .agent_lifecycle(Operation::Begin {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: agent.id().into(),
                prompt: prompt.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let Outcome::Task(task) = store
            .agent_lifecycle(Operation::EndFailedTurn {
                task: prompt.clone(),
                prompt,
                reason: "provider run failed".into(),
            })
            .unwrap()
        else {
            panic!("a failed turn ends its task")
        };
        assert_eq!(task.state, ExecutionState::Cancelled);
    }
    runtime.sweep_agent_lifecycle().await.unwrap();
    runtime.task_work_settled().await;
    for task in store.agent_tasks(Some(room.id()), None).unwrap() {
        assert!(store.agent_task_terminal_recorded(&task).unwrap());
    }
    let before = store.writer_requests_received();
    runtime.sweep_agent_lifecycle().await.unwrap();
    runtime.task_work_settled().await;
    store.writer_requests_received() - before
}

#[tokio::test]
async fn a_sweep_leaves_settled_cancelled_tasks_alone() {
    let few = second_sweep_writes(2).await;
    let many = second_sweep_writes(30).await;
    assert!(
        many <= few + 2,
        "a second sweep made {few} writes for 2 cancelled turns and {many} for 30"
    );
}

/// Row 2144: a first OpenCode start took 200 s, and the sweep ended the person's message meanwhile.
#[tokio::test]
async fn a_message_whose_provider_is_still_starting_is_not_ended_by_the_sweep() {
    use crate::provider::{LaunchProviderRequest, ProviderRunState};
    let worktree = crate::test_support::TestWorktree::new("starting-provider-sweep");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (room, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let run = app
        .providers_mut()
        .start_run_provider_only(
            LaunchProviderRequest::new(room.id(), "dev-stub", "default", "default", "low")
                .with_agent_id(agent.id()),
        )
        .unwrap()
        .run()
        .clone();
    assert_eq!(run.state(), ProviderRunState::Starting);
    let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state();
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: room.owner_user_id().into(),
            room: room.id().into(),
            agent: agent.id().into(),
            prompt: "first-message".into(),
            run: None,
            now: 1,
        })
        .unwrap();
    let state = || {
        store.agent_tasks(Some(room.id()), None).unwrap()[0]
            .state
            .clone()
    };

    runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(state(), ExecutionState::Working);

    // The provider is ready and the prompt is on its way to it.
    let ready = runtime
        .owned
        .provider_store
        .mark_run_running(run.id())
        .unwrap();
    runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(state(), ExecutionState::Working);

    // It never got there.
    runtime.owned.provider_store.write().insert_run_for_test(
        ready
            .clone()
            .with_ready_at_ms_for_test(ready.ready_at_ms() - DELIVERY_TIMEOUT_MS),
    );
    runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(state(), ExecutionState::Cancelled);
}
