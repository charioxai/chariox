// Row 1530: a person who cancels an agent's timer or its whole work leaves it a notice for its next
// turn. "Delete finished agents" does not wait for that turn; a real unread message still counts.
use super::*;
use crate::durable_state::agent_lifecycle::{occurrence, AgentWake, ExecutionState, Operation};
use crate::local::{
    CancelAgentTaskRequest, CancelAgentWakeRequest, DeleteFinishedAgentsRequest,
    KernelConnectionClass,
};

const PROMPT: &str = "p-timer";
const WAKE: &str = "wake-timer";

/// croot -> cmid -> ctimer; ctimer armed a timer, its turn has ended.
struct Tree {
    world: World,
    attachment: String,
}

/// A request from the person's own terminal.
async fn person(world: &World, request: LocalDaemonRequest) -> LocalDaemonResponse {
    let mut command = KernelCommand::from_local_request("person", None, None, &request);
    command.caller.connection_class = Some(KernelConnectionClass::Terminal);
    world.router.dispatch(command, request).await.unwrap()
}

impl Tree {
    async fn new(label: &str, waits: bool) -> Self {
        let mut world = world(label).await;
        let (owner, store) = {
            let mut app = world.app.lock().await;
            let mut parent: Option<String> = None;
            for alias in ["croot", "cmid", "ctimer"] {
                let id = crate::app::KernelSessionService::new(&mut app)
                    .spawn_agent(CreateAgentRequest::new(&world.room, "dev-stub").with_alias(alias))
                    .unwrap()
                    .id()
                    .to_owned();
                if let Some(parent) = parent.replace(id.clone()) {
                    app.agents()
                        .set_parent_agent(&id, Some(crate::agent::AgentRef::local(parent)))
                        .unwrap();
                }
                world.ids.insert(alias, id);
            }
            let session = app.session_state_store().get_session(&world.room).unwrap();
            (
                session.owner_user_id().to_owned(),
                app.durable_state_store(),
            )
        };
        let agent = world.ids["ctimer"].clone();
        let now = crate::session::unix_epoch_ms();
        let registration = format!("completion-{WAKE}");
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id": WAKE, "task_id": PROMPT, "room_id": world.room, "agent_id": agent,
            "registration_id": registration, "kind": "timer", "label": "check later",
            "state": "scheduled", "created_at_ms": now, "verified_at_ms": now,
            "next_due_ms": now + 3_600_000, "interval_ms": null, "command": [],
            "match_text": null, "matched_at_ms": null, "pid": null, "exit_code": null,
            "fire_count": 0, "missed_fires": 0, "last_fired_at_ms": null,
            "last_sequence": null, "last_delivery": null, "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null, "alerted_sequence": null
        }))
        .unwrap();
        let mut turn = vec![
            Operation::Begin {
                owner,
                room: world.room.clone(),
                agent: agent.clone(),
                prompt: PROMPT.into(),
                run: Some("run-timer".into()),
                now,
            },
            Operation::CreateWake {
                task: PROMPT.into(),
                prompt: PROMPT.into(),
                wake,
            },
        ];
        if waits {
            turn.push(Operation::Yield {
                task: PROMPT.into(),
                prompt: PROMPT.into(),
                registrations: vec![registration],
                cursor: 0,
                deadline: Some(now + 3_600_000),
                reason: "Waiting for the timer".into(),
                now,
            });
        }
        turn.push(Operation::Settle {
            room: world.room.clone(),
            agent,
            prompt: PROMPT.into(),
            run: "run-timer".into(),
            has_answer: true,
            cancelled: false,
            now,
        });
        for operation in turn {
            store.agent_lifecycle(operation).unwrap();
        }
        let LocalDaemonResponse::SessionAttached { attachment } = person(
            &world,
            LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: world.room.clone(),
                client_id: "person".into(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            }),
        )
        .await
        else {
            panic!("attachment")
        };
        Self {
            attachment: attachment.id().to_owned(),
            world,
        }
    }

    async fn store(&self) -> crate::durable_state::DurableKernelStateStore {
        self.world.app.lock().await.durable_state_store()
    }

    /// The person's "delete finished agents" on the top agent: who goes, and who stays why.
    async fn cleanup(&self, dry_run: bool) -> (Vec<String>, Vec<(String, String)>) {
        let response = person(
            &self.world,
            LocalDaemonRequest::DeleteFinishedAgents(DeleteFinishedAgentsRequest {
                session_id: self.world.room.clone(),
                agent_id: self.world.ids["croot"].clone(),
                dry_run,
            }),
        )
        .await;
        let LocalDaemonResponse::FinishedAgentsDeleted { deleted, kept, .. } = response else {
            panic!("{response:?}")
        };
        (
            deleted
                .into_iter()
                .filter_map(|agent| agent.alias)
                .collect(),
            kept.into_iter()
                .filter_map(|agent| Some((agent.alias?, agent.reason)))
                .collect(),
        )
    }

    async fn kept_reason(&self) -> String {
        let (deleted, kept) = self.cleanup(true).await;
        assert!(deleted.is_empty(), "{deleted:?}");
        assert_eq!(kept.len(), 3, "{kept:?}");
        kept.into_iter()
            .find(|(alias, _)| alias == "ctimer")
            .unwrap()
            .1
    }

    /// The cancel leaves exactly its notice, for a turn that may never come. The kernel's own pass
    /// retires the timer's receipt in work it does not wait for, so this waits for the result.
    async fn assert_only_the_notice_is_open(&self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            self.world
                .router
                .runtime_state
                .sweep_agent_lifecycle_for_test()
                .await
                .unwrap();
            let open: Vec<_> = self
                .store()
                .await
                .agent_inbox(&self.world.room, &self.world.ids["ctimer"], 0)
                .unwrap()
                .into_iter()
                .filter(|event| event.state == "pending")
                .map(|event| event.kind)
                .collect();
            if open == ["work_cancelled"] {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "still open: {open:?}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn assert_all_deleted(&self) {
        let (mut deleted, kept) = self.cleanup(false).await;
        deleted.sort();
        assert_eq!(deleted, ["cmid", "croot", "ctimer"], "kept: {kept:?}");
        let app = self.world.app.lock().await;
        for alias in ["croot", "cmid", "ctimer"] {
            assert!(app.agents().get_agent(&self.world.ids[alias]).is_err());
        }
    }

    /// The agent above is told of cancelled work in a turn of its own and stays until that turn has
    /// ended. The cancelled agent does not wait for it.
    async fn assert_all_deleted_once_told(&self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut deleted = std::collections::BTreeSet::new();
        loop {
            let (gone, kept) = self.cleanup(false).await;
            deleted.extend(gone);
            assert!(deleted.contains("ctimer"), "kept: {kept:?}");
            if kept.is_empty() {
                break;
            }
            let told = self
                .store()
                .await
                .agent_inbox(&self.world.room, &self.world.ids["cmid"], 0)
                .unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "still kept: {kept:?}, inbox of cmid: {told:?}"
            );
            let runtime = &self.world.router.runtime_state;
            for alias in ["cmid", "croot"] {
                // Fails while the agent has no running turn yet.
                let _ = runtime
                    .end_agent_turn_for_tests(&self.world.room, &self.world.ids[alias], false)
                    .await;
            }
            runtime.sweep_agent_lifecycle_for_test().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            deleted.into_iter().collect::<Vec<_>>(),
            ["cmid", "croot", "ctimer"]
        );
    }

    async fn cancel_timer(&self) {
        person(
            &self.world,
            LocalDaemonRequest::CancelAgentWake(CancelAgentWakeRequest {
                session_id: self.world.room.clone(),
                attachment_id: self.attachment.clone(),
                wake_id: WAKE.into(),
            }),
        )
        .await;
    }
}

