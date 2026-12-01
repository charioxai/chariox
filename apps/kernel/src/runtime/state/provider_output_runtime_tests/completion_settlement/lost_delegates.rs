//! Row 790: a delegate bound to its child's task ends with that task, wherever the child lives.
//! A child that is gone or lost its task settles the delegation once; a running child stays open.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};

struct Placed {
    runtime: KernelRuntimeState,
    app: Arc<Mutex<DaemonApp>>,
    child_task: String,
    room: String,
    destination: String,
    parent: String,
    child: String,
    _worktree: crate::test_support::TestWorktree,
}

/// A parent whose task delegated to a child placed in another Room; the delegate is bound to the
/// child's running turn there.
async fn placed_child(label: &str) -> Placed {
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let (destination, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_alias("destination"))
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let parent_agent = runtime.owned.agent_store.get_agent(parent.id()).unwrap();
    let child = runtime
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(destination.id(), "dev-stub")
                .with_parent(&parent_agent),
        )
        .await
        .unwrap();
    let child_task = {
        let mut app = app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, destination.id(), child.id());
        app.prompt_owner_active_prompt_for_agent(destination.id(), child.id())
            .unwrap()
            .unwrap()
            .id()
            .to_owned()
    };
    let store = &runtime.owned.durable_state_store;
    let owner = session.owner_user_id().to_string();
    for (room, agent, prompt) in [
        (session.id(), parent.id(), "parent-task"),
        (destination.id(), child.id(), child_task.as_str()),
    ] {
        store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: room.into(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: None,
                now: 1,
            })
            .unwrap();
    }
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner,
            room: session.id().into(),
            agent: parent.id().into(),
            prompt: "parent-task".into(),
            run: None,
            id: "delegate".into(),
            kind: "delegate".into(),
            resource: Some(child.id().into()),
            now: 1,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "delegate".into(),
            accepted: true,
            resource: Some(child.id().into()),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::BindCrossRoomDelegate {
            parent_task: "parent-task".into(),
            child_task: child_task.clone(),
        })
        .unwrap();
    Placed {
        room: session.id().into(),
        destination: destination.id().into(),
        parent: parent.id().into(),
        child: child.id().into(),
        runtime,
        app,
        child_task,
        _worktree: worktree,
    }
}

impl Placed {
    fn delegate_status(&self) -> String {
        self.runtime
            .owned
            .durable_state_store
            .agent_task("parent-task")
            .unwrap()
            .unwrap()
            .obligations
            .iter()
            .find(|o| o.id == "delegate")
            .unwrap()
            .status
            .clone()
    }

    fn delegate_events(&self) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
        self.runtime
            .owned
            .durable_state_store
            .agent_inbox(&self.room, &self.parent, 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.source_id == self.child_task)
            .collect()
    }
}

impl Placed {
    /// The child's turn ends and its terminal is recorded in its own Room with `stored`; the
    /// parent's Room never hears of it before the child's Room ends and the parent sweeps.
    async fn finish_child_then_end_its_room(&self, success: bool, stored: serde_json::Value) {
        self.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
        assert_eq!(
            self.delegate_status(),
            "open",
            "a running child keeps its delegation open"
        );
        let run = self
            .app
            .lock()
            .await
            .providers()
            .get_run_for_agent(&self.destination, &self.child)
            .unwrap();
        self.runtime
            .owned
            .complete_local_prompt_without_advance(&self.destination, &self.child, Some(run.id()))
            .unwrap();
        let Outcome::Settled { task, .. } = self
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: self.destination.clone(),
                agent: self.child.clone(),
                prompt: self.child_task.clone(),
                run: run.id().into(),
                has_answer: true,
                cancelled: false,
                now: 2,
            })
            .unwrap()
        else {
            panic!("settled")
        };
        assert_eq!(task.state, ExecutionState::Done);
        // A receipt turn that finished this older wait stored its own answer here, which the
        // older prompt's history does not hold.
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::SourceOutcome {
                now: 3,
                public_answer: Some(stored),
                room: self.destination.clone(),
                source: self.child_task.clone(),
                occurrence: format!("task-terminal-{}", self.child_task),
                success,
            })
            .unwrap();
        self.runtime.end_session(&self.destination).await.unwrap();
        for _ in 0..2 {
            self.runtime.sweep_agent_lifecycle_for_test().await.unwrap();
        }
    }
}