#[test]
fn finished_cleanup_deletes_an_agent_whose_timer_the_person_cancelled() {
    run_large_stack_async_test("cancel-notice-timer", || async {
        let tree = Tree::new("cancel-notice-timer", false).await;
        assert_eq!(tree.kept_reason().await, "scheduled wake");
        tree.cancel_timer().await;
        tree.assert_only_the_notice_is_open().await;
        tree.assert_all_deleted().await;
    });
}

#[test]
fn finished_cleanup_deletes_an_agent_whose_work_the_person_cancelled() {
    run_large_stack_async_test("cancel-notice-work", || async {
        let tree = Tree::new("cancel-notice-work", true).await;
        assert_eq!(tree.kept_reason().await, "unfinished task");
        let task = tree
            .store()
            .await
            .agent_tasks(Some(&tree.world.room), Some(&tree.world.ids["ctimer"]))
            .unwrap()
            .remove(0);
        assert_eq!(task.state, ExecutionState::Waiting);
        person(
            &tree.world,
            LocalDaemonRequest::CancelAgentTask(CancelAgentTaskRequest {
                session_id: tree.world.room.clone(),
                attachment_id: tree.attachment.clone(),
                task_id: task.task_id,
                revision: task.revision,
            }),
        )
        .await;
        tree.assert_only_the_notice_is_open().await;
        tree.assert_all_deleted_once_told().await;
    });
}

#[test]
fn finished_cleanup_keeps_an_agent_with_a_message_behind_a_cancel_notice() {
    run_large_stack_async_test("cancel-notice-message", || async {
        let tree = Tree::new("cancel-notice-message", false).await;
        tree.cancel_timer().await;
        // A message that is not urgent starts no turn, so it stays unread.
        tree.store()
            .await
            .agent_lifecycle(Operation::Occur(occurrence(
                &tree.world.room,
                &tree.world.ids["ctimer"],
                &tree.world.ids["peer"],
                "message-1",
                "message",
                serde_json::json!({"message": "please look at this"}),
            )))
            .unwrap();
        assert_eq!(tree.kept_reason().await, "pending inbox message");
    });
}