#[tokio::test]
async fn the_sweep_settles_a_placed_childs_finished_task_as_done_after_its_room_ends() {
    let placed = placed_child("lost-delegate-placed-done").await;
    let stored = serde_json::json!({
        "task_id": placed.child_task,
        "agent_id": placed.child,
        "excerpt": "the receipt turn's answer",
    });
    placed
        .finish_child_then_end_its_room(true, stored.clone())
        .await;
    // A successful receipt settles once the parent reads it; a lost child would read "failed".
    assert_eq!(placed.delegate_status(), "settling");
    let events = placed.delegate_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0].occurrence_id,
        format!("task-terminal-{}", placed.child_task)
    );
    // The receipt is the child's recorded success and answer, not a loss or its history.
    assert_eq!(events[0].kind, "source_completed");
    let payload = &events[0].payload;
    assert_eq!(payload["success"], true, "{payload}");
    assert_eq!(payload["public_answer"], stored, "{payload}");
    // Replaying a rebuilt answer into the parent's Room keeps the first receipt.
    placed
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::SourceOutcome {
            now: 4,
            public_answer: Some(serde_json::json!({"excerpt": "rebuilt from history"})),
            room: placed.room.clone(),
            source: placed.child_task.clone(),
            occurrence: format!("task-terminal-{}", placed.child_task),
            success: true,
        })
        .unwrap();
    let events = placed.delegate_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["public_answer"], stored);
    assert_eq!(placed.delegate_status(), "settling");
}

#[tokio::test]
async fn a_placed_childs_recorded_failure_reaches_the_parent_after_its_room_ends() {
    let placed = placed_child("lost-delegate-placed-failed").await;
    let stored = serde_json::json!({
        "task_id": placed.child_task,
        "error": "the child's turn failed",
    });
    placed
        .finish_child_then_end_its_room(false, stored.clone())
        .await;
    assert_eq!(placed.delegate_status(), "failed");
    let events = placed.delegate_events();
    assert_eq!(events.len(), 1, "{events:?}");
    let payload = &events[0].payload;
    assert_eq!(payload["success"], false, "{payload}");
    assert_eq!(payload["public_answer"], stored, "{payload}");
}

#[tokio::test]
async fn a_delegate_whose_bound_task_is_gone_settles_once_as_lost() {
    let placed = placed_child("lost-delegate-task-gone").await;
    placed
        .runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Withdraw {
            task: placed.child_task.clone(),
        })
        .unwrap();
    for _ in 0..2 {
        placed
            .runtime
            .sweep_agent_lifecycle_for_test()
            .await
            .unwrap();
    }
    assert_eq!(placed.delegate_status(), "failed");
    assert_eq!(placed.delegate_events().len(), 1);
}

#[tokio::test]
async fn the_end_of_a_placed_childs_room_settles_its_bound_delegation_once() {
    let placed = placed_child("lost-delegate-room-ended").await;
    placed
        .runtime
        .end_session(&placed.destination)
        .await
        .unwrap();
    assert_eq!(placed.delegate_status(), "failed");
    let events = placed.delegate_events();
    assert_eq!(events.len(), 1, "{events:?}");
}

/// Row 790: the owner stops a parent whose delegate runs in another Room. The stop reaches the
/// child there; it was refused as a changed creator binding and left the child running.
#[tokio::test]
async fn stopping_a_parent_stops_its_child_placed_in_another_room() {
    let placed = placed_child("lost-delegate-placed-stop").await;
    let store = &placed.runtime.owned.durable_state_store;
    let owner = placed
        .runtime
        .owned
        .session_store
        .get_session(&placed.room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let parent = store.agent_task("parent-task").unwrap().unwrap();
    let Outcome::Task(cancelled) = store
        .agent_lifecycle(Operation::CancelTask {
            task: parent.task_id,
            owner,
            revision: parent.revision,
        })
        .unwrap()
    else {
        panic!("the parent's task is cancelled")
    };
    placed
        .runtime
        .cancel_agent_task_resources(&cancelled)
        .await
        .expect("the stop reaches the child in its own Room");
    let child = store
        .agent_tasks(Some(&placed.destination), Some(&placed.child))
        .unwrap()
        .into_iter()
        .find(|task| task.task_id == placed.child_task)
        .expect("the child keeps its task");
    assert_eq!(child.state, ExecutionState::Cancelled, "{child:?}");
}
