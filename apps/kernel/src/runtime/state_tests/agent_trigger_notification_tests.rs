// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt;
use super::workflow_notification_peers::VERSION;
use super::*;
use crate::local::{
    AgentTriggerSourceRequest, DeleteAgentTriggerRequest, DetachWorkflowNotificationRequest,
    ListWorkflowNotificationsRequest, LocalDaemonRequest,
    RegisterWorkflowNotificationSourceRequest, UpdateAgentTriggerRequest,
};
use crate::session::{
    AgentTriggerBusyPolicy, WorkflowNodeRun, WorkflowNodeRunStatus, WorkflowOutputPayload,
    WorkflowRun, WorkflowRunStatus,
};

/// A direct admission under a subscription nobody paused.
fn unpaused() -> super::agent_trigger_notification::NotificationHold<'static> {
    super::agent_trigger_notification::NotificationHold {
        subscription_id: "unpaused",
        occurrence_id: "unpaused",
        title: String::new(),
        source: String::new(),
    }
}

struct Rig {
    _root: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    active_prompt_id: String,
    run_id: String,
}

async fn rig() -> Rig {
    let (root, runtime, session_id, agent_id, attachment_id, active_prompt_id, run_id) =
        runtime_with_active_prompt().await;
    Rig {
        _root: root,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        run_id,
    }
}

impl Rig {
    /// A workflow whose one node is its exit; returns the workflow id.
    fn workflow_with_exit(&self, name: &str) -> String {
        let mut sessions = self.runtime.owned.session_store.write();
        let workflow = sessions
            .create_workflow(&self.session_id, Some(name.into()))
            .unwrap();
        let node = sessions
            .add_workflow_node(&self.session_id, workflow.id(), "agent")
            .unwrap();
        let mut session = sessions.get_session(&self.session_id).unwrap();
        session
            .workflow_mut(workflow.id())
            .unwrap()
            .node_mut(node.id())
            .unwrap()
            .set_can_complete_workflow_run(true);
        sessions.restore_session(session.clone());
        drop(sessions);
        self.runtime
            .owned
            .durable_state_store
            .persist_workflow_runtime_transition(&session, "agent notification rig")
            .unwrap();
        workflow.id().into()
    }

    fn register(&self, workflow: &str) -> String {
        let response = self
            .runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::RegisterWorkflowNotificationSource(
                    RegisterWorkflowNotificationSourceRequest {
                        session_id: self.session_id.clone(),
                        workflow_ref: workflow.into(),
                        exit_node_id: "exit-1".into(),
                        enabled: true,
                    },
                ),
                "local",
            )
            .unwrap();
        let LocalDaemonResponse::WorkflowNotificationSourceRegistered { source } = response else {
            panic!()
        };
        source.source_id
    }

    fn complete(&self, workflow: &str, run_id: &str, message: &str) {
        self.complete_with_invocation(workflow, run_id, message, None);
    }

    fn complete_with_invocation(
        &self,
        workflow: &str,
        run_id: &str,
        message: &str,
        invocation: Option<crate::session::WorkflowPublicationInvocationEnvelope>,
    ) {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap();
        let exit = session
            .workflow(workflow)
            .unwrap()
            .nodes()
            .iter()
            .find(|node| node.can_complete_workflow_run())
            .unwrap()
            .id()
            .to_owned();
        let node_run = format!("node-run-{run_id}");
        let mut run = WorkflowRun::new(
            run_id,
            workflow,
            "endpoint",
            "node",
            None,
            invocation,
            vec![WorkflowNodeRun::new(
                &node_run,
                exit,
                "agent",
                0,
                WorkflowNodeRunStatus::Completed,
            )],
            vec![],
        );
        run.set_invocation_context(0, None, None, 0, None);
        run.set_final_output(
            Some(WorkflowOutputPayload::new(message, vec![])),
            Some(true),
            None,
            Some(node_run),
        );
        run.set_status(WorkflowRunStatus::Completed);
        let mut session = session;
        session.create_workflow_run(run);
        self.runtime
            .owned
            .session_store
            .write()
            .restore_session(session.clone());
        self.runtime
            .owned
            .durable_state_store
            .persist_workflow_runtime_transition(&session, "agent notification rig run")
            .unwrap();
    }

    fn request(&self, source_id: &str) -> CreateAgentTriggerRequest {
        CreateAgentTriggerRequest {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            source: AgentTriggerSourceRequest::Notification {
                source: AgentTriggerNotificationSource::Workflow {
                    source_id: source_id.into(),
                },
                options: Vec::new(),
                once: false,
            },
            busy_policy: None,
            prompt: Some("Triage what the pipeline reports".into()),
        }
    }

    async fn pass(&self) {
        self.runtime.owned.route_workflow_notifications();
        self.runtime.route_agent_notifications().await;
        // Accepted occurrences are queued by the pass after the one that accepted them.
        self.runtime.owned.route_workflow_notifications();
        self.runtime.route_agent_notifications().await;
    }

    /// What the agent's inbox holds of its notifications.
    fn notification_inbox(&self) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
        self.runtime
            .owned
            .durable_state_store
            .agent_work_inbox(&self.session_id, &self.agent_id, 0, None)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "notification")
            .collect()
    }

    fn queued_prompts(&self) -> Vec<String> {
        let session = self
            .runtime
            .owned
            .session_snapshot(&self.session_id)
            .unwrap();
        let (_, queued) = self
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &self.agent_id);
        queued.iter().map(|p| p.prompt().to_owned()).collect()
    }

    fn subscriptions(&self) -> Vec<WorkflowNotificationSubscription> {
        self.runtime.agent_notification_subscriptions()
    }

    async fn trigger_on(&self, source_id: &str) -> String {
        let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = self
            .runtime
            .create_agent_trigger(self.request(source_id), "local")
            .await
            .unwrap()
        else {
            panic!()
        };
        trigger.id().into()
    }

    fn trigger_listening(&self, trigger_id: &str) -> bool {
        trigger_listening_in(
            &self
                .runtime
                .owned
                .session_snapshot(&self.session_id)
                .unwrap(),
            trigger_id,
        )
    }

    async fn set_source_enabled(&self, workflow: &str, enabled: bool) {
        let (result, _) = self
            .runtime
            .execute_workflow_request(
                LocalDaemonRequest::RegisterWorkflowNotificationSource(
                    RegisterWorkflowNotificationSourceRequest {
                        session_id: self.session_id.clone(),
                        workflow_ref: workflow.into(),
                        exit_node_id: "exit-1".into(),
                        enabled,
                    },
                ),
                "local".into(),
                None,
            )
            .await;
        result.unwrap();
    }
}

fn trigger_listening_in(session: &crate::session::RuntimeSession, trigger_id: &str) -> bool {
    match session
        .agent_triggers()
        .iter()
        .find(|t| t.id() == trigger_id)
        .unwrap()
        .source()
    {
        AgentTriggerSource::Notification {
            source_available, ..
        } => *source_available,
        other => panic!("not a notification trigger: {other:?}"),
    }
}

// MP-08 / MP-10: the trigger tells every client whether its source's kernel is reachable.
#[tokio::test]
async fn a_notification_trigger_follows_the_availability_of_its_remote_source() {
    let rig = rig().await;
    let source_id = "wf_source_remote";
    let trigger_id = rig
        .runtime
        .owned
        .session_store
        .write()
        .create_agent_notification_trigger(
            &rig.session_id,
            &rig.agent_id,
            "local",
            AgentTriggerNotificationSource::Workflow {
                source_id: source_id.into(),
            },
            "sub-remote".into(),
            "Studio pipeline".into(),
            None,
            crate::session::AgentTriggerBusyPolicy::Queue,
        )
        .unwrap()
        .id()
        .to_owned();
    let available_in = |session: &crate::session::RuntimeSession| {
        let trigger = session
            .agent_triggers()
            .iter()
            .find(|t| t.id() == trigger_id)
            .unwrap();
        match trigger.source() {
            AgentTriggerSource::Notification {
                source_available, ..
            } => *source_available,
            other => panic!("not a notification trigger: {other:?}"),
        }
    };
    let cache_available = || {
        rig.runtime
            .owned
            .durable_state_store
            .notify(NotificationOperation::Cache {
                owner: "local".into(),
                kernel: "other-home".into(),
                sources: vec![crate::local::WorkflowNotificationSourceSummary {
                    kind: crate::local::NotificationSourceKind::WorkflowExit,
                    source_id: source_id.into(),
                    kernel_id: "other-home".into(),
                    session_id: "other-session".into(),
                    workflow_id: "other-workflow".into(),
                    exit_node_id: "exit".into(),
                    exit_ordinal: 1,
                    name: "Studio pipeline".into(),
                    display_name: "Studio pipeline".into(),
                    available: true,
                    options: Vec::new(),
                }],
            })
            .unwrap();
        rig.runtime
            .sync_agent_notification_trigger_availability()
            .unwrap();
        available_in(&rig.runtime.owned.session_snapshot(&rig.session_id).unwrap())
    };
    assert!(
        cache_available(),
        "an available source leaves the trigger available"
    );
    // The inventory refresh that finds no source kernel marks every cached source offline.
    rig.runtime
        .refresh_notification_sources_from_inventory("local", false)
        .await
        .unwrap();
    assert!(
        !available_in(&rig.runtime.owned.session_snapshot(&rig.session_id).unwrap()),
        "a source whose kernel is offline marks the trigger unavailable"
    );
    assert!(cache_available(), "the trigger recovers with its source");
}

// MP-08 / MP-10 (VS-S2-2): every occurrence is queued, none coalesced.
#[tokio::test]
async fn an_agent_notification_trigger_queues_every_occurrence() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);

    let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = rig
        .runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(trigger.busy_policy(), AgentTriggerBusyPolicy::Queue);
    assert!(matches!(
        trigger.source(),
        AgentTriggerSource::Notification { display_name, .. } if display_name == "pipeline"
    ));
    let set_mode = |mode| UpdateAgentTriggerRequest {
        session_id: rig.session_id.clone(),
        trigger_id: trigger.id().into(),
        busy_policy: Some(mode),
        prompt: None,
        enabled: None,
        new_key: false,
        visitor_access: None,
    };
    let LocalDaemonResponse::AgentTriggerUpdated {
        trigger: steering, ..
    } = rig
        .runtime
        .update_agent_trigger(set_mode(AgentTriggerBusyPolicy::Steer), "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(steering.busy_policy(), AgentTriggerBusyPolicy::Steer);
    rig.runtime
        .update_agent_trigger(set_mode(AgentTriggerBusyPolicy::Queue), "local")
        .await
        .unwrap();

    // The agent is busy: three exits wait as one prompt, one turn.
    for n in 0..3 {
        rig.complete(
            &workflow,
            &format!("run-{n}"),
            &format!("release {n} approved"),
        );
    }
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    let text = &queued[0];
    assert!(
        text.starts_with("Triage what the pipeline reports\n\n3 new messages:"),
        "{text}"
    );
    assert!(!text.contains("chariox-trigger-input"), "{text}");
    // Each occurrence keeps its own inbox row, named in the one prompt.
    let inbox = rig.notification_inbox();
    assert_eq!(inbox.len(), 3, "{inbox:?}");
    for (n, event) in inbox.iter().enumerate() {
        assert_eq!(event.state, "accepted");
        assert!(event
            .payload
            .to_string()
            .contains(&format!("release {n} approved")));
        assert!(
            text.contains(&format!(
                "- release {n} approved (from pipeline), inbox event {}",
                event.sequence
            )),
            "{text}"
        );
    }
    assert!(
        text.ends_with(&format!(
            "Read them with chariox.events.inbox after {}, then chariox.events.ack each one you handled.",
            inbox[0].sequence - 1
        )),
        "{text}"
    );
    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    assert_eq!(session.agent_triggers()[0].fired(), 1);
    assert_eq!(session.agent_triggers()[0].coalesced(), 2);
    // Settled receipts are not delivered twice, and the prompt names each once.
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0].matches("inbox event").count(), 3, "{}", queued[0]);
}

#[tokio::test]
async fn a_busy_agent_gets_one_prompt_for_distinct_notification_sources() {
    let rig = rig().await;
    let first = rig.workflow_with_exit("first-pipeline");
    let second = rig.workflow_with_exit("second-pipeline");
    rig.trigger_on(&rig.register(&first)).await;
    rig.trigger_on(&rig.register(&second)).await;

    rig.complete(&first, "first-run", "first release");
    rig.complete(&second, "second-run", "second release");
    rig.pass().await;

    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    let inbox = rig.notification_inbox();
    assert_eq!(inbox.len(), 2);
    for event in inbox {
        let arrival = event.arrived_at_ms.expect("the inbox stamps arrival");
        assert!(queued[0].contains(&format!(
            "inbox event {}{}",
            event.sequence,
            super::super::agent_inbox_wake_text::arrival_suffix(Some(arrival)),
        )));
    }
}

#[tokio::test]
async fn promoting_a_notification_batches_pending_inbox_wakes_with_the_same_receipt_boundary() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};

    let rig = rig().await;
    let source = rig.workflow_with_exit("pipeline");
    rig.trigger_on(&rig.register(&source)).await;
    rig.complete(&source, "release-run", "release approved");
    rig.pass().await;
    let store = &rig.runtime.owned.durable_state_store;
    let Outcome::Event(peer_event) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &rig.session_id,
            &rig.agent_id,
            "peer",
            "finished",
            "peer_event",
            serde_json::json!({}),
        )))
        .unwrap()
    else {
        panic!("peer completion did not reach the inbox");
    };
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1);
    assert!(!queued[0].contains("peer event"));
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    rig.runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &rig.agent_id)
        .unwrap();
    let dispatch = rig
        .runtime
        .owned
        .advance_next_queued_prompt_dispatch(&rig.session_id, &rig.agent_id, &rig.run_id)
        .unwrap()
        .expect("the queued notification starts after the busy turn");

    assert!(
        dispatch.prompt.contains("2 new messages:"),
        "{}",
        dispatch.prompt
    );
    assert!(
        dispatch.prompt.contains("release approved"),
        "{}",
        dispatch.prompt
    );
    assert!(dispatch.prompt.contains(&format!(
        "peer event (from peer), inbox event {}",
        peer_event.sequence
    )));
    let delivered = store
        .agent_events_for_prompt(&rig.session_id, &rig.agent_id, &dispatch.prompt_id)
        .unwrap();
    assert_eq!(delivered.len(), 1, "{delivered:?}");
    assert_eq!(delivered[0].sequence, peer_event.sequence);
    assert_eq!(delivered[0].state, "submitting");
}

const EDITED_NOTIFICATION: &str = "Summarize only; do not deploy.";

/// A queue-mode notification waits behind the busy turn and its person changes the text.
async fn edited_queued_notification(rig: &Rig) {
    let source = rig.workflow_with_exit("pipeline");
    rig.trigger_on(&rig.register(&source)).await;
    rig.complete(&source, "release-run", "release approved");
    rig.pass().await;
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let queued = rig
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&session, &rig.agent_id)
        .expect("the notification waits behind the busy turn");
    rig.runtime
        .owned
        .update_queued_prompt(
            &rig.session_id,
            &rig.agent_id,
            &rig.attachment_id,
            queued.id(),
            EDITED_NOTIFICATION,
            None,
        )
        .unwrap();
}

/// The person's words for a waiting notification are theirs: a wake that arrives before it starts
/// is not added to it, and it reaches the provider as written.
#[tokio::test]
async fn a_persons_edit_of_a_queued_notification_survives_a_pending_wake() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};

    let rig = rig().await;
    edited_queued_notification(&rig).await;
    let store = &rig.runtime.owned.durable_state_store;
    let Outcome::Event(peer_event) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            &rig.session_id,
            &rig.agent_id,
            "peer",
            "finished",
            "peer_event",
            serde_json::json!({}),
        )))
        .unwrap()
    else {
        panic!("peer completion did not reach the inbox");
    };
    let session = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    rig.runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &rig.agent_id)
        .unwrap();
    let dispatch = rig
        .runtime
        .owned
        .advance_next_queued_prompt_dispatch(&rig.session_id, &rig.agent_id, &rig.run_id)
        .unwrap()
        .expect("the edited notification starts after the busy turn");
    assert_eq!(dispatch.prompt, EDITED_NOTIFICATION);
    let delivered = store
        .agent_events_for_prompt(&rig.session_id, &rig.agent_id, &dispatch.prompt_id)
        .unwrap();
    assert!(
        delivered
            .iter()
            .all(|row| row.sequence != peer_event.sequence),
        "the wake waits for a turn of its own: {delivered:?}"
    );
}

/// A later occurrence does not rewrite the edited prompt: it queues a turn of its own.
#[tokio::test]
async fn a_persons_edit_of_a_queued_notification_survives_a_later_occurrence() {
    let rig = rig().await;
    edited_queued_notification(&rig).await;
    let other = rig.workflow_with_exit("pipeline-b");
    rig.trigger_on(&rig.register(&other)).await;
    rig.complete(&other, "other-run", "other finished");
    rig.pass().await;
    let waiting = rig.queued_prompts();
    assert_eq!(waiting.len(), 2, "{waiting:?}");
    assert_eq!(waiting[0], EDITED_NOTIFICATION);
    assert!(waiting[1].contains("other finished"), "{waiting:?}");
}

/// A busy turn ends with a notification queued and a timer wake pending for a parked task: the
/// promotion resumes the task, and the task's wait row ends with it.
#[tokio::test]
async fn a_completion_promotion_with_a_timer_wake_ends_the_wait_row_of_the_task_it_resumes() {
    use super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config;
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (_root, runtime, session_id, agent_id, attachment_id, active_prompt_id, run_id) =
        runtime_with_active_prompt_and_config(config, &[]).await;
    let rig = Rig {
        _root,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        run_id,
    };
    let store = &rig.runtime.owned.durable_state_store;
    let parked = "parked-timer";
    let now = crate::session::unix_epoch_ms();
    let apply = |operation| store.agent_lifecycle(operation).unwrap();
    apply(Operation::Begin {
        owner: "local".into(),
        room: rig.session_id.clone(),
        agent: rig.agent_id.clone(),
        prompt: parked.into(),
        run: Some(rig.run_id.clone()),
        now,
    });
    let registration = "completion-timer-a".to_string();
    let wake = serde_json::from_value(serde_json::json!({
        "id": "timer-a", "task_id": parked, "room_id": rig.session_id, "agent_id": rig.agent_id,
        "registration_id": registration, "kind": "timer", "label": "timer-a", "state": "scheduled",
        "created_at_ms": now, "verified_at_ms": now, "next_due_ms": now + 1_000,
        "command": [], "fire_count": 0, "missed_fires": 0,
    }))
    .unwrap();
    apply(Operation::CreateWake {
        task: parked.into(),
        prompt: parked.into(),
        wake,
    });
    apply(Operation::Yield {
        task: parked.into(),
        prompt: parked.into(),
        registrations: vec![registration],
        cursor: 0,
        deadline: Some(now + 60_000),
        reason: "wait for the timer".into(),
        now,
    });
    apply(Operation::Settle {
        room: rig.session_id.clone(),
        agent: rig.agent_id.clone(),
        prompt: parked.into(),
        run: rig.run_id.clone(),
        has_answer: true,
        cancelled: false,
        now,
    });
    let task = store.agent_task(parked).unwrap().unwrap();
    assert_eq!(task.state, ExecutionState::Waiting);
    rig.runtime.owned.record_wait_started(&task);
    let wait_rows = || -> Vec<serde_json::Value> {
        rig.runtime
            .owned
            .operational_history_store
            .load_session_events(&rig.session_id, Some(&rig.agent_id))
            .unwrap()
            .into_iter()
            .filter_map(|event| {
                let entry = event.to_session_history_entry()?;
                (entry.kind == crate::history::SessionHistoryEntryKind::ProviderTool
                    && entry.merge_key.as_deref()?.starts_with("wait:"))
                .then(|| serde_json::from_str(&entry.text).unwrap())
            })
            .collect()
    };
    let rows = wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["status"], "running", "{}", rows[0]);

    let workflow = rig.workflow_with_exit("pipeline-a");
    rig.trigger_on(&rig.register(&workflow)).await;
    rig.complete(&workflow, "pipeline-a", "pipeline-a");
    rig.pass().await;
    apply(Operation::FireWakes { now: now + 1_000 });
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let next = rig
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&room, &rig.agent_id)
        .unwrap();
    let batch = rig
        .runtime
        .complete_local_prompt_with_queued_advance_if_matches(
            &rig.session_id,
            &rig.agent_id,
            Some(&rig.run_id),
            &next,
            Some(&rig.active_prompt_id),
        )
        .await
        .unwrap()
        .expect("the busy turn completes")
        .dispatch
        .expect("the mixed batch uses receipt-aware dispatch");
    let super::owned::NextPromptDispatch::Submit(batch) = batch else {
        panic!("the mixed batch must submit rather than fail preparation");
    };
    assert!(batch.prompt.contains("2 new messages:"), "{}", batch.prompt);
    assert!(rig
        .runtime
        .enqueue_prompt_dispatch_with_acceptance(&batch)
        .await
        .unwrap());
    let resumed = store.agent_task(parked).unwrap().unwrap();
    assert_eq!(
        resumed.prompt_id, batch.prompt_id,
        "the original task owns the promoted turn"
    );
    let rows = wait_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0]["status"], "completed",
        "the wait the promotion ended is not left running: {}",
        rows[0]
    );
}

#[tokio::test]
async fn promoted_mixed_notifications_resume_the_timer_task_and_settle_its_receipts() {
    use super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config;
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let (_root, runtime, session_id, agent_id, attachment_id, active_prompt_id, run_id) =
        runtime_with_active_prompt_and_config(config, &[]).await;
    let rig = Rig {
        _root,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id,
        run_id,
    };
    let store = &rig.runtime.owned.durable_state_store;
    let parked = "parked-timers";
    let now = crate::session::unix_epoch_ms();
    let apply = |operation| store.agent_lifecycle(operation).unwrap();
    apply(Operation::Begin {
        owner: "local".into(),
        room: rig.session_id.clone(),
        agent: rig.agent_id.clone(),
        prompt: parked.into(),
        run: Some(rig.run_id.clone()),
        now,
    });
    let mut registrations = Vec::new();
    for id in ["timer-a", "timer-b"] {
        let registration = format!("completion-{id}");
        let wake = serde_json::from_value(serde_json::json!({
            "id": id, "task_id": parked, "room_id": rig.session_id, "agent_id": rig.agent_id,
            "registration_id": registration, "kind": "timer", "label": id, "state": "scheduled",
            "created_at_ms": now, "verified_at_ms": now, "next_due_ms": now + 1_000,
            "command": [], "fire_count": 0, "missed_fires": 0,
        }))
        .unwrap();
        apply(Operation::CreateWake {
            task: parked.into(),
            prompt: parked.into(),
            wake,
        });
        registrations.push(registration);
    }
    apply(Operation::Yield {
        task: parked.into(),
        prompt: parked.into(),
        registrations,
        cursor: 0,
        deadline: Some(now + 60_000),
        reason: "wait for timers".into(),
        now,
    });
    apply(Operation::Settle {
        room: rig.session_id.clone(),
        agent: rig.agent_id.clone(),
        prompt: parked.into(),
        run: rig.run_id.clone(),
        has_answer: true,
        cancelled: false,
        now,
    });
    assert_eq!(
        store.agent_task(parked).unwrap().unwrap().state,
        ExecutionState::Waiting
    );

    let person_id = rig.runtime.owned.session_store.reserve_prompt_id();
    for name in ["pipeline-a", "pipeline-b", "pipeline-c"] {
        let workflow = rig.workflow_with_exit(name);
        rig.trigger_on(&rig.register(&workflow)).await;
        rig.complete(&workflow, name, name);
        rig.pass().await;
        if name == "pipeline-a" {
            let submitted = rig
                .runtime
                .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                    session_id: rig.session_id.clone(),
                    prompt: crate::session::PromptQueueItem::new(
                        &person_id,
                        &rig.attachment_id,
                        &rig.agent_id,
                        "Person's separate prompt",
                        crate::session::PromptStatus::Queued,
                    ),
                    force_queue: false,
                    refresh_projection: true,
                })
                .await
                .unwrap();
            let crate::session::PromptSubmissionOutcome::Queued { prompt } = submitted.outcome
            else {
                panic!("the person's prompt must wait behind the notification");
            };
            assert_eq!(prompt.id(), person_id);
        }
    }
    apply(Operation::FireWakes { now: now + 1_000 });
    let inbox = || {
        store
            .agent_inbox(&rig.session_id, &rig.agent_id, 0)
            .unwrap()
    };
    let arrived = inbox();
    assert_eq!(arrived.len(), 5, "{arrived:?}");
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let next = rig
        .runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(&room, &rig.agent_id)
        .unwrap();
    let batch = rig
        .runtime
        .complete_local_prompt_with_queued_advance_if_matches(
            &rig.session_id,
            &rig.agent_id,
            Some(&rig.run_id),
            &next,
            Some(&rig.active_prompt_id),
        )
        .await
        .unwrap()
        .expect("the busy turn completes")
        .dispatch
        .expect("the mixed batch uses receipt-aware dispatch");
    let super::owned::NextPromptDispatch::Submit(batch) = batch else {
        panic!("the mixed batch must submit rather than fail preparation");
    };
    assert!(batch.prompt.contains("5 new messages:"), "{}", batch.prompt);
    for row in &arrived {
        assert!(batch
            .prompt
            .contains(&format!("inbox event {}, arrived ", row.sequence)));
    }
    assert!(rig
        .runtime
        .enqueue_prompt_dispatch_with_acceptance(&batch)
        .await
        .unwrap());
    let resumed = store.agent_task(parked).unwrap().unwrap();
    assert_eq!(
        resumed.prompt_id, batch.prompt_id,
        "the original task owns the promoted turn"
    );
    assert!(resumed.pending_prompt_id.is_none());
    assert!(inbox().iter().all(|row| row.state == "accepted"));
    let run = rig
        .runtime
        .owned
        .provider_store
        .get_run(&rig.run_id)
        .unwrap();
    let result = rig
        .runtime
        .dispatch_agent_event_tool(
            &run,
            "chariox.events.inbox",
            serde_json::json!({
                "work_id": parked, "origin_prompt_id": batch.prompt_id, "after": 0,
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.payload["events"].as_array().unwrap().len(), 5);
    for row in arrived {
        rig.runtime.dispatch_agent_event_tool(&run, "chariox.events.ack", serde_json::json!({
            "work_id": parked, "origin_prompt_id": batch.prompt_id, "sequence": row.sequence, "handled": true,
        })).await.unwrap();
    }
    assert!(inbox().iter().all(|row| row.state == "handled"));
    rig.runtime
        .owned
        .complete_local_prompt_without_advance(&rig.session_id, &rig.agent_id, Some(&rig.run_id))
        .unwrap()
        .expect("the mixed batch finishes");
    let next = rig
        .runtime
        .owned
        .advance_next_queued_prompt_dispatch(&rig.session_id, &rig.agent_id, &rig.run_id)
        .unwrap()
        .expect("person's prompt runs next");
    assert_eq!(next.prompt_id, person_id);
    assert_eq!(next.prompt, "Person's separate prompt");
}

/// The person's prompt between two notifications stays its own; a later occurrence
/// still joins the notification prompt that waits ahead of it.
#[tokio::test]
async fn a_person_prompt_in_the_queue_is_never_merged_with_notifications() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.trigger_on(&source).await;
    rig.complete(&workflow, "run-0", "release 0 approved");
    rig.pass().await;
    let room = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    rig.runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &room,
            crate::session::PromptQueueItem::new(
                "person-prompt",
                &rig.attachment_id,
                &rig.agent_id,
                "the person's own question",
                crate::session::PromptStatus::Queued,
            ),
            true,
        )
        .unwrap();
    rig.complete(&workflow, "run-1", "release 1 approved");
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 2, "{queued:?}");
    assert!(queued[0].contains("2 new messages:"), "{}", queued[0]);
    assert_eq!(queued[1], "the person's own question");
}

/// A trigger that steers into the running turn joins nothing.
#[tokio::test]
async fn a_steering_trigger_does_not_join_queued_notifications() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let mut request = rig.request(&source);
    request.busy_policy = Some(AgentTriggerBusyPolicy::Steer);
    rig.runtime
        .create_agent_trigger(request, "local")
        .await
        .unwrap();
    for n in 0..2 {
        rig.complete(
            &workflow,
            &format!("run-{n}"),
            &format!("release {n} approved"),
        );
    }
    rig.pass().await;
    assert!(rig
        .queued_prompts()
        .iter()
        .all(|text| !text.contains("new messages")));
}

/// A reviewer-style exit with a large body: whatever the mode, the prompt is one notice line and
/// the inbox holds the whole payload.
const LARGE_BODY_MARKER: &str = "REVIEWER-FINDING-BODY";

fn large_review(title: &str) -> String {
    let body = format!("{LARGE_BODY_MARKER} {}\n", "x".repeat(80)).repeat(400);
    format!("{title}\n{body}")
}

fn assert_one_notice_line(prompt: &str, title: &str) {
    assert!(
        prompt.contains(&format!("Notification: {title} (from pipeline)")),
        "{prompt}"
    );
    assert!(
        !prompt.contains(LARGE_BODY_MARKER),
        "the payload reached the prompt"
    );
    assert!(!prompt.contains("chariox-trigger-input"), "{prompt}");
    assert!(prompt.len() < 1024, "{} bytes", prompt.len());
}

fn assert_inbox_holds_the_review(rig: &Rig) {
    let inbox = rig.notification_inbox();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert_eq!(inbox[0].state, "accepted");
    let payload = inbox[0].payload.to_string();
    assert!(
        payload.contains(LARGE_BODY_MARKER),
        "the inbox lost the body"
    );
    assert!(payload.len() > 30_000, "{} bytes", payload.len());
}

#[tokio::test]
async fn a_large_workflow_exit_reaches_a_queue_subscriber_as_one_notice_line() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.trigger_on(&source).await;

    rig.complete(
        &workflow,
        "run-large",
        &large_review("Review of PR #7: two blockers"),
    );
    rig.pass().await;

    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_one_notice_line(&queued[0], "Review of PR #7: two blockers");
    assert_inbox_holds_the_review(&rig);
}

#[tokio::test]
async fn a_large_workflow_exit_reaches_a_steer_subscriber_as_one_notice_line() {
    use crate::durable_state::agent_lifecycle::Operation;
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let mut request = rig.request(&source);
    request.busy_policy = Some(AgentTriggerBusyPolicy::Steer);
    let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = rig
        .runtime
        .create_agent_trigger(request, "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(trigger.busy_policy(), AgentTriggerBusyPolicy::Steer);
    let owner = rig
        .runtime
        .owned
        .session_snapshot(&rig.session_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    rig.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner,
            room: rig.session_id.clone(),
            agent: rig.agent_id.clone(),
            prompt: rig.active_prompt_id.clone(),
            run: Some(rig.run_id.clone()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    rig.complete(
        &workflow,
        "run-large",
        &large_review("Review of PR #7: two blockers"),
    );
    rig.pass().await;

    assert!(
        rig.queued_prompts().is_empty(),
        "a steered notice is not queued"
    );
    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    assert_eq!(
        session.agent_triggers()[0].last_outcome(),
        Some(crate::session::AgentTriggerOutcome::Steered)
    );
    let steered = rig
        .runtime
        .owned
        .operational_history_store
        .latest_transcript_by_merge_key_prefix(
            &rig.session_id,
            &rig.agent_id,
            &crate::history::steering_prompt_merge_key(""),
        )
        .unwrap()
        .expect("the steered notice is in the transcript");
    assert_one_notice_line(
        &steered.to_session_history_entry().unwrap().text,
        "Review of PR #7: two blockers",
    );
    assert_inbox_holds_the_review(&rig);
}

// MP-08 / MP-09 / MP-10 / MP-11: subscribing one agent to one source again is the same listener.
#[tokio::test]
async fn subscribing_the_same_agent_to_a_source_twice_keeps_one_listener() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);

    let LocalDaemonResponse::AgentTriggerCreated { trigger: first, .. } = rig
        .runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    let mut again = rig.request(&source);
    again.prompt = Some("Summarise the pipeline result".into());
    let LocalDaemonResponse::AgentTriggerCreated {
        trigger: second, ..
    } = rig
        .runtime
        .create_agent_trigger(again, "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(second.id(), first.id());
    assert_eq!(second.prompt(), "Summarise the pipeline result");
    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    assert_eq!(session.agent_triggers().len(), 1);
    assert_eq!(rig.subscriptions().len(), 1);

    rig.complete(&workflow, "run-0", "release 0 approved");
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(queued[0].starts_with("Summarise the pipeline result"));
}

// MP-08 / MP-09 / MP-10 / MP-11: a store that already holds two listeners of one agent and
// source delivers each occurrence once.
#[tokio::test]
async fn listeners_already_duplicated_in_a_store_deliver_each_occurrence_once() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    let home = rig.runtime.owned.config_projection.snapshot().daemon_id;
    let mut copy = rig.subscriptions().remove(0);
    copy.subscription_id = "wf_subscription_00000000000000000000000000000001".into();
    let trigger = rig
        .runtime
        .owned
        .session_store
        .write()
        .create_agent_notification_trigger(
            &rig.session_id,
            &rig.agent_id,
            "local",
            AgentTriggerNotificationSource::Workflow {
                source_id: source.clone(),
            },
            copy.subscription_id.clone(),
            "pipeline".into(),
            Some("Triage what the pipeline reports".into()),
            crate::session::AgentTriggerBusyPolicy::Queue,
        )
        .unwrap();
    copy.publication_id = trigger.id().into();
    copy.trigger_id = Some(trigger.id().into());
    rig.runtime
        .subscribe_agent_notification(&home, copy)
        .await
        .unwrap();
    assert_eq!(rig.subscriptions().len(), 2);

    rig.complete(&workflow, "run-0", "release 0 approved");
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
}

// MP-08 / MP-10 (VS-S2-5): a subscription lasts as long as its trigger and agent.
#[tokio::test]
async fn a_reached_agent_deadline_parks_the_subscription_without_retrying() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("deadline-source");
    let source = rig.register(&workflow);
    rig.trigger_on(&source).await;
    let subscription_id = rig.subscriptions().pop().unwrap().subscription_id;
    let now = crate::session::unix_epoch_ms();
    rig.runtime
        .set_agent_deadline(
            "local",
            crate::local::SetAgentDeadlineRequest {
                session_id: rig.session_id.clone(),
                agent_id: rig.agent_id.clone(),
                deadline_ms: Some(now - 1),
            },
        )
        .await
        .unwrap();
    rig.runtime.tick_agent_deadlines(now).await.unwrap();

    rig.complete(&workflow, "near-deadline-1", "First occurrence");
    rig.complete(&workflow, "near-deadline-2", "Second occurrence");
    let store = &rig.runtime.owned.durable_state_store;
    rig.runtime.owned.route_workflow_notifications();
    assert!(store
        .notification_candidates(true, now + 2_000, 8)
        .unwrap()
        .iter()
        .any(|(sub, _)| sub.subscription_id == subscription_id));
    rig.runtime.route_agent_notifications().await;
    rig.runtime.route_agent_notifications().await;

    let rows = rig.runtime.notification_subscription_rows("local").unwrap();
    let row = rows
        .iter()
        .find(|row| row.subscription.subscription_id == subscription_id)
        .expect("the owner can still see the subscription");
    assert!(row.paused);
    assert!(store
        .notification_candidates(true, now + 2_000, 8)
        .unwrap()
        .iter()
        .all(|(sub, _)| sub.subscription_id != subscription_id));
    let trace = store.notification_trace(&subscription_id).unwrap();
    assert_eq!(
        trace
            .iter()
            .filter(|line| line
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("time limit ended")))
            .count(),
        1
    );
}

#[tokio::test]
async fn deleting_the_trigger_or_losing_the_agent_ends_the_subscription() {
    for removal in ["delete", "agent_trigger_removed", "agent_archived"] {
        let rig = rig().await;
        let workflow = rig.workflow_with_exit("pipeline");
        let source = rig.register(&workflow);
        let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = rig
            .runtime
            .create_agent_trigger(rig.request(&source), "local")
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(rig.subscriptions().len(), 1, "{removal}");
        match removal {
            "delete" => {
                rig.runtime
                    .delete_agent_trigger(
                        DeleteAgentTriggerRequest {
                            session_id: rig.session_id.clone(),
                            trigger_id: trigger.id().into(),
                        },
                        "local",
                    )
                    .await
                    .unwrap();
            }
            "agent_trigger_removed" => {
                rig.runtime
                    .owned
                    .session_store
                    .write()
                    .remove_agent_triggers_for_agent(&rig.session_id, &rig.agent_id)
                    .unwrap();
            }
            _ => {
                rig.runtime
                    .set_agent_archived_without_cleanup_for_test(&rig.agent_id, true);
                rig.runtime
                    .owned
                    .session_store
                    .write()
                    .remove_agent_triggers_for_agent(&rig.session_id, &rig.agent_id)
                    .unwrap();
            }
        }
        rig.complete(&workflow, "after", "released");
        rig.pass().await;
        assert!(rig.subscriptions().is_empty(), "{removal}");
        assert!(rig.queued_prompts().is_empty(), "{removal}");
        let LocalDaemonResponse::WorkflowNotifications { subscriptions, .. } = rig
            .runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                    session_id: rig.session_id.clone(),
                }),
                "local",
            )
            .unwrap()
        else {
            panic!()
        };
        assert!(subscriptions.is_empty(), "{removal}");
    }
}

// MP-08 / MP-10 / MP-11 (VS-S1-6, VS-S4-3): a collaborator's agent sees this room's sources only.
#[tokio::test]
async fn a_collaborator_resolves_only_this_rooms_sources() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let owner = "local";
    assert!(rig
        .runtime
        .resolve_workflow_notification_source(owner, "guest", &rig.session_id, &source)
        .is_ok());
    assert!(
        rig.runtime
            .resolve_workflow_notification_source(owner, "guest", "another-room", &source)
            .is_err(),
        "a source of another room is not this room's"
    );
    assert!(rig
        .runtime
        .resolve_workflow_notification_source(owner, owner, "another-room", &source)
        .is_ok());
}

/// Enrolls the rig's kernel, whose room was made before under `local`, for `kernel-owner`.
fn enroll(rig: &Rig) -> &'static str {
    let mut config = rig.runtime.owned.config_projection.snapshot();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: "kernel-owner".into(),
        realm_id: "test-realm".into(),
        ..Default::default()
    });
    rig.runtime.owned.config_projection.update(config);
    "kernel-owner"
}

// MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner of a room made before enrollment picks from
// all its sources, as the owner does; a collaborator still sees this room's only.
#[tokio::test]
async fn the_enrolled_owner_resolves_its_sources_of_any_room() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let enrolled = enroll(&rig);
    let resolved = rig.runtime.resolve_workflow_notification_source(
        "local",
        enrolled,
        "another-room",
        &source,
    );
    assert!(resolved.is_ok(), "{:?}", resolved.err());
    let chosen = rig
        .runtime
        .choose_notification_source(
            "local",
            enrolled,
            "another-room",
            std::slice::from_ref(&source),
        )
        .await;
    assert!(chosen.is_ok(), "{:?}", chosen.err());
    assert!(rig
        .runtime
        .resolve_workflow_notification_source("local", "guest", "another-room", &source)
        .is_err());
    assert!(rig
        .runtime
        .choose_notification_source(
            "local",
            "guest",
            "another-room",
            std::slice::from_ref(&source)
        )
        .await
        .is_err());
}

// MP-08 / MP-09 / MP-10 / MP-11: the enrolled owner subscribes to its own App's event in a room
// made before enrollment; a collaborator still needs the App bound in the Room.
#[tokio::test]
async fn the_enrolled_owner_resolves_its_app_event_without_a_room_binding() {
    let rig = rig().await;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(
        &rig.runtime.owned.durable_state_store,
        "local",
    );
    let enrolled = enroll(&rig);
    let resolved = rig
        .runtime
        .resolve_app_notification_source(
            "local",
            enrolled,
            &rig.session_id,
            catalog.installation_id(),
            "changed",
        )
        .await;
    assert!(resolved.is_ok(), "{:?}", resolved.err());
    let guest = rig
        .runtime
        .resolve_app_notification_source(
            "local",
            "guest",
            &rig.session_id,
            catalog.installation_id(),
            "changed",
        )
        .await;
    assert!(
        guest.as_ref().is_err_and(|error| error
            .to_string()
            .contains("App is not installed in this Room")),
        "{:?}",
        guest.err()
    );
}

// MP-08 / MP-10 (VS-S2-1): a source on another kernel delivers through the peer channel; the
// subscriber kernel admits it for the agent and queues it, and refuses once the trigger is gone.
#[tokio::test]
async fn a_remote_occurrence_is_admitted_for_the_agent_and_refused_without_its_trigger() {
    let rig = rig().await;
    let owner = "local";
    let source_id = "wf_source_remote";
    let trigger = rig
        .runtime
        .owned
        .session_store
        .write()
        .create_agent_notification_trigger(
            &rig.session_id,
            &rig.agent_id,
            owner,
            AgentTriggerNotificationSource::Workflow {
                source_id: source_id.into(),
            },
            "sub-remote".into(),
            "Studio pipeline".into(),
            None,
            AgentTriggerBusyPolicy::Queue,
        )
        .unwrap();
    rig.runtime
        .owned
        .persist_agent_trigger_session(&rig.session_id, "agent_trigger_created")
        .unwrap();
    let home = rig.runtime.owned.config_projection.snapshot().daemon_id;
    let subscription = WorkflowNotificationSubscription {
        subscription_id: "sub-remote".into(),
        source_id: source_id.into(),
        owner_user_id: owner.into(),
        created_by_user_id: owner.into(),
        target_kernel_id: home,
        target_kind: WorkflowNotificationTargetKind::Agent,
        session_id: rig.session_id.clone(),
        workflow_id: String::new(),
        publication_id: trigger.id().into(),
        endpoint_id: rig.agent_id.clone(),
        queue_id: AGENT_QUEUE_ID.into(),
        source_available: true,
        source_kernel_id: "remote-kernel".into(),
        agent_id: Some(rig.agent_id.clone()),
        trigger_id: Some(trigger.id().into()),
    };
    rig.runtime
        .owned
        .durable_state_store
        .notify(NotificationOperation::RemoteAttach {
            subscription: subscription.clone(),
        })
        .unwrap();
    let envelope = |occurrence: &str, message: &str| crate::local::WorkflowNotificationEnvelope {
        source_id: source_id.into(),
        display_name: "Studio pipeline".into(),
        occurrence_id: occurrence.into(),
        output: WorkflowOutputPayload::new(message, vec![]),
        ancestry: vec!["[\"remote-kernel\",\"room\",\"wf\"]".into()],
        deadline_ms: crate::session::unix_epoch_ms() + 86_400_000,
    };
    let deliver = |occurrence: &str, message: &str| {
        rig.runtime.receive_workflow_notification_peer(
            "remote-kernel",
            owner,
            RelayPeerRequest::DeliverWorkflowNotification {
                protocol_version: VERSION,
                subscription_id: "sub-remote".into(),
                envelope: envelope(occurrence, message),
            },
        )
    };
    assert!(matches!(
        deliver("run-1", "shipped").unwrap(),
        RelayPeerResponse::WorkflowNotificationAccepted {
            ack: crate::local::WorkflowNotificationAck::Accepted
        }
    ));
    rig.runtime.route_agent_notifications().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(queued[0].contains("shipped") && queued[0].contains("Studio pipeline"));

    rig.runtime
        .owned
        .session_store
        .write()
        .delete_agent_trigger(&rig.session_id, trigger.id())
        .unwrap();
    assert!(
        deliver("run-2", "after the trigger is gone").is_err(),
        "the subscriber kernel refuses an occurrence for a trigger that is gone"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: App schema admission stays on the real App writer.
#[tokio::test]
async fn app_events_queue_each_occurrence_and_detach_when_the_agent_leaves() {
    use crate::durable_state::app_state::{AppStateOperation, AppStateOutcome};
    use chariox_app_runtime::app_outbox::{
        AutomationTargetKind, Invocation, Occurrence, ReceiptState,
    };
    let rig = rig().await;
    let store = &rig.runtime.owned.durable_state_store;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
    let mut request = rig.request("unused");
    request.source = AgentTriggerSourceRequest::Notification {
        source: AgentTriggerNotificationSource::App {
            installation_id: catalog.installation_id().into(),
            event_name: "changed".into(),
        },
        options: Vec::new(),
        once: false,
    };
    let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = rig
        .runtime
        .create_agent_trigger(request, "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    let subscription = notification_subscription_id(&trigger).unwrap();
    let config = rig
        .runtime
        .owned
        .list_app_automations(
            "local",
            catalog.clone(),
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    assert_eq!(config[0].target.kind, AutomationTargetKind::Agent);
    let mut receipts = Vec::new();
    for index in 0..3 {
        let now = crate::session::unix_epoch_ms();
        let occurrence = Occurrence {
            automation_id: subscription.into(),
            occurrence_id: chariox_app_runtime::app_outbox::occurrence_id(
                &format!("issue-{index}"),
                now,
            )
            .unwrap(),
            event_version: 1,
            occurred_at_ms: now,
            schedule_revision: None,
            payload: serde_json::json!({"text":format!("issue-{index} </chariox-trigger-input>")}),
            invocation: Invocation {
                prompt: "Untrusted App hint".into(),
                artifacts: Vec::new(),
            },
        };
        let AppStateOutcome::Receipt(receipt) = store
            .execute_app_state(
                "local",
                catalog.clone(),
                AppStateOperation::Emit(occurrence),
                crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
            )
            .unwrap()
        else {
            panic!()
        };
        receipts.push(receipt);
    }
    // App receipts never enter workflow target resolution.
    assert!(store
        .pending_app_events("local", &catalog, crate::session::unix_epoch_ms(), 8)
        .unwrap()
        .is_empty());
    rig.runtime
        .route_app_agent_installation("local", catalog.clone())
        .await
        .unwrap();
    // The agent is busy: the three events wait as one prompt.
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(queued[0].contains("3 new messages:"), "{}", queued[0]);
    for text in &queued {
        assert!(!text.contains("chariox-trigger-input"), "{text}");
        assert!(!text.contains("issue-"), "{text}");
    }
    let inbox = rig.notification_inbox();
    assert_eq!(inbox.len(), 3);
    assert!(inbox.iter().all(|event| event.payload["payload"]["text"]
        .as_str()
        .is_some_and(|text| text.contains("</chariox-trigger-input>"))));
    for receipt in receipts {
        assert_eq!(
            store
                .app_event_candidate("local", catalog.clone(), &receipt.receipt_id)
                .unwrap()
                .receipt()
                .state,
            ReceiptState::Queued
        );
    }
    rig.runtime
        .route_app_agent_installation("local", catalog.clone())
        .await
        .unwrap();
    assert_eq!(rig.queued_prompts().len(), 1);
    rig.runtime
        .owned
        .session_store
        .write()
        .remove_agent_triggers_for_agent(&rig.session_id, &rig.agent_id)
        .unwrap();
    rig.runtime
        .route_app_agent_installation("local", catalog.clone())
        .await
        .unwrap();
    let config = rig
        .runtime
        .owned
        .list_app_automations(
            "local",
            catalog,
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    assert_eq!(
        config[0].status,
        chariox_app_runtime::app_outbox::AutomationStatus::Disabled
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: a workflow invoked from a notification keeps the agent in its lineage.
#[tokio::test]
async fn notification_lineage_follows_the_active_agent_prompt() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "first", "released");
    rig.pass().await;
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let state = &rig.runtime.owned.prompt_state_owner;
    state
        .complete_active_prompt_only(&room, &rig.agent_id)
        .unwrap();
    state
        .activate_next_queued_prompt(&room, &rig.agent_id, None)
        .unwrap();
    let invocation = rig
        .runtime
        .owned
        .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
        .unwrap()
        .unwrap();
    let ancestry: Vec<String> =
        serde_json::from_value(invocation.input["ancestry"].clone()).unwrap();
    assert_eq!(ancestry.last().unwrap(), &format!("agent:{}", rig.agent_id));
    let kernel = room.host_daemon_id();
    assert!(ancestry.contains(&store::workflow_identity(
        kernel,
        &rig.session_id,
        &workflow
    )));
    let prompt = state.active_prompt_for_agent(&room, &rig.agent_id).unwrap();
    assert_eq!(
        rig.runtime
            .owned
            .durable_state_store
            .agent_notification_ancestry(&rig.session_id, prompt.id())
            .unwrap()
            .unwrap()
            .len(),
        1
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: a source emits once per decision revision, through the shared router.
// Only the agent's own question is a decision the person answers; a blocked task is status.
#[tokio::test]
async fn owner_action_source_queues_a_reduced_alert_once() {
    let rig = rig().await;
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let source = rig
        .runtime
        .owned
        .ensure_owner_action_notification_source(&room)
        .unwrap();
    assert_eq!(
        source.kind,
        crate::local::NotificationSourceKind::OwnerAction
    );
    rig.runtime
        .create_agent_trigger(rig.request(&source.source_id), "local")
        .await
        .unwrap();
    use crate::durable_state::agent_lifecycle::{Operation, Outcome};
    let store = &rig.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: rig.session_id.clone(),
            agent: rig.agent_id.clone(),
            prompt: "blocked-source-drill".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let Outcome::Task(blocked) = store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: "blocked-source-drill".into(),
            prompt: "blocked-source-drill".into(),
            reason: "private reason excluded from notifications".into(),
            reply: None,
        })
        .unwrap()
    else {
        panic!()
    };
    for _ in 0..2 {
        rig.runtime
            .ensure_task_owner_interaction(blocked.clone())
            .await
            .unwrap();
    }
    rig.pass().await;
    assert_eq!(rig.queued_prompts().len(), 1);
    assert!(rig.queued_prompts()[0].contains("Agent needs your action"));
    assert!(!rig.queued_prompts()[0].contains("private reason excluded"));
}

// MP-08 / MP-09 / MP-10 / MP-11: after a Room ownership change only the new owner has the blocked-task source.
#[tokio::test]
async fn owner_action_source_follows_a_room_ownership_change() {
    let rig = rig().await;
    let store = &rig.runtime.owned.durable_state_store;
    let mut room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let former = rig
        .runtime
        .owned
        .ensure_owner_action_notification_source(&room)
        .unwrap();
    room.add_member(
        "heir",
        Some("local".into()),
        crate::session::CollaborationLevel::Full,
    );
    room.set_owner_user_id("heir");
    room.add_member(
        "local",
        Some("local".into()),
        crate::session::CollaborationLevel::Full,
    );
    rig.runtime
        .owned
        .session_store
        .write()
        .restore_session(room.clone());
    let current = rig
        .runtime
        .owned
        .ensure_owner_action_notification_source(&room)
        .unwrap();
    assert_eq!(current.owner_user_id, "heir");
    assert_ne!(current.source_id, former.source_id);
    let owner_action = |owner: &str| -> Vec<String> {
        store
            .notification_inventory(owner)
            .unwrap()
            .0
            .into_iter()
            .filter(|s| s.kind == crate::local::NotificationSourceKind::OwnerAction && s.enabled)
            .map(|s| s.source_id)
            .collect()
    };
    assert_eq!(owner_action("heir"), vec![current.source_id.clone()]);
    assert!(
        owner_action("local").is_empty(),
        "the former owner no longer gets it"
    );
    rig.runtime
        .create_agent_trigger(rig.request(&current.source_id), "local")
        .await
        .expect("the new owner's source resolves for a subscription");
    assert!(rig
        .runtime
        .create_agent_trigger(rig.request(&former.source_id), "local")
        .await
        .is_err());
}

// MP-08 / MP-09 / MP-10 / MP-11: replay after queue commit cannot duplicate an occurrence.
#[tokio::test]
async fn a_notification_queue_replay_reuses_the_admitted_prompt() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = rig
        .runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    let payload = serde_json::json!({"source_id":source,"occurrence_id":"receipt-retry","output":"released","deadline_ms":crate::session::unix_epoch_ms()+crate::local::NOTIFICATION_RETENTION_MS});
    let first = rig
        .runtime
        .queue_agent_notification_input(
            &rig.session_id,
            trigger.id(),
            "wf_receipt_retry",
            payload.clone(),
            unpaused(),
        )
        .await
        .unwrap()
        .unwrap();
    let second = rig
        .runtime
        .queue_agent_notification_input(
            &rig.session_id,
            trigger.id(),
            "wf_receipt_retry",
            payload,
            unpaused(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(rig.queued_prompts().len(), 1);
}

// MP-08 / MP-09 / MP-10 / MP-11: a manual Steer carries lineage into the existing turn.
#[tokio::test]
async fn notification_lineage_follows_a_steered_prompt() {
    let (root, runtime, session_id, agent_id, attachment_id, active_prompt_id, _) =
        runtime_with_active_prompt().await;
    let rig = Rig {
        _root: root,
        runtime,
        session_id,
        agent_id,
        attachment_id: attachment_id.clone(),
        active_prompt_id: String::new(),
        run_id: String::new(),
    };
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "steer-first", "released");
    rig.pass().await;
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let (_, queued) = rig
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&room, &rig.agent_id);
    let prompt = queued[0].id().to_owned();
    assert!(rig
        .runtime
        .owned
        .durable_state_store
        .agent_notification_ancestry(&rig.session_id, &active_prompt_id)
        .unwrap()
        .is_none());
    rig.runtime
        .owned
        .steer_queued_prompt(&rig.session_id, &rig.agent_id, &attachment_id, &prompt)
        .unwrap();
    let invocation = rig
        .runtime
        .owned
        .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
        .unwrap()
        .unwrap();
    let ancestry: Vec<String> =
        serde_json::from_value(invocation.input["ancestry"].clone()).unwrap();
    assert!(ancestry.contains(&store::workflow_identity(
        room.host_daemon_id(),
        &rig.session_id,
        &workflow
    )));
    assert_eq!(ancestry.last().unwrap(), &format!("agent:{}", rig.agent_id));
}

impl Rig {
    /// An App event notifies the agent; its prompt is queued by the App agent router.
    async fn app_notification(&self) {
        use crate::durable_state::app_state::{AppStateOperation, AppStateOutcome};
        use chariox_app_runtime::app_outbox::{Invocation, Occurrence};
        let store = &self.runtime.owned.durable_state_store;
        let catalog = crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
        let mut request = self.request("unused");
        request.source = AgentTriggerSourceRequest::Notification {
            source: AgentTriggerNotificationSource::App {
                installation_id: catalog.installation_id().into(),
                event_name: "changed".into(),
            },
            options: Vec::new(),
            once: false,
        };
        let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = self
            .runtime
            .create_agent_trigger(request, "local")
            .await
            .unwrap()
        else {
            panic!()
        };
        let now = crate::session::unix_epoch_ms();
        let occurrence = Occurrence {
            automation_id: notification_subscription_id(&trigger).unwrap().into(),
            occurrence_id: chariox_app_runtime::app_outbox::occurrence_id("issue", now).unwrap(),
            event_version: 1,
            occurred_at_ms: now,
            schedule_revision: None,
            payload: serde_json::json!({"text":"issue"}),
            invocation: Invocation {
                prompt: "App hint".into(),
                artifacts: Vec::new(),
            },
        };
        let AppStateOutcome::Receipt(_) = store
            .execute_app_state(
                "local",
                catalog.clone(),
                AppStateOperation::Emit(occurrence),
                crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
            )
            .unwrap()
        else {
            panic!()
        };
        self.runtime
            .route_app_agent_installation("local", catalog)
            .await
            .unwrap();
    }

    fn lineage_of_the_active_agent(&self) -> Vec<String> {
        let invocation = self
            .runtime
            .owned
            .inherit_agent_notification_ancestry(Some(&self.agent_id), "entry", None)
            .unwrap()
            .expect("the active prompt came from a notification");
        serde_json::from_value(invocation.input["ancestry"].clone()).unwrap()
    }
}

// Row 599: delivery to an agent is never a loop, so an App-notified agent hears the end of the
// workflow it starts, whatever lineage that run carries.
#[tokio::test]
async fn an_app_notified_agent_hears_the_workflow_it_starts() {
    let rig = rig().await;
    rig.app_notification().await;
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let state = &rig.runtime.owned.prompt_state_owner;
    state
        .complete_active_prompt_only(&room, &rig.agent_id)
        .unwrap();
    state
        .activate_next_queued_prompt(&room, &rig.agent_id, None)
        .unwrap();
    assert_eq!(
        rig.lineage_of_the_active_agent(),
        vec![format!("agent:{}", rig.agent_id)]
    );
    let workflow = rig.workflow_with_exit("reply");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    let invocation = rig
        .runtime
        .owned
        .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
        .unwrap();
    assert!(
        invocation.is_some(),
        "the App notification gave the turn a lineage"
    );
    rig.complete_with_invocation(&workflow, "cycle", "done", invocation);
    rig.pass().await;
    assert_eq!(rig.queued_prompts().len(), 1, "A -> W -> A reaches A");
}

// Row 599: an agent woken by W's end may start W again and hears that run too. Its start
// begins a new loop segment but the lineage keeps counting, so a runaway A -> W -> A stops
// at the 256 bound: each round adds W and the agent (two entries), the 128th W end is dropped.
#[tokio::test]
async fn an_agent_restarting_the_workflow_that_woke_it_hears_each_run_until_the_lineage_bound() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "run-0", "released");
    rig.pass().await;
    let mut heard = 0;
    for round in 1..=256 {
        assert_eq!(rig.queued_prompts().len(), 1, "round {round}");
        rig.start_the_queued_notification();
        let invocation = rig
            .runtime
            .owned
            .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
            .unwrap();
        rig.complete_with_invocation(&workflow, &format!("run-{round}"), "again", invocation);
        rig.pass().await;
        if rig.queued_prompts().is_empty() {
            break;
        }
        heard += 1;
    }
    assert_eq!(heard, 127, "the 256 bound stops the ping-pong");
    let (_, _, diagnostics) = rig
        .runtime
        .owned
        .durable_state_store
        .notification_inventory("local")
        .unwrap();
    assert!(diagnostics
        .iter()
        .any(|d| d.code == "workflow_notification_ancestry_limit"));
}

// Row 599: an agent woken by a notification may start a gated workflow from that turn. The
// lineage the start carries is no HTTP publication call: the gate admits it as a manual entry.
#[tokio::test]
async fn a_notification_woken_agent_starts_a_gated_workflow() {
    use crate::durable_state::workflow_gate::{Disposition, Operation, Outcome};
    use chariox_app_runtime::workflow_gate as gate;
    let rig = rig().await;
    let pipeline = rig.workflow_with_exit("pipeline");
    let source = rig.register(&pipeline);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&pipeline, "run-0", "released");
    rig.pass().await;
    rig.start_the_queued_notification();
    assert!(rig
        .runtime
        .owned
        .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
        .unwrap()
        .is_some_and(|invocation| invocation.transport == "agent_notification"));

    let component = b"journal-only test component";
    let digest = gate::sha256(component);
    assert!(matches!(
        rig.runtime
            .owned
            .durable_state_store
            .gate(Operation::Put {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                digest: digest.clone(),
                component: component.to_vec(),
            })
            .unwrap(),
        Outcome::Unit
    ));
    let (gated, endpoint) = {
        let mut sessions = rig.runtime.owned.session_store.write();
        let workflow = sessions
            .create_workflow(&rig.session_id, Some("gated".into()))
            .unwrap();
        let node = sessions
            .add_workflow_node(&rig.session_id, workflow.id(), &rig.agent_id)
            .unwrap();
        let endpoint = sessions
            .create_workflow_endpoint(&rig.session_id, workflow.id(), node.id(), None)
            .unwrap();
        let mut session = sessions.get_session(&rig.session_id).unwrap();
        session
            .workflow_mut(workflow.id())
            .unwrap()
            .set_gate(Some(gate::Definition {
                abi: gate::ABI.into(),
                module_sha256: digest,
                config: Default::default(),
                config_sha256: gate::sha256(b"{}"),
            }));
        sessions.restore_session(session);
        (workflow.id().to_owned(), endpoint.id().to_owned())
    };
    rig.runtime
        .owned
        .persist_workflow_runtime_session(&rig.session_id, "gate_test_baseline")
        .unwrap();

    let (response, _) = rig
        .runtime
        .execute_workflow_invoke_endpoint_request(
            crate::local::InvokeWorkflowEndpointRequest {
                session_id: rig.session_id.clone(),
                workflow_ref: gated,
                endpoint_ref: endpoint.clone(),
                prompt: Some("again".into()),
                queue_ref: None,
                publication_invocation: None,
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            Some(&rig.agent_id),
            None,
        )
        .await;
    let LocalDaemonResponse::WorkflowEntryAccepted { entry } = response.unwrap() else {
        panic!("a gated start is an entry");
    };
    assert_eq!(entry.disposition, Disposition::Ready);
    assert_eq!(entry.binding_id, format!("manual:{endpoint}"));
}

/// Row 599: a run the agent starts and follows through its notification trigger.
struct StartedRun {
    workflow: String,
    trigger: String,
    /// What the start's receipt names: the run, or the queue item of a queued start.
    started: String,
    queued: bool,
}

async fn a_followed_run_the_agent_started(rig: &Rig, queued: bool) -> StartedRun {
    use crate::durable_state::agent_lifecycle::Operation;
    let started = if queued { "queued-599" } else { "run-599" };
    let mut config = rig.runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    rig.runtime.owned.config_projection.update(config);
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let trigger = rig.trigger_on(&source).await;
    let store = &rig.runtime.owned.durable_state_store;
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: rig.session_id.clone(),
            agent: rig.agent_id.clone(),
            prompt: "starter-599".into(),
            run: Some(rig.run_id.clone()),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: rig.session_id.clone(),
            agent: rig.agent_id.clone(),
            prompt: "starter-599".into(),
            run: Some(rig.run_id.clone()),
            id: "start-599".into(),
            kind: "workflow_run".into(),
            resource: Some(workflow.clone()),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "start-599".into(),
            accepted: true,
            resource: Some(started.into()),
        })
        .unwrap();
    StartedRun {
        workflow,
        trigger,
        started: started.into(),
        queued,
    }
}

/// The run ends; a queued start's run then leaves the room's live runs.
fn the_started_run_ends(rig: &Rig, run: &StartedRun) {
    let store = &rig.runtime.owned.durable_state_store;
    rig.complete(&run.workflow, "run-599", "done");
    if run.queued {
        let mut room = rig
            .runtime
            .owned
            .session_store
            .get_session(&rig.session_id)
            .unwrap();
        room.workflow_run_mut("run-599")
            .unwrap()
            .set_invocation_context(0, None, Some(run.started.clone()), 0, None);
        rig.runtime
            .owned
            .session_store
            .write()
            .restore_session(room.clone());
        store
            .persist_workflow_runtime_transition(&room, "queued start run")
            .unwrap();
        rig.runtime
            .owned
            .session_store
            .write()
            .archive_terminal_workflow_runs(&rig.session_id)
            .unwrap();
    }
}

impl Rig {
    /// The start's receipts of the run's end in the agent's inbox.
    fn start_receipts(
        &self,
        started: &str,
    ) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
        self.runtime
            .owned
            .durable_state_store
            .agent_work_inbox(&self.session_id, &self.agent_id, 0, None)
            .unwrap()
            .into_iter()
            .filter(|event| event.source_id == started)
            .collect()
    }

    fn start_obligation_status(&self) -> String {
        self.runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&self.session_id), Some(&self.agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.task_id == "starter-599")
            .unwrap()
            .obligations[0]
            .status
            .clone()
    }

    async fn switch_trigger(&self, trigger: &str, enabled: bool) {
        self.runtime
            .update_agent_trigger(
                UpdateAgentTriggerRequest {
                    session_id: self.session_id.clone(),
                    trigger_id: trigger.into(),
                    busy_policy: None,
                    prompt: None,
                    enabled: Some(enabled),
                    new_key: false,
                    visitor_access: None,
                },
                "local",
            )
            .await
            .unwrap();
    }
}

// Row 599: an agent that started a run and follows it is woken once by that run's end: its
// notification wakes it, and the start's receipt of the same end arrives handled, whichever of
// the two the kernel reaches first. A queued start finds its run after the run left the room's
// live runs.
#[tokio::test]
async fn an_agent_that_started_a_run_it_follows_is_woken_once_by_its_end() {
    for (sweep_first, queued) in [(true, false), (false, false), (true, true), (false, true)] {
        let rig = rig().await;
        let run = a_followed_run_the_agent_started(&rig, queued).await;
        the_started_run_ends(&rig, &run);
        if sweep_first {
            rig.runtime.sweep_agent_lifecycle().await.unwrap();
        }
        rig.pass().await;
        rig.runtime.sweep_agent_lifecycle().await.unwrap();

        assert_eq!(
            rig.notification_inbox().len(),
            1,
            "sweep_first={sweep_first} queued={queued}"
        );
        assert_eq!(
            rig.queued_prompts().len(),
            1,
            "the notification is the wake (sweep_first={sweep_first} queued={queued})"
        );
        let receipts = rig.start_receipts(&run.started);
        assert_eq!(
            receipts.len(),
            1,
            "sweep_first={sweep_first} queued={queued}: {receipts:?}"
        );
        assert_eq!(
            receipts[0].state, "handled",
            "the start's receipt wakes nobody (sweep_first={sweep_first} queued={queued})"
        );
        assert_eq!(
            rig.start_obligation_status(),
            "satisfied",
            "sweep_first={sweep_first} queued={queued}"
        );
    }
}

// Row 599: a switched-off notification trigger brings no notification, so the start's own end
// wakes the agent, once, at the run's end, whether the sweep reaches the end before or after the
// router accepted the occurrence into the agent's inbox.
#[tokio::test]
async fn an_agent_whose_notification_trigger_is_off_is_woken_once_by_the_start_of_the_run() {
    for (sweep_first, queued) in [(true, false), (false, false), (true, true), (false, true)] {
        let rig = rig().await;
        let run = a_followed_run_the_agent_started(&rig, queued).await;
        rig.switch_trigger(&run.trigger, false).await;
        the_started_run_ends(&rig, &run);
        if sweep_first {
            rig.runtime.sweep_agent_lifecycle().await.unwrap();
        }
        rig.pass().await;
        rig.runtime.sweep_agent_lifecycle().await.unwrap();
        rig.pass().await;
        rig.runtime.sweep_agent_lifecycle().await.unwrap();

        let case = format!("sweep_first={sweep_first} queued={queued}");
        assert!(
            rig.queued_prompts().is_empty(),
            "no notification wake ({case})"
        );
        let receipts = rig.start_receipts(&run.started);
        assert_eq!(receipts.len(), 1, "{case}: {receipts:?}");
        assert_eq!(
            receipts[0].state, "pending",
            "the start's receipt is the wake ({case})"
        );
        assert_ne!(rig.start_obligation_status(), "satisfied", "{case}");
    }
}

// Row 599: once the start's receipt has woken the agent of a run whose trigger was off, that
// wake is the one for the run's end: switching the trigger back on admits no notification of it,
// and the notification stays readable in the agent's inbox, handled, with its payload.
#[tokio::test]
async fn a_trigger_switched_back_on_after_the_receipt_woke_the_agent_wakes_it_no_more() {
    for (sweep_first, queued) in [(true, false), (false, false), (true, true), (false, true)] {
        let rig = rig().await;
        let run = a_followed_run_the_agent_started(&rig, queued).await;
        rig.switch_trigger(&run.trigger, false).await;
        the_started_run_ends(&rig, &run);
        if sweep_first {
            rig.runtime.sweep_agent_lifecycle().await.unwrap();
        }
        rig.pass().await;
        rig.runtime.sweep_agent_lifecycle().await.unwrap();
        let case = format!("sweep_first={sweep_first} queued={queued}");
        assert_eq!(rig.start_receipts(&run.started).len(), 1, "{case}");

        rig.switch_trigger(&run.trigger, true).await;
        // The router tries an accepted occurrence again a second after its last try.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        rig.pass().await;
        rig.runtime.sweep_agent_lifecycle().await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        rig.pass().await;

        assert!(
            rig.queued_prompts().is_empty(),
            "the receipt was the wake: no notification prompt ({case})"
        );
        let receipts = rig.start_receipts(&run.started);
        assert_eq!(receipts.len(), 1, "{case}: {receipts:?}");
        assert_eq!(receipts[0].state, "pending", "{case}");
        // The receipt told the agent of the run's end; the notification, whether the router
        // reached it before or after the receipt, is in the inbox handled, with its payload.
        let told = rig.notification_inbox();
        assert_eq!(told.len(), 1, "{case}: {told:?}");
        assert_eq!(told[0].state, "handled", "{case}");
        assert_eq!(told[0].payload["occurrence_id"], "run-599", "{case}");
        assert_eq!(told[0].payload["output"]["message"], "done", "{case}");
    }
}

// Row 599: between the router putting the occurrence in the agent's inbox and its prompt's
// admission the notification is still on its way: a sweep there neither delivers the start's
// receipt nor folds it into a notification that has woken nobody yet.
#[tokio::test]
async fn a_sweep_before_the_notification_prompt_is_admitted_waits_for_it() {
    let rig = rig().await;
    let run = a_followed_run_the_agent_started(&rig, false).await;
    the_started_run_ends(&rig, &run);
    // The trigger is mid-firing: the pass accepts the occurrence and admits no prompt.
    assert!(rig
        .runtime
        .owned
        .session_store
        .write()
        .claim_input_agent_trigger(
            &rig.session_id,
            &run.trigger,
            crate::session::TriggerInputKind::Notification,
            serde_json::json!({}),
        )
        .unwrap()
        .is_some());
    rig.pass().await;
    assert_eq!(rig.notification_inbox().len(), 1);
    assert!(rig.queued_prompts().is_empty());
    rig.runtime.sweep_agent_lifecycle().await.unwrap();
    assert!(
        rig.start_receipts(&run.started).is_empty(),
        "the start's receipt waits for the notification's prompt: {:?}",
        rig.start_receipts(&run.started)
    );
    assert_eq!(rig.start_obligation_status(), "open");

    rig.runtime
        .owned
        .session_store
        .write()
        .defer_agent_trigger(&rig.session_id, &run.trigger, 0)
        .unwrap();
    // The router tries an accepted occurrence again a second after its last try.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    rig.pass().await;
    rig.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(
        rig.queued_prompts().len(),
        1,
        "the notification is the wake"
    );
    let receipts = rig.start_receipts(&run.started);
    assert_eq!(receipts.len(), 1, "{receipts:?}");
    assert_eq!(receipts[0].state, "handled");
    assert_eq!(rig.start_obligation_status(), "satisfied");
}

// MP-08 / MP-09 / MP-10 / MP-11: an App notification steered into a running turn joins that turn's lineage.
#[tokio::test]
async fn an_app_notification_steered_into_a_turn_keeps_the_agent_in_its_lineage() {
    let rig = rig().await;
    rig.app_notification().await;
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let (_, queued) = rig
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&room, &rig.agent_id);
    let prompt = queued[0].id().to_owned();
    rig.runtime
        .owned
        .steer_queued_prompt(&rig.session_id, &rig.agent_id, &rig.attachment_id, &prompt)
        .unwrap();
    assert_eq!(
        rig.lineage_of_the_active_agent(),
        vec![format!("agent:{}", rig.agent_id)]
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: the picker cannot expose another Room's Apps to a guest.
#[tokio::test]
async fn room_app_source_listing_is_member_scoped() {
    let rig = rig().await;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(
        &rig.runtime.owned.durable_state_store,
        "local",
    );
    let mut room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    room.add_member(
        "guest",
        Some("local".into()),
        crate::session::CollaborationLevel::Full,
    );
    rig.runtime
        .owned
        .session_store
        .write()
        .restore_session(room);
    let request =
        LocalDaemonRequest::ListAppInstallations(crate::local::ListAppInstallationsRequest {
            session_id: Some(rig.session_id.clone()),
            after: None,
            limit: None,
        });
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "room-app-sources",
        None,
        None,
        &request,
    );
    command.caller.user_id = Some("guest".into());
    let Some(LocalDaemonResponse::AppInstallationsListed { installations, .. }) = rig
        .runtime
        .execute_app_control_request(&command, &request)
        .await
    else {
        panic!("expected a scoped list")
    };
    assert!(
        installations.is_empty(),
        "an unbound owner App is not the Room's"
    );
    rig.runtime
        .owned
        .agent_store
        .grant_extension(
            &rig.agent_id,
            crate::extension::ExtensionGrant::app(catalog.installation_id()),
        )
        .unwrap();
    let Some(LocalDaemonResponse::AppInstallationsListed { installations, .. }) = rig
        .runtime
        .execute_app_control_request(&command, &request)
        .await
    else {
        panic!("expected a scoped list")
    };
    assert_eq!(installations.len(), 1);
    assert_eq!(installations[0].installation_id, catalog.installation_id());
    assert_eq!(installations[0].events[0].name, "changed");
    command.caller.user_id = Some("outsider".into());
    assert!(matches!(
        rig.runtime
            .execute_app_control_request(&command, &request)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: crate::local::AppRequestErrorCode::Unauthorized
        })
    ));
}

// MP-08 / MP-09 / MP-10 / MP-11: a Room context grants no control of another member's App binding.
#[tokio::test]
async fn guest_app_automation_listing_and_removal_keep_target_ownership() {
    let rig = rig().await;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(
        &rig.runtime.owned.durable_state_store,
        "local",
    );
    rig.runtime
        .owned
        .agent_store
        .grant_extension(
            &rig.agent_id,
            crate::extension::ExtensionGrant::app(catalog.installation_id()),
        )
        .unwrap();
    let mut room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    room.add_member(
        "guest",
        Some("local".into()),
        crate::session::CollaborationLevel::Full,
    );
    rig.runtime
        .owned
        .session_store
        .write()
        .restore_session(room);
    let mut create = rig.request("unused");
    create.source = AgentTriggerSourceRequest::Notification {
        source: AgentTriggerNotificationSource::App {
            installation_id: catalog.installation_id().into(),
            event_name: "changed".into(),
        },
        options: Vec::new(),
        once: false,
    };
    rig.runtime
        .create_agent_trigger(create, "local")
        .await
        .unwrap();
    let list = LocalDaemonRequest::ListAppAutomations(crate::local::ListAppAutomationsRequest {
        installation_id: catalog.installation_id().into(),
        session_id: Some(rig.session_id.clone()),
    });
    let mut command = crate::runtime::command::KernelCommand::from_local_request(
        "scoped-app-bindings",
        None,
        None,
        &list,
    );
    command.caller.user_id = Some("guest".into());
    let Some(LocalDaemonResponse::AppAutomations { automations, .. }) = rig
        .runtime
        .execute_app_control_request(&command, &list)
        .await
    else {
        panic!("expected a scoped list")
    };
    assert!(automations.is_empty());
    command.caller.user_id = Some("local".into());
    let Some(LocalDaemonResponse::AppAutomations { automations, .. }) = rig
        .runtime
        .execute_app_control_request(&command, &list)
        .await
    else {
        panic!("expected owner's binding")
    };
    assert_eq!(automations.len(), 1);
    let row = &automations[0];
    let disable =
        LocalDaemonRequest::DisableAppAutomation(crate::local::DisableAppAutomationRequest {
            session_id: Some(rig.session_id.clone()),
            installation_id: catalog.installation_id().into(),
            automation_id: row.automation_id.clone(),
            expected_revision: row.revision,
        });
    command.caller.user_id = Some("guest".into());
    assert!(matches!(
        rig.runtime
            .execute_app_control_request(&command, &disable)
            .await,
        Some(LocalDaemonResponse::AppRequestFailed {
            code: crate::local::AppRequestErrorCode::Unauthorized
        })
    ));
    command.caller.user_id = Some("local".into());
    let Some(LocalDaemonResponse::AppAutomation { automation, .. }) = rig
        .runtime
        .execute_app_control_request(&command, &disable)
        .await
    else {
        panic!("owner can disable their binding")
    };
    assert_eq!(
        automation.status,
        crate::local::AppAutomationStatus::Disabled
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: App receipts share ordinary prompt lifecycle and retention.
impl Rig {
    async fn app_trigger(
        &self,
        catalog: &chariox_app_runtime::app_outbox::EventCatalog,
    ) -> crate::session::AgentTrigger {
        let mut request = self.request("unused");
        request.source = AgentTriggerSourceRequest::Notification {
            source: AgentTriggerNotificationSource::App {
                installation_id: catalog.installation_id().into(),
                event_name: "changed".into(),
            },
            options: Vec::new(),
            once: false,
        };
        let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = self
            .runtime
            .create_agent_trigger(request, "local")
            .await
            .unwrap()
        else {
            panic!("App trigger")
        };
        trigger
    }
    fn emit_app(
        &self,
        catalog: std::sync::Arc<chariox_app_runtime::app_outbox::EventCatalog>,
        trigger: &crate::session::AgentTrigger,
        label: &str,
    ) -> chariox_app_runtime::app_outbox::Receipt {
        use crate::durable_state::app_state::{AppStateOperation, AppStateOutcome};
        use chariox_app_runtime::app_outbox::{occurrence_id, Invocation, Occurrence};
        let now = crate::session::unix_epoch_ms();
        let occurrence = Occurrence {
            automation_id: notification_subscription_id(trigger).unwrap().into(),
            occurrence_id: occurrence_id(label, now).unwrap(),
            event_version: 1,
            occurred_at_ms: now,
            schedule_revision: None,
            payload: serde_json::json!({"text":label}),
            invocation: Invocation {
                prompt: "App hint".into(),
                artifacts: vec![],
            },
        };
        let AppStateOutcome::Receipt(receipt) = self
            .runtime
            .owned
            .durable_state_store
            .execute_app_state(
                "local",
                catalog,
                AppStateOperation::Emit(occurrence),
                crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
            )
            .unwrap()
        else {
            panic!("receipt")
        };
        receipt
    }
}

#[tokio::test]
async fn app_agent_receipts_settle_on_completion_and_cancellation_and_are_pruned() {
    use chariox_app_runtime::app_outbox::ReceiptState;
    let rig = rig().await;
    let store = &rig.runtime.owned.durable_state_store;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
    let trigger = rig.app_trigger(&catalog).await;
    let cancelled = rig.emit_app(catalog.clone(), &trigger, "cancel");
    let cancelled_too = rig.emit_app(catalog.clone(), &trigger, "cancel-too");
    rig.runtime
        .route_app_agent_installation("local", catalog.clone())
        .await
        .unwrap();
    let receipt = |id: &str| {
        store
            .app_event_candidate("local", catalog.clone(), id)
            .unwrap()
            .receipt()
            .clone()
    };
    // Both occurrences wait in one prompt; cancelling it settles each of them.
    let queued = receipt(&cancelled.receipt_id).queued_prompt_id.unwrap();
    assert_eq!(
        receipt(&cancelled_too.receipt_id)
            .queued_prompt_id
            .as_deref(),
        Some(queued.as_str())
    );
    rig.runtime
        .owned
        .cancel_queued_prompt(&rig.session_id, &rig.agent_id, &rig.attachment_id, &queued)
        .unwrap();
    for id in [&cancelled.receipt_id, &cancelled_too.receipt_id] {
        assert_eq!(
            receipt(id).state,
            ReceiptState::Failed,
            "cancelled queued notification becomes terminal"
        );
    }
    let completed = rig.emit_app(catalog.clone(), &trigger, "complete");
    rig.runtime
        .route_app_agent_installation("local", catalog.clone())
        .await
        .unwrap();
    // Completing the initial user prompt promotes the first App notification.
    rig.runtime
        .complete_agent_prompt_with_external_authority(&rig.session_id, &rig.agent_id, None, None)
        .await
        .unwrap();
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    if room.active_prompt_for_agent(&rig.agent_id).is_none() {
        rig.runtime
            .owned
            .activate_next_queued_prompt_for_agent(&rig.session_id, &rig.agent_id, None)
            .unwrap();
    }
    rig.runtime
        .complete_agent_prompt_with_external_authority(&rig.session_id, &rig.agent_id, None, None)
        .await
        .unwrap();
    assert_eq!(
        receipt(&completed.receipt_id).state,
        ReceiptState::Delivered,
        "completed notification becomes terminal"
    );
    let mut connection = rusqlite::Connection::open(store.path()).unwrap();
    let mut tx = connection.transaction().unwrap();
    let result = chariox_app_runtime::app_outbox::AppOutbox::maintain_in(
        &mut tx,
        "local",
        catalog.installation_id(),
        completed.expires_at_ms + chariox_app_runtime::app_outbox::MAX_OCCURRENCE_AGE_MS + 1,
    )
    .unwrap();
    assert_eq!(
        result.pruned, 3,
        "terminal App-to-agent receipts release installation capacity"
    );
    tx.commit().unwrap();
}

#[tokio::test]
async fn disabled_app_subscriber_does_not_starve_a_live_subscriber() {
    for removed in [false, true] {
        let rig = rig().await;
        let store = &rig.runtime.owned.durable_state_store;
        let catalog = crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
        let disabled = rig.app_trigger(&catalog).await;
        let live = rig.app_trigger(&catalog).await;
        let mut deferred = Vec::new();
        for n in 0..8 {
            deferred.push(rig.emit_app(catalog.clone(), &disabled, &format!("disabled-{n}")));
        }
        let live_receipt = rig.emit_app(catalog.clone(), &live, "live-subscriber");
        if removed {
            rig.runtime
                .delete_agent_trigger(
                    DeleteAgentTriggerRequest {
                        session_id: rig.session_id.clone(),
                        trigger_id: disabled.id().into(),
                    },
                    "local",
                )
                .await
                .unwrap();
        } else {
            rig.runtime
                .update_agent_trigger(
                    UpdateAgentTriggerRequest {
                        session_id: rig.session_id.clone(),
                        trigger_id: disabled.id().into(),
                        busy_policy: None,
                        prompt: None,
                        enabled: Some(false),
                        new_key: false,
                        visitor_access: None,
                    },
                    "local",
                )
                .await
                .unwrap();
        }
        rig.runtime
            .route_app_agent_installation("local", catalog.clone())
            .await
            .unwrap();
        // Fairness must survive a slow pump too, after the deferred page becomes due again.
        let pending = store
            .pending_app_events_for_target(
                "local",
                &catalog,
                crate::session::unix_epoch_ms().saturating_add(5_000),
                8,
                chariox_app_runtime::app_outbox::AutomationTargetKind::Agent,
            )
            .unwrap();
        assert_eq!(
            pending[0].receipt_id, live_receipt.receipt_id,
            "deferred rows rotate behind eligible live work even on a slow pass"
        );
        rig.runtime
            .route_app_agent_installation("local", catalog.clone())
            .await
            .unwrap();
        assert_eq!(
            rig.queued_prompts().len(),
            1,
            "the next bounded pass must reach the enabled subscriber"
        );
        assert!(rig
            .notification_inbox()
            .iter()
            .any(|event| event.payload.to_string().contains("live-subscriber")));
        for original in deferred {
            let current = store
                .app_event_candidate("local", catalog.clone(), &original.receipt_id)
                .unwrap();
            assert_eq!(current.receipt().expires_at_ms, original.expires_at_ms);
            assert_eq!(
                current.receipt().attempts,
                0,
                "deferral is not a failed delivery attempt"
            );
        }
    }
}

#[tokio::test]
async fn app_agent_receipt_settles_when_prompt_cancellation_precedes_association() {
    use crate::durable_state::app_automations::AppAutomationMutation;
    use chariox_app_runtime::app_outbox::ReceiptState;
    let rig = rig().await;
    let store = &rig.runtime.owned.durable_state_store;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
    let trigger = rig.app_trigger(&catalog).await;
    let receipt = rig.emit_app(catalog.clone(), &trigger, "fast-cancellation");
    let prompt_id = rig
        .runtime
        .queue_agent_notification_input(
            &rig.session_id,
            trigger.id(),
            &receipt.receipt_id,
            serde_json::json!({"installation_id":catalog.installation_id(),"event_name":"changed","occurrence_id":receipt.occurrence_id,"occurred_at_ms":receipt.occurred_at_ms,"deadline_ms":receipt.expires_at_ms,"payload":{"text":"fast-cancellation"}}), unpaused())
        .await
        .unwrap()
        .unwrap();
    rig.runtime
        .owned
        .cancel_queued_prompt(
            &rig.session_id,
            &rig.agent_id,
            &rig.attachment_id,
            &prompt_id,
        )
        .unwrap();
    store
        .mutate_app_automation(
            "local",
            catalog.clone(),
            AppAutomationMutation::AgentQueued {
                receipt: receipt.clone(),
                prompt_id,
            },
            crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(|| false),
        )
        .unwrap();
    assert_eq!(
        store
            .app_event_candidate("local", catalog, &receipt.receipt_id)
            .unwrap()
            .receipt()
            .state,
        ReceiptState::Failed,
        "late receipt association must observe committed prompt cancellation"
    );
}

#[tokio::test]
async fn r6_full_app_subscriber_does_not_starve_an_available_subscriber() {
    let rig = rig().await;
    let store = &rig.runtime.owned.durable_state_store;
    let catalog = crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
    let full = rig.app_trigger(&catalog).await;
    let mut room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let mut other = serde_json::to_value(
        rig.runtime
            .owned
            .agent_store
            .get_agent(&rig.agent_id)
            .unwrap(),
    )
    .unwrap();
    other["id"] = serde_json::json!("available-agent");
    other["agent_ref"] = serde_json::json!("available-agent-ref");
    let other: crate::agent::AgentInstance = serde_json::from_value(other).unwrap();
    rig.runtime.owned.agent_store.restore_agent(other.clone());
    let mut agents = room.agents().to_vec();
    agents.push(other.clone());
    room.set_agents(agents);
    room.mirror_agent_prompt_state(
        other.id(),
        Some(crate::session::PromptQueueItem::new(
            "available-active",
            &rig.attachment_id,
            other.id(),
            "holding",
            crate::session::PromptStatus::Running,
        )),
        Default::default(),
    );
    rig.runtime
        .owned
        .session_store
        .write()
        .restore_session(room.clone());
    rig.runtime
        .owned
        .prompt_state_owner
        .restore_session_state(&room);
    let mut request = rig.request("unused");
    request.agent_id = other.id().into();
    request.source = AgentTriggerSourceRequest::Notification {
        source: AgentTriggerNotificationSource::App {
            installation_id: catalog.installation_id().into(),
            event_name: "changed".into(),
        },
        options: Vec::new(),
        once: false,
    };
    let LocalDaemonResponse::AgentTriggerCreated {
        trigger: available, ..
    } = rig
        .runtime
        .create_agent_trigger(request, "local")
        .await
        .unwrap()
    else {
        panic!()
    };
    for n in 0..crate::runtime::prompt_state::PROMPT_QUEUE_LIMIT {
        rig.runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &room,
                crate::session::PromptQueueItem::new(
                    format!("full-{n}"),
                    &rig.attachment_id,
                    &rig.agent_id,
                    "ordinary backlog",
                    crate::session::PromptStatus::Queued,
                ),
                true,
            )
            .unwrap();
    }
    let blocked = rig.emit_app(catalog.clone(), &full, "full-subscriber");
    let live = rig.emit_app(catalog.clone(), &available, "available-subscriber");
    rig.runtime
        .route_app_agent_installation("local", catalog.clone())
        .await
        .expect("one full queue must not abort an installation pass");
    let current = store
        .app_event_candidate("local", catalog.clone(), &blocked.receipt_id)
        .unwrap();
    assert_eq!(current.receipt().expires_at_ms, blocked.expires_at_ms);
    assert_eq!(current.receipt().attempts, 0);
    assert!(
        store
            .app_event_candidate("local", catalog, &live.receipt_id)
            .unwrap()
            .receipt()
            .queued_prompt_id
            .is_some(),
        "the independent subscriber is reached in the same bounded pass"
    );
}

#[tokio::test]
async fn r6_notification_deadline_survives_queue_recovery_and_blocks_promotion_and_steer() {
    for app in [false, true] {
        for steer in [false, true] {
            let config = super::super::agent_trigger_runtime_state::tests::durable_state_config(
                "r6-notification-expiry",
            );
            let (root, runtime, session_id, agent_id, attachment_id, _, _) = super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(config.clone(), &[]).await;
            let mut rig = Rig {
                _root: root,
                runtime,
                session_id,
                agent_id,
                attachment_id,
                active_prompt_id: String::new(),
                run_id: String::new(),
            };
            let expected_deadline = if app {
                let catalog = crate::durable_state::app_state::fixture_room_event_catalog(
                    &rig.runtime.owned.durable_state_store,
                    "local",
                );
                let trigger = rig.app_trigger(&catalog).await;
                let receipt = rig.emit_app(catalog.clone(), &trigger, "expiry");
                rig.runtime
                    .route_app_agent_installation("local", catalog)
                    .await
                    .unwrap();
                Some(receipt.expires_at_ms)
            } else {
                let workflow = rig.workflow_with_exit("expiry-pipeline");
                let source = rig.register(&workflow);
                rig.runtime
                    .create_agent_trigger(rig.request(&source), "local")
                    .await
                    .unwrap();
                rig.complete(&workflow, "expiry-run", "expiry");
                rig.pass().await;
                None
            };
            let mut room = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
            let (_, queued) = rig
                .runtime
                .owned
                .prompt_state_owner
                .state_parts(&room, &rig.agent_id);
            assert_eq!(queued.len(), 1);
            let id = queued[0].id().to_owned();
            let mut bytes = serde_json::to_value(
                crate::durable_prompt_state::DurablePromptStateEventPayload::capture(
                    &room,
                    &rig.agent_id,
                    &rig.runtime.owned.prompt_state_owner,
                ),
            )
            .unwrap();
            let private = bytes["private_states"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|value| value["prompt_id"] == id)
                .unwrap();
            let deadline = private["notification_deadline_ms"].as_u64().expect(
                "the kernel owns a durable notification deadline, beyond quoted prompt text",
            );
            assert!(deadline > crate::session::unix_epoch_ms());
            if let Some(expected) = expected_deadline {
                assert_eq!(deadline, expected);
            }
            private["notification_deadline_ms"] =
                serde_json::json!(crate::session::unix_epoch_ms().saturating_sub(1));
            let encoded = serde_json::to_vec(&bytes).unwrap();
            let mut recovered: crate::durable_prompt_state::DurablePromptStateEventPayload =
                serde_json::from_slice(&encoded).unwrap();
            recovered.restore_private_states();
            room.mirror_agent_prompt_state(
                &rig.agent_id,
                if steer { recovered.active_prompt } else { None },
                recovered.queued_prompts,
            );
            rig.runtime
                .owned
                .session_store
                .write()
                .restore_session(room.clone());
            rig.runtime
                .owned
                .prompt_state_owner
                .restore_session_state(&room);
            rig.runtime
                .owned
                .persist_prompt_session_state(&room, &rig.agent_id)
                .unwrap();
            if steer {
                rig.runtime
                    .with_app_side_effect(|app| app.save_durable_state_snapshot())
                    .await
                    .unwrap();
            }
            let mut restart_config = config.clone();
            let restart_path = config
                .test_state_dir()
                .join("r6-notification-expiry-restart.db")
                .display()
                .to_string();
            rusqlite::Connection::open(rig.runtime.owned.durable_state_store.path())
                .unwrap()
                .execute("VACUUM INTO ?1", rusqlite::params![restart_path])
                .unwrap();
            restart_config.user_config.state.path = Some(restart_path);
            let app = crate::app::DaemonApp::bootstrap(restart_config).unwrap();
            rig.runtime = super::super::local_prompt_dispatch_runtime::tests::owned_runtime_state(
                &std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            )
            .await;
            assert_eq!(rig.queued_prompts().len(), 1, "the real kernel bootstrap restores the expired queued item and its private metadata");
            if steer {
                assert!(
                    rig.runtime
                        .owned
                        .steer_queued_prompt(
                            &rig.session_id,
                            &rig.agent_id,
                            &rig.attachment_id,
                            &id
                        )
                        .is_err(),
                    "expired occurrence must not steer after recovery"
                );
            } else {
                assert!(
                    rig.runtime
                        .owned
                        .advance_queued_prompt_dispatch_for_head(
                            &rig.session_id,
                            &rig.agent_id,
                            "expired-provider",
                            None
                        )
                        .unwrap()
                        .is_none(),
                    "expired occurrence must not promote after recovery"
                );
            }
            assert!(
                rig.queued_prompts().is_empty(),
                "expiry removes the queued row durably"
            );
            let room = rig
                .runtime
                .owned
                .session_store
                .get_session(&rig.session_id)
                .unwrap();
            assert!(room
                .queued_prompts_for_agent(&rig.agent_id)
                .is_none_or(|queued| queued.is_empty()));
        }
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: a worker may act before its Steer acknowledgement arrives.
impl Rig {
    fn remote_steer_intent(
        &self,
        prompt: &str,
    ) -> (
        super::prompt_queue_owned_state::RemoteQueuedPromptSteerPreparation,
        u64,
    ) {
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "notification-worker".into(),
            worker_machine_id: "notification-machine".into(),
            execution_lease_id: "notification-lease".into(),
            leased_agent_id: "notification-agent".into(),
            active_worker_provider_run_id: Some("notification-run".into()),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        self.runtime
            .owned
            .agent_store
            .bind_remote_execution(&self.agent_id, binding.clone())
            .unwrap();
        let prepared = self
            .runtime
            .owned
            .prepare_remote_queued_prompt_steer(
                &self.session_id,
                &self.agent_id,
                &self.attachment_id,
                prompt,
                None,
            )
            .unwrap()
            .unwrap();
        let reservation = self
            .runtime
            .owned
            .reserve_remote_queued_prompt_steer(
                &self.session_id,
                &self.agent_id,
                &self.attachment_id,
                prompt,
                &prepared,
            )
            .unwrap();
        self.runtime
            .owned
            .mark_remote_queued_prompt_steer_uncertain(
                &self.session_id,
                &self.agent_id,
                &prepared.prompt,
                reservation,
                prepared.target_active_prompt_id.clone(),
                binding.active_worker_provider_run_id,
                binding.worker_kernel_id,
                binding.worker_machine_id,
                binding.execution_lease_id,
                binding.leased_agent_id,
            )
            .unwrap();
        (prepared, reservation)
    }
}

#[tokio::test]
async fn r7_remote_notification_lineage_precedes_a_lost_steer_acknowledgement() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "remote-first", "released");
    rig.pass().await;
    let room = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let queued = rig
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&room, &rig.agent_id)
        .1[0]
        .id()
        .to_owned();
    let (prepared, reservation) = rig.remote_steer_intent(&queued);
    // The worker accepted the send, but its acknowledgement is lost: do not call finish.
    prepared.prompt.release_remote_steer(reservation);
    assert!(prepared.prompt.remote_steer_outcome_uncertainty().is_some());
    let invocation = rig
        .runtime
        .owned
        .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
        .unwrap()
        .expect("the worker can invoke a workflow before its Steer acknowledgement");
    let ancestry: Vec<String> =
        serde_json::from_value(invocation.input["ancestry"].clone()).unwrap();
    assert!(ancestry.contains(&format!("agent:{}", rig.agent_id)));
    rig.complete_with_invocation(&workflow, "remote-loop", "heard", Some(invocation));
    rig.pass().await;
    assert_eq!(
        rig.queued_prompts().len(),
        2,
        "row 599: the run the steered turn started reaches the agent"
    );
    assert_eq!(
        rig.runtime
            .owned
            .durable_state_store
            .agent_notification_ancestry(&rig.session_id, &prepared.target_active_prompt_id)
            .unwrap()
            .unwrap()
            .len(),
        1
    );
}

// MP-08 / MP-09 / MP-10 / MP-11: a proven rejection takes back the lineage given to the active turn.
#[tokio::test]
async fn a_proven_remote_steer_rejection_removes_its_provisional_lineage() {
    for exact_receipt in [false, true] {
        let rig = rig().await;
        let workflow = rig.workflow_with_exit("pipeline");
        let source = rig.register(&workflow);
        rig.runtime
            .create_agent_trigger(rig.request(&source), "local")
            .await
            .unwrap();
        rig.complete(&workflow, "first", "released");
        rig.pass().await;
        let room = rig
            .runtime
            .owned
            .session_store
            .get_session(&rig.session_id)
            .unwrap();
        let queued = rig
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&room, &rig.agent_id)
            .1[0]
            .id()
            .to_owned();
        let (prepared, reservation) = rig.remote_steer_intent(&queued);
        let store = &rig.runtime.owned.durable_state_store;
        assert!(
            store
                .agent_notification_ancestry(&rig.session_id, &prepared.target_active_prompt_id)
                .unwrap()
                .is_some(),
            "the send intent binds the lineage before the worker answers"
        );
        if exact_receipt {
            rig.runtime
                .owned
                .reconcile_remote_queued_prompt_steer_receipt(
                    &rig.session_id,
                    &rig.agent_id,
                    &queued,
                    &crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: queued.clone(),
                        worker_provider_run_id: "notification-run".into(),
                        phase:
                            crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerRejected,
                        target_home_prompt_id: Some(prepared.target_active_prompt_id.clone()),
                        execution_lease_id: Some("notification-lease".into()),
                    },
                )
                .unwrap();
        } else {
            rig.runtime
                .owned
                .clear_remote_queued_prompt_steer_uncertainty(
                    &rig.session_id,
                    &rig.agent_id,
                    &prepared.prompt,
                    reservation,
                )
                .unwrap();
        }
        assert!(
            store
                .agent_notification_ancestry(&rig.session_id, &prepared.target_active_prompt_id)
                .unwrap()
                .is_none(),
            "the active turn never received the input (exact receipt: {exact_receipt})"
        );
        assert!(rig
            .runtime
            .owned
            .inherit_agent_notification_ancestry(Some(&rig.agent_id), "entry", None)
            .unwrap()
            .is_none());
        rig.complete(&workflow, "after-rejection", "released again");
        rig.pass().await;
        let queued = rig.queued_prompts();
        assert!(
            queued.iter().any(|text| text.contains("released again")),
            "a workflow the original turn invoked still notifies (exact receipt: {exact_receipt}): {queued:?}"
        );
    }
}

/// A notification sent into a running turn on another machine that restarted inside the delivery:
/// it is not sent again, the conversation says so and the notification counts as not confirmed.
#[tokio::test]
async fn a_remote_steer_the_worker_lost_inside_its_delivery_is_not_sent_again() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "first", "released");
    rig.pass().await;
    let owned = &rig.runtime.owned;
    let room = owned.session_store.get_session(&rig.session_id).unwrap();
    let queued = owned.prompt_state_owner.state_parts(&room, &rig.agent_id).1[0]
        .id()
        .to_owned();
    let (prepared, reservation) = rig.remote_steer_intent(&queued);
    prepared.prompt.release_remote_steer(reservation);
    let receipt = crate::transport::relay_peer::LeasedPromptReceipt {
        home_prompt_id: queued.clone(),
        worker_provider_run_id: "notification-run".into(),
        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
            crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
        ),
        target_home_prompt_id: Some(prepared.target_active_prompt_id.clone()),
        execution_lease_id: Some("notification-lease".into()),
    };
    for _ in 0..2 {
        owned
            .reconcile_remote_queued_prompt_steer_receipt(
                &rig.session_id,
                &rig.agent_id,
                &queued,
                &receipt,
            )
            .unwrap();
    }
    assert!(
        rig.queued_prompts().is_empty(),
        "{:?}",
        rig.queued_prompts()
    );
    let events = owned
        .operational_history_store
        .load_session_events(&rig.session_id, Some(&rig.agent_id))
        .unwrap();
    let with = |text: &str| {
        events
            .iter()
            .filter(|event| format!("{event:?}").contains(text))
            .count()
    };
    assert_eq!(with(super::steer_delivery_notes::TURN_ENDED_FIRST), 1);
    rig.pass().await;
    assert!(rig.queued_prompts().is_empty(), "it is not fired again");
}

#[tokio::test]
async fn r7_app_agent_receipts_recognize_local_and_remote_general_steer() {
    use crate::durable_state::app_automations::AppAutomationMutation;
    use chariox_app_runtime::app_outbox::ReceiptState;
    for mode in ["local", "remote", "remote_recovered"] {
        for late_association in [false, true] {
            let rig = rig().await;
            let store = &rig.runtime.owned.durable_state_store;
            let catalog =
                crate::durable_state::app_state::fixture_room_event_catalog(store, "local");
            let trigger = rig.app_trigger(&catalog).await;
            let emitted = rig.emit_app(catalog.clone(), &trigger, "general-steer");
            let queued = if late_association {
                rig.runtime.queue_agent_notification_input(&rig.session_id, trigger.id(), &emitted.receipt_id, serde_json::json!({"installation_id":catalog.installation_id(),"event_name":"changed","occurrence_id":emitted.occurrence_id,"occurred_at_ms":emitted.occurred_at_ms,"deadline_ms":emitted.expires_at_ms,"payload":{"text":"general-steer"}}), unpaused()).await.unwrap().unwrap()
            } else {
                rig.runtime
                    .route_app_agent_installation("local", catalog.clone())
                    .await
                    .unwrap();
                store
                    .app_event_candidate("local", catalog.clone(), &emitted.receipt_id)
                    .unwrap()
                    .receipt()
                    .queued_prompt_id
                    .clone()
                    .unwrap()
            };
            if mode == "local" {
                let prepared = rig
                    .runtime
                    .owned
                    .prepare_local_queued_prompt_steer(
                        &rig.session_id,
                        &rig.agent_id,
                        &rig.attachment_id,
                        &queued,
                    )
                    .unwrap();
                let sequence = rig
                    .runtime
                    .owned
                    .record_local_queued_prompt_steer(&prepared)
                    .unwrap();
                rig.runtime
                    .owned
                    .finish_local_queued_prompt_steer(&prepared, sequence)
                    .unwrap();
            } else {
                let (prepared, reservation) = rig.remote_steer_intent(&queued);
                if mode == "remote" {
                    rig.runtime
                        .owned
                        .finish_remote_queued_prompt_steer(
                            &rig.session_id,
                            &rig.agent_id,
                            &rig.attachment_id,
                            &prepared,
                            &prepared.remote_execution,
                            reservation,
                            &prepared.provider_run_id,
                        )
                        .unwrap();
                } else {
                    prepared.prompt.release_remote_steer(reservation);
                    let receipt = crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: queued.clone(),
                        worker_provider_run_id: prepared.provider_run_id.clone(),
                        phase:
                            crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerAccepted,
                        target_home_prompt_id: Some(prepared.target_active_prompt_id.clone()),
                        execution_lease_id: Some(
                            prepared.remote_execution.execution_lease_id.clone(),
                        ),
                    };
                    assert!(matches!(rig.runtime.owned.reconcile_remote_queued_prompt_steer_receipt(&rig.session_id, &rig.agent_id, &queued, &receipt).unwrap(), super::prompt_queue_owned_state::RemoteQueuedPromptSteerReceiptSettlement::Accepted));
                }
            }
            if late_association {
                store
                    .mutate_app_automation(
                        "local",
                        catalog.clone(),
                        AppAutomationMutation::AgentQueued {
                            receipt: emitted.clone(),
                            prompt_id: queued,
                        },
                        crate::runtime::app_operation_budget::AppOperationBudget::from_supervisor(
                            || false,
                        ),
                    )
                    .unwrap();
            }
            assert_eq!(store.app_event_candidate("local", catalog.clone(), &emitted.receipt_id).unwrap().receipt().state, ReceiptState::Delivered, "general Steer delivered the App notification ({mode}, late_association={late_association})");
            assert_eq!(
                rig.lineage_of_the_active_agent(),
                vec![format!("agent:{}", rig.agent_id)],
                "the steered turn keeps the App notification's lineage ({mode}, late_association={late_association})"
            );
            let workflow = rig.workflow_with_exit("reply");
            let source = rig.register(&workflow);
            rig.runtime
                .create_agent_trigger(rig.request(&source), "local")
                .await
                .unwrap();
            rig.assert_the_start_carries_the_lineage(&workflow).await;
        }
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: settling the receipt after a Steer keeps the steered turn's lineage.
#[tokio::test]
async fn a_steer_before_the_receipt_settles_keeps_the_steered_turn_lineage() {
    for remote in [false, true] {
        let rig = rig().await;
        let workflow = rig.workflow_with_exit("pipeline");
        let source = rig.register(&workflow);
        rig.runtime
            .create_agent_trigger(rig.request(&source), "local")
            .await
            .unwrap();
        rig.complete(&workflow, "steer-early", "released");
        let (subscription, envelope, queued) = rig.admit_workflow_notification_unsettled().await;
        if remote {
            let (prepared, reservation) = rig.remote_steer_intent(&queued);
            rig.runtime
                .owned
                .finish_remote_queued_prompt_steer(
                    &rig.session_id,
                    &rig.agent_id,
                    &rig.attachment_id,
                    &prepared,
                    &prepared.remote_execution,
                    reservation,
                    &prepared.provider_run_id,
                )
                .unwrap();
        } else {
            rig.runtime
                .owned
                .steer_queued_prompt(&rig.session_id, &rig.agent_id, &rig.attachment_id, &queued)
                .unwrap();
        }
        rig.runtime
            .settle_agent_notification(&subscription, &envelope, &queued)
            .unwrap();
        let lineage = rig.lineage_of_the_active_agent();
        assert_eq!(lineage.last().unwrap(), &format!("agent:{}", rig.agent_id));
        let room = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
        assert!(
            lineage.contains(&store::workflow_identity(
                room.host_daemon_id(),
                &rig.session_id,
                &workflow
            )),
            "remote={remote}"
        );
        rig.assert_the_start_carries_the_lineage(&workflow).await;
    }
}

impl Rig {
    /// The notification pump up to the old association point: the prompt for the
    /// accepted occurrence is admitted, its receipt is not settled yet.
    async fn admit_workflow_notification_unsettled(
        &self,
    ) -> (
        WorkflowNotificationSubscription,
        crate::local::WorkflowNotificationEnvelope,
        String,
    ) {
        self.runtime.owned.route_workflow_notifications();
        let store = &self.runtime.owned.durable_state_store;
        let (subscription, envelope) = store
            .notification_candidates(true, crate::session::unix_epoch_ms(), 8)
            .unwrap()
            .into_iter()
            .find(|(subscription, _)| {
                subscription.target_kind == WorkflowNotificationTargetKind::Agent
            })
            .expect("an accepted occurrence for the agent");
        let receipt = store::receipt_id(&subscription, &envelope).unwrap();
        let prompt = self
            .runtime
            .queue_agent_notification_input(
                &subscription.session_id,
                subscription.trigger_id.as_deref().unwrap(),
                &receipt,
                serde_json::to_value(&envelope).unwrap(),
                unpaused(),
            )
            .await
            .unwrap()
            .expect("the notification prompt is admitted");
        (subscription, envelope, prompt)
    }

    /// The App router up to its old association point.
    async fn admit_app_notification_unsettled(
        &self,
    ) -> (
        std::sync::Arc<chariox_app_runtime::app_outbox::EventCatalog>,
        chariox_app_runtime::app_outbox::Receipt,
    ) {
        let catalog = crate::durable_state::app_state::fixture_room_event_catalog(
            &self.runtime.owned.durable_state_store,
            "local",
        );
        let trigger = self.app_trigger(&catalog).await;
        let receipt = self.emit_app(catalog.clone(), &trigger, "unsettled");
        self.runtime
            .queue_agent_notification_input(
                &self.session_id,
                trigger.id(),
                &receipt.receipt_id,
                serde_json::json!({"installation_id":catalog.installation_id(),"event_name":"changed","occurrence_id":receipt.occurrence_id,"occurred_at_ms":receipt.occurred_at_ms,"deadline_ms":receipt.expires_at_ms,"payload":{"text":"unsettled"}}), unpaused())
            .await
            .unwrap()
            .expect("the App notification prompt is admitted");
        (catalog, receipt)
    }

    /// What happens to an admitted notification prompt before its receipt settles.
    async fn end_the_admitted_notification(&self, outcome: &str, prompt: &str) {
        match outcome {
            "queued" => {}
            "completed" => {
                // The provider turn-end settlement: the running turn ends and the
                // notification starts, then the notification's own turn ends.
                let room = self
                    .runtime
                    .owned
                    .session_snapshot(&self.session_id)
                    .unwrap();
                let (active, queued) = self
                    .runtime
                    .owned
                    .prompt_state_owner
                    .state_parts(&room, &self.agent_id);
                let running = active.unwrap().id().to_owned();
                let next = queued
                    .iter()
                    .find(|item| item.id() == prompt)
                    .unwrap()
                    .clone();
                let started = self
                    .runtime
                    .complete_local_prompt_with_queued_advance_if_matches(
                        &self.session_id,
                        &self.agent_id,
                        None,
                        &next,
                        Some(&running),
                    )
                    .await
                    .unwrap()
                    .expect("the running turn completes");
                assert_eq!(
                    started
                        .completion
                        .started_next
                        .map(|item| item.id().to_owned()),
                    Some(prompt.to_owned())
                );
                self.runtime
                    .owned
                    .complete_local_prompt_without_advance_if_matches(
                        &self.session_id,
                        &self.agent_id,
                        None,
                        Some(prompt),
                    )
                    .unwrap()
                    .expect("the notification turn completes");
            }
            "steered" => {
                self.runtime
                    .owned
                    .steer_queued_prompt(
                        &self.session_id,
                        &self.agent_id,
                        &self.attachment_id,
                        prompt,
                    )
                    .unwrap();
            }
            "cancelled" => {
                self.runtime
                    .owned
                    .cancel_queued_prompt(
                        &self.session_id,
                        &self.agent_id,
                        &self.attachment_id,
                        prompt,
                    )
                    .unwrap();
            }
            other => unreachable!("{other}"),
        }
        assert!(
            outcome == "queued" || self.queued_prompts().is_empty(),
            "{outcome}"
        );
    }

    /// State and prompt of every agent notification receipt.
    fn notification_receipts(&self) -> Vec<(String, Option<String>)> {
        let db = rusqlite::Connection::open(self.runtime.owned.durable_state_store.path()).unwrap();
        let mut query = db
            .prepare("SELECT state,queued_prompt_id FROM app_outbox WHERE source_kind IN ('workflow_completion','app_event') ORDER BY receipt_id")
            .unwrap();
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// The provider takes the admitted notification prompt as its next turn.
    fn start_the_queued_notification(&self) {
        let room = self
            .runtime
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap();
        let state = &self.runtime.owned.prompt_state_owner;
        state
            .complete_active_prompt_only(&room, &self.agent_id)
            .unwrap();
        state
            .activate_next_queued_prompt(&room, &self.agent_id, None)
            .unwrap();
    }

    /// The agent starts `workflow` from its active turn: the run carries the turn's lineage
    /// with the agent last, and its end reaches the agent (row 599: not a loop).
    async fn assert_the_start_carries_the_lineage(&self, workflow: &str) {
        let invocation = self
            .runtime
            .owned
            .inherit_agent_notification_ancestry(Some(&self.agent_id), "entry", None)
            .unwrap()
            .expect("the active prompt came from a notification");
        let ancestry: Vec<String> =
            serde_json::from_value(invocation.input["ancestry"].clone()).unwrap();
        assert_eq!(ancestry.last(), Some(&format!("agent:{}", self.agent_id)));
        let queued = self.queued_prompts().len();
        self.complete_with_invocation(workflow, "cycle", "done", Some(invocation));
        self.pass().await;
        assert_eq!(
            self.queued_prompts().len(),
            queued + 1,
            "A -> W -> A reaches A"
        );
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: a fast provider may invoke a workflow before the pump settles the receipt.
#[tokio::test]
async fn a_workflow_invoked_before_the_receipt_settles_keeps_the_notification_lineage() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "first", "released");
    rig.admit_workflow_notification_unsettled().await;
    rig.start_the_queued_notification();
    let lineage = rig.lineage_of_the_active_agent();
    assert_eq!(lineage.last().unwrap(), &format!("agent:{}", rig.agent_id));
    let room = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    assert!(lineage.contains(&store::workflow_identity(
        room.host_daemon_id(),
        &rig.session_id,
        &workflow
    )));
    rig.assert_the_start_carries_the_lineage(&workflow).await;
}

// MP-08 / MP-09 / MP-10 / MP-11: a crash between admission and settlement keeps the admitted prompt's lineage.
#[tokio::test]
async fn a_restart_between_admission_and_settlement_keeps_the_notification_lineage() {
    for app in [false, true] {
        let config = super::super::agent_trigger_runtime_state::tests::durable_state_config(
            "n2-lineage-recovery",
        );
        let (root, runtime, session_id, agent_id, attachment_id, _, _) =
            super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
                config.clone(),
                &[],
            )
            .await;
        let mut rig = Rig {
            _root: root,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id: String::new(),
            run_id: String::new(),
        };
        let workflow = rig.workflow_with_exit("recovery-pipeline");
        let source = rig.register(&workflow);
        if app {
            rig.admit_app_notification_unsettled().await;
        } else {
            rig.runtime
                .create_agent_trigger(rig.request(&source), "local")
                .await
                .unwrap();
            rig.complete(&workflow, "first", "released");
            rig.admit_workflow_notification_unsettled().await;
        }
        let mut restart_config = config.clone();
        let restart_path = config
            .test_state_dir()
            .join("n2-lineage-recovery-restart.db")
            .display()
            .to_string();
        rusqlite::Connection::open(rig.runtime.owned.durable_state_store.path())
            .unwrap()
            .execute("VACUUM INTO ?1", rusqlite::params![restart_path])
            .unwrap();
        restart_config.user_config.state.path = Some(restart_path);
        let restarted = crate::app::DaemonApp::bootstrap(restart_config).unwrap();
        rig.runtime = super::super::local_prompt_dispatch_runtime::tests::owned_runtime_state(
            &std::sync::Arc::new(tokio::sync::Mutex::new(restarted)),
        )
        .await;
        assert_eq!(
            rig.queued_prompts().len(),
            1,
            "recovery restores the admitted notification prompt"
        );
        rig.start_the_queued_notification();
        assert_eq!(
            rig.lineage_of_the_active_agent().last().unwrap(),
            &format!("agent:{}", rig.agent_id),
            "app: {app}"
        );
        if app {
            rig.runtime
                .create_agent_trigger(rig.request(&source), "local")
                .await
                .unwrap();
        }
        rig.assert_the_start_carries_the_lineage(&workflow).await;
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: a receipt that names its admitted prompt is settled from it, never fired again.
#[tokio::test]
async fn an_admitted_receipt_is_settled_from_its_prompt_after_a_restart() {
    for outcome in ["queued", "completed", "steered", "cancelled"] {
        let config = super::super::agent_trigger_runtime_state::tests::durable_state_config(
            "n1-admission-fence",
        );
        let (root, runtime, session_id, agent_id, attachment_id, _, _) =
            super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
                config.clone(),
                &[],
            )
            .await;
        let mut rig = Rig {
            _root: root,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id: String::new(),
            run_id: String::new(),
        };
        let workflow = rig.workflow_with_exit("fence-pipeline");
        let source = rig.register(&workflow);
        rig.runtime
            .create_agent_trigger(rig.request(&source), "local")
            .await
            .unwrap();
        rig.complete(&workflow, "first", "released");
        let (_, _, prompt) = rig.admit_workflow_notification_unsettled().await;
        rig.end_the_admitted_notification(outcome, &prompt).await;
        let mut restart_config = config.clone();
        let restart_path = config
            .test_state_dir()
            .join("n1-admission-fence-restart.db")
            .display()
            .to_string();
        rusqlite::Connection::open(rig.runtime.owned.durable_state_store.path())
            .unwrap()
            .execute("VACUUM INTO ?1", rusqlite::params![restart_path])
            .unwrap();
        restart_config.user_config.state.path = Some(restart_path);
        let restarted = crate::app::DaemonApp::bootstrap(restart_config).unwrap();
        rig.runtime = super::super::local_prompt_dispatch_runtime::tests::owned_runtime_state(
            &std::sync::Arc::new(tokio::sync::Mutex::new(restarted)),
        )
        .await;
        rig.pass().await;
        assert_eq!(
            rig.queued_prompts().len(),
            usize::from(outcome == "queued"),
            "no second prompt for the occurrence ({outcome}): {:?} {:?}",
            rig.queued_prompts(),
            rig.notification_receipts()
        );
        let receipts = rig.notification_receipts();
        assert_eq!(receipts.len(), 1, "{outcome}");
        assert!(
            !["accepted", "retryable"].contains(&receipts[0].0.as_str())
                && receipts[0].1.as_deref() == Some(prompt.as_str()),
            "the receipt is settled from its admitted prompt ({outcome}): {receipts:?}"
        );
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: the App router settles an admitted receipt from its prompt.
#[tokio::test]
async fn an_admitted_app_receipt_is_settled_from_its_prompt() {
    use chariox_app_runtime::app_outbox::ReceiptState;
    for outcome in ["queued", "completed", "steered", "cancelled"] {
        let rig = rig().await;
        let (catalog, receipt) = rig.admit_app_notification_unsettled().await;
        let store = &rig.runtime.owned.durable_state_store;
        let prompt = store
            .admitted_agent_notification_prompt(&receipt.receipt_id)
            .unwrap()
            .expect("admission names the prompt");
        rig.end_the_admitted_notification(outcome, &prompt).await;
        rig.runtime
            .route_app_agent_installation("local", catalog.clone())
            .await
            .unwrap();
        assert_eq!(
            rig.queued_prompts().len(),
            usize::from(outcome == "queued"),
            "no second prompt for the occurrence ({outcome})"
        );
        let settled = store
            .app_event_candidate("local", catalog, &receipt.receipt_id)
            .unwrap()
            .receipt()
            .clone();
        assert_ne!(settled.state, ReceiptState::Accepted, "{outcome}");
        assert_ne!(settled.state, ReceiptState::Retryable, "{outcome}");
        assert_eq!(settled.queued_prompt_id, Some(prompt), "{outcome}");
    }
}

// MP-08 / MP-09 / MP-10 / MP-11: an App notification is in the lineage before the router settles its receipt.
#[tokio::test]
async fn an_app_notified_workflow_invoked_before_the_receipt_settles_carries_the_lineage() {
    let rig = rig().await;
    rig.admit_app_notification_unsettled().await;
    rig.start_the_queued_notification();
    assert_eq!(
        rig.lineage_of_the_active_agent(),
        vec![format!("agent:{}", rig.agent_id)]
    );
    let workflow = rig.workflow_with_exit("reply");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.assert_the_start_carries_the_lineage(&workflow).await;
}

// MP-08 / MP-09 / MP-10 / MP-11: the commit that releases a rejected Steer's queue hold also ends its lineage.
#[tokio::test]
async fn a_persisted_steer_rejection_survives_recovery_without_its_provisional_lineage() {
    let config =
        super::super::agent_trigger_runtime_state::tests::durable_state_config("n3b-rejection");
    let (root, runtime, session_id, agent_id, attachment_id, _, _) =
        super::super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config(
            config.clone(),
            &[],
        )
        .await;
    let mut rig = Rig {
        _root: root,
        runtime,
        session_id,
        agent_id,
        attachment_id,
        active_prompt_id: String::new(),
        run_id: String::new(),
    };
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.complete(&workflow, "first", "released");
    rig.pass().await;
    let room = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    let notification = rig
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&room, &rig.agent_id)
        .1[0]
        .id()
        .to_owned();
    let (prepared, reservation) = rig.remote_steer_intent(&notification);
    let target = prepared.target_active_prompt_id.clone();
    // Only the durable rejection lands; nothing runs after it, as in a crash.
    let (_, queued) = rig
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&room, &rig.agent_id);
    queued[0]
        .clear_remote_steer_outcome_uncertainty(reservation)
        .expect("the reserved uncertain send");
    rig.runtime
        .owned
        .mirror_prompt_owner_agent_state(&rig.session_id, &rig.agent_id)
        .unwrap();
    let mut restart_config = config.clone();
    let restart_path = config
        .test_state_dir()
        .join("n3b-rejection-restart.db")
        .display()
        .to_string();
    rusqlite::Connection::open(rig.runtime.owned.durable_state_store.path())
        .unwrap()
        .execute("VACUUM INTO ?1", rusqlite::params![restart_path])
        .unwrap();
    restart_config.user_config.state.path = Some(restart_path);
    let restarted = crate::app::DaemonApp::bootstrap(restart_config).unwrap();
    rig.runtime = super::super::local_prompt_dispatch_runtime::tests::owned_runtime_state(
        &std::sync::Arc::new(tokio::sync::Mutex::new(restarted)),
    )
    .await;
    assert!(
        rig.runtime
            .owned
            .durable_state_store
            .agent_notification_ancestry(&rig.session_id, &target)
            .unwrap()
            .is_none(),
        "the original turn never received the rejected input"
    );
    rig.complete(&workflow, "after-rejection", "released again");
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(
        queued[0].contains("2 new messages:"),
        "a workflow the original turn invoked still notifies: {}",
        queued[0]
    );
}

#[tokio::test]
async fn a_remote_agent_follow_the_source_does_not_confirm_is_reconciled_as_absent() {
    let rig = rig().await;
    let owner = "local";
    let home = rig.runtime.owned.config_projection.snapshot().daemon_id;
    let subscription = WorkflowNotificationSubscription {
        subscription_id: "sub-unconfirmed".into(),
        source_id: "wf_source_remote".into(),
        owner_user_id: owner.into(),
        created_by_user_id: owner.into(),
        target_kernel_id: home.clone(),
        target_kind: WorkflowNotificationTargetKind::Agent,
        session_id: rig.session_id.clone(),
        workflow_id: String::new(),
        publication_id: "trigger-unconfirmed".into(),
        endpoint_id: rig.agent_id.clone(),
        queue_id: AGENT_QUEUE_ID.into(),
        source_available: true,
        source_kernel_id: "remote-kernel".into(),
        agent_id: Some(rig.agent_id.clone()),
        trigger_id: Some("trigger-unconfirmed".into()),
    };
    assert!(rig
        .runtime
        .subscribe_agent_notification(&home, subscription)
        .await
        .is_err());
    let (_, active, _) = rig
        .runtime
        .owned
        .durable_state_store
        .notification_inventory(owner)
        .unwrap();
    assert!(active.is_empty(), "the refused follow stays active");
    let crate::durable_state::workflow_notifications::NotificationOutcome::Reconciles(due) = rig
        .runtime
        .owned
        .durable_state_store
        .notify(NotificationOperation::ClaimRemoteReconciles {
            now: 1_000,
            limit: 8,
        })
        .unwrap()
    else {
        panic!("a claim answers with the due reconciliations");
    };
    assert_eq!(
        due.len(),
        1,
        "the source may hold a row nothing here knows of"
    );
    assert!(due[0].desired.is_none());
    assert_eq!(due[0].source_kernel_id, "remote-kernel");
}

// MP-08 / MP-09 / MP-10 / MP-11 (W1): a thread that holds the session store and checks an agent
// notification target must finish while another thread waits to write. The std lock queues a
// reader behind a waiting writer, so a second read taken under the first never returns.
#[tokio::test]
async fn the_agent_target_check_under_a_held_session_read_completes_while_a_writer_waits() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    let subscription = rig.subscriptions().remove(0);
    let owned = rig.runtime.owned.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let reader = {
        let owned = owned.clone();
        std::thread::spawn(move || {
            let sessions = owned.session_store.read();
            ready_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            let live = sessions
                .get_session(&subscription.session_id)
                .is_ok_and(|session| owned.agent_notification_target_live(&session, &subscription));
            drop(sessions);
            done_tx.send(live).unwrap();
        })
    };
    ready_rx.recv().unwrap();
    let writer = {
        let owned = owned.clone();
        std::thread::spawn(move || drop(owned.session_store.write()))
    };
    std::thread::sleep(std::time::Duration::from_millis(300));
    go_tx.send(()).unwrap();
    let live = done_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the target check re-locked the session store under a waiting writer");
    assert!(live);
    reader.join().unwrap();
    writer.join().unwrap();
}

// MP-08 / MP-09 / MP-10 / MP-11 (W1): accepting a local agent notification while the session
// store is written all the time (the output pump settling runs) never wedges the kernel.
#[tokio::test]
async fn accepting_agent_notifications_while_the_session_store_is_written_never_blocks() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    let subscription = rig.subscriptions().remove(0);
    let envelope = crate::local::WorkflowNotificationEnvelope {
        source_id: source,
        display_name: "pipeline".into(),
        occurrence_id: "occurrence-w1".into(),
        output: WorkflowOutputPayload::new("release approved", vec![]),
        ancestry: vec![],
        deadline_ms: crate::session::unix_epoch_ms() + 3_600_000,
    };
    let owned = rig.runtime.owned.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = {
        let (owned, stop) = (owned.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                drop(owned.session_store.write());
                std::thread::yield_now();
            }
        })
    };
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..2_000 {
            owned.accept_local_agent_notification(&subscription, &envelope);
        }
        done_tx.send(()).unwrap();
    });
    let finished = done_rx.recv_timeout(std::time::Duration::from_secs(30));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    finished.expect("accepting an agent notification waited on the session store for ever");
    writer.join().unwrap();
}

impl Rig {
    /// `/workflow trigger notification list ... detach <subscription-id>` of the one listener.
    async fn detach_subscription(&self) {
        let subscription = self.subscriptions().remove(0);
        let response = self
            .runtime
            .execute_workflow_notification_command(
                LocalDaemonRequest::DetachWorkflowNotification(DetachWorkflowNotificationRequest {
                    session_id: self.session_id.clone(),
                    subscription_id: subscription.subscription_id.clone(),
                }),
                "local",
            )
            .await
            .unwrap();
        assert!(matches!(
            response,
            LocalDaemonResponse::WorkflowNotificationDetached { subscription_id }
                if subscription_id == subscription.subscription_id
        ));
    }
}

// MP-08 / MP-09 / MP-10 / MP-11 (N1): the trigger is the agent's listener, so detaching its
// subscription from the notification list removes the trigger with it.
#[tokio::test]
async fn detaching_an_agent_notification_subscription_removes_its_trigger() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();

    rig.detach_subscription().await;

    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    assert!(
        session.agent_triggers().is_empty(),
        "the trigger outlived its subscription"
    );
    assert!(rig.subscriptions().is_empty());
}

// MP-08 / MP-09 / MP-10 / MP-11 (N1): subscribing again after a detach listens again.
#[tokio::test]
async fn subscribing_again_after_a_detach_queues_the_next_occurrence() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    rig.detach_subscription().await;

    rig.runtime
        .create_agent_trigger(rig.request(&source), "local")
        .await
        .unwrap();
    assert_eq!(rig.subscriptions().len(), 1);
    rig.complete(&workflow, "run-0", "release 0 approved");
    rig.pass().await;

    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(queued[0].contains("release 0 approved"), "{queued:?}");
}

// MP-08 / MP-10: turning a local source off or on updates the trigger that listens to it.
#[tokio::test]
async fn a_notification_trigger_follows_its_local_source_enabled_state() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let trigger = rig.trigger_on(&source).await;
    rig.runtime
        .sync_agent_notification_trigger_availability()
        .unwrap();
    assert!(rig.trigger_listening(&trigger));

    rig.set_source_enabled(&workflow, false).await;
    assert!(
        !rig.trigger_listening(&trigger),
        "a disabled source no longer reaches the trigger"
    );
    rig.set_source_enabled(&workflow, true).await;
    assert!(rig.trigger_listening(&trigger), "the trigger recovers");
}

async fn notification_trigger_after_source_room_removal(delete: bool) {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let receiver_worktree = crate::test_support::TestWorktree::new("notification-receiver");
    let request = receiver_worktree.session_request();
    let (receiver, agent) = rig
        .runtime
        .with_app_side_effect(move |app| {
            crate::app::KernelSessionService::new(app).create_session(request)
        })
        .await
        .unwrap();
    let mut request = rig.request(&source);
    request.session_id = receiver.id().into();
    request.agent_id = agent.id().into();
    let LocalDaemonResponse::AgentTriggerCreated { trigger, .. } = rig
        .runtime
        .create_agent_trigger(request, "local")
        .await
        .unwrap()
    else {
        panic!("notification trigger should be created")
    };
    let snapshot = || rig.runtime.owned.session_snapshot(receiver.id()).unwrap();
    assert!(trigger_listening_in(&snapshot(), trigger.id()));

    if delete {
        rig.runtime
            .delete_session_id(&rig.session_id)
            .await
            .unwrap();
    } else {
        rig.runtime.end_session(&rig.session_id).await.unwrap();
    }

    assert!(
        !trigger_listening_in(&snapshot(), trigger.id()),
        "a removed source Room must immediately mark another Room's trigger offline"
    );
    assert_eq!(snapshot().agent_triggers().len(), 1);
    assert_eq!(rig.subscriptions().len(), 1);
}

#[tokio::test]
async fn notification_trigger_after_source_room_removal_cases() {
    // MP-08 / MP-10 / MP-11: source removal updates listeners in other local Rooms too.
    {
        eprintln!("case: a_notification_trigger_follows_its_ended_source_room");
        notification_trigger_after_source_room_removal(false).await;
    }
    {
        eprintln!("case: a_notification_trigger_follows_its_deleted_source_room");
        notification_trigger_after_source_room_removal(true).await;
    }
}

// MP-08 / MP-10: a workflow whose exit stops completing runs no longer feeds its trigger.
#[tokio::test]
async fn a_notification_trigger_follows_the_removal_of_its_local_exit() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let trigger = rig.trigger_on(&source).await;
    rig.runtime
        .sync_agent_notification_trigger_availability()
        .unwrap();
    assert!(rig.trigger_listening(&trigger));

    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    let exit = session
        .workflow(&workflow)
        .unwrap()
        .nodes()
        .iter()
        .find(|node| node.can_complete_workflow_run())
        .unwrap()
        .id()
        .to_owned();
    let (result, _) = rig
        .runtime
        .execute_workflow_request(
            LocalDaemonRequest::SetWorkflowNodeCanCompleteRun(
                crate::local::SetWorkflowNodeCanCompleteRunRequest {
                    session_id: rig.session_id.clone(),
                    workflow_ref: workflow.clone(),
                    node_id: exit,
                    can_complete_workflow_run: false,
                    expected_workflow_revision: None,
                },
            ),
            "local".into(),
            None,
        )
        .await;
    result.unwrap();
    assert!(
        !rig.trigger_listening(&trigger),
        "an exit that is gone leaves the trigger unavailable"
    );
}

// MP-08 / MP-10: the projection a workflow command publishes, and the response it returns, carry
// the availability the command just changed.
#[tokio::test]
async fn the_workflow_actor_publishes_the_trigger_availability_its_command_changed() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let trigger = rig.trigger_on(&source).await;
    rig.runtime
        .sync_agent_notification_trigger_availability()
        .unwrap();
    assert!(rig.trigger_listening(&trigger));
    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    let exit = session
        .workflow(&workflow)
        .unwrap()
        .nodes()
        .iter()
        .find(|node| node.can_complete_workflow_run())
        .unwrap()
        .id()
        .to_owned();

    let actor = crate::runtime::workflow_actor::WorkflowRuntime::new(
        rig.runtime.clone(),
        rig.runtime.owned.session_projection.clone(),
        rig.runtime.owned.agent_runtime_projection.clone(),
    );
    let request = LocalDaemonRequest::SetWorkflowNodeCanCompleteRun(
        crate::local::SetWorkflowNodeCanCompleteRunRequest {
            session_id: rig.session_id.clone(),
            workflow_ref: workflow.clone(),
            node_id: exit,
            can_complete_workflow_run: false,
            expected_workflow_revision: None,
        },
    );
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "workflow-actor",
        None,
        None,
        &request,
    );
    let response = actor
        .dispatch_workflow_command(command, request)
        .await
        .unwrap();

    let LocalDaemonResponse::WorkflowNodeCanCompleteRunUpdated { session, .. } = response else {
        panic!("wrong response")
    };
    assert!(
        !trigger_listening_in(&session, &trigger),
        "the response still shows the trigger available"
    );
    let published = rig
        .runtime
        .owned
        .session_projection
        .get(&rig.session_id)
        .unwrap();
    assert!(
        !trigger_listening_in(&published, &trigger),
        "the published projection still shows the trigger available"
    );
}

#[path = "agent_trigger_notification_options_tests.rs"]
mod options;

#[path = "notification_subscriptions_tests.rs"]
mod subscriptions;

/// A joined occurrence is bound to the prompt it joins in that prompt's own commit: a crash
/// before the receipt is settled cannot leave the join half-recorded.
#[tokio::test]
async fn a_joined_occurrence_is_bound_to_its_prompt_in_the_join_commit() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let trigger = rig.trigger_on(&source).await;
    rig.complete(&workflow, "run-0", "release 0 approved");
    rig.pass().await;
    let session = rig.runtime.owned.session_snapshot(&rig.session_id).unwrap();
    let waiting = rig
        .runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &rig.agent_id)
        .1[0]
        .id()
        .to_owned();
    rig.complete(&workflow, "run-1", "release 1 approved");
    // The occurrence is accepted, then admitted without the caller's settlement (a crash).
    rig.runtime.owned.route_workflow_notifications();
    let db = rusqlite::Connection::open(rig.runtime.owned.durable_state_store.path()).unwrap();
    let (receipt, payload): (String, String) = db
        .query_row(
            "SELECT receipt_id, payload_json FROM app_outbox
              WHERE state='accepted' AND queued_prompt_id IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let joined = rig
        .runtime
        .queue_agent_notification_input(
            &rig.session_id,
            &trigger,
            &receipt,
            serde_json::from_str(&payload).unwrap(),
            unpaused(),
        )
        .await
        .unwrap();
    assert_eq!(joined.as_deref(), Some(waiting.as_str()));
    assert_eq!(
        rig.runtime
            .owned
            .durable_state_store
            .admitted_agent_notification_prompt(&receipt)
            .unwrap()
            .as_deref(),
        Some(waiting.as_str()),
        "the join commit binds the receipt to the prompt it joined"
    );
}

/// A trigger that is off admits nothing, not even into its prompt that already waits.
#[tokio::test]
async fn a_disabled_trigger_joins_nothing() {
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let source = rig.register(&workflow);
    let trigger = rig.trigger_on(&source).await;
    rig.complete(&workflow, "run-0", "release 0 approved");
    rig.pass().await;
    rig.runtime
        .update_agent_trigger(
            UpdateAgentTriggerRequest {
                session_id: rig.session_id.clone(),
                trigger_id: trigger,
                busy_policy: None,
                prompt: None,
                enabled: Some(false),
                new_key: false,
                visitor_access: None,
            },
            "local",
        )
        .await
        .unwrap();
    rig.complete(&workflow, "run-1", "release 1 approved");
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(!queued[0].contains("release 1 approved"), "{}", queued[0]);
}

/// Row 1215: pairing a kernel adopts existing local notification sources and subscriptions
/// alongside session.owner_user_id so listings stay healthy and occurrences still deliver.
#[tokio::test]
async fn row_1215_pairing_adopts_notification_sources_and_subscriptions_and_keeps_delivering() {
    crate::test_support::isolated_env_test!();
    let rig = rig().await;
    let workflow = rig.workflow_with_exit("pipeline");
    let exit_source = rig.register(&workflow);
    rig.trigger_on(&exit_source).await;

    let room_before = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let owner_action = rig
        .runtime
        .owned
        .ensure_owner_action_notification_source(&room_before)
        .unwrap();
    rig.trigger_on(&owner_action.source_id).await;

    // Pair the kernel through the real Cloud profile persistence / enrollment path.
    let daemon_id = rig.runtime.owned.config_projection.snapshot().daemon_id;
    rig.runtime
        .persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
            user_id: "enrolled-person".into(),
            realm_id: "realm".into(),
            kernel_id: Some(daemon_id),
            ..Default::default()
        }))
        .await
        .unwrap();

    let LocalDaemonResponse::NotificationSubscriptions { subscriptions, .. } = rig
        .runtime
        .list_notification_subscriptions("enrolled-person")
        .unwrap()
    else {
        panic!("expected notification subscriptions");
    };
    assert_eq!(subscriptions.len(), 2, "{subscriptions:?}");
    for row in &subscriptions {
        assert_eq!(
            row.health,
            crate::local::NotificationSubscriptionHealth::Ok,
            "pre-pairing subscription must stay healthy after pairing: {row:?}"
        );
        assert!(
            row.source.is_some(),
            "pre-pairing source must remain available after pairing: {row:?}"
        );
        assert!(
            row.subscriber_name.is_some(),
            "pre-pairing subscriber must remain live after pairing: {row:?}"
        );
        assert_eq!(row.subscription.owner_user_id, "enrolled-person");
        assert_eq!(row.subscription.created_by_user_id, "enrolled-person");
    }

    // Re-ensuring owner-action sources after pairing must keep the adopted source without duplicating it.
    rig.runtime
        .owned
        .ensure_owner_action_notification_sources("enrolled-person")
        .unwrap();

    // Workflow completion after pairing must still emit and deliver to the pre-pairing subscriber.
    rig.complete(
        &workflow,
        "run-after-pair",
        "deployed cleanly after pairing",
    );
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert!(
        queued
            .iter()
            .any(|prompt| prompt.contains("deployed cleanly after pairing")),
        "pre-pairing workflow subscription must deliver after pairing: {queued:?}"
    );

    // Owner-action alert after pairing must still emit through the adopted source and deliver.
    let room_after = rig
        .runtime
        .owned
        .session_store
        .get_session(&rig.session_id)
        .unwrap();
    let owner_action_after = rig
        .runtime
        .owned
        .ensure_owner_action_notification_source(&room_after)
        .unwrap();
    assert_eq!(owner_action_after.source_id, owner_action.source_id);
    assert_eq!(owner_action_after.owner_user_id, "enrolled-person");
    rig.runtime
        .owned
        .durable_state_store
        .notify(
            crate::durable_state::workflow_notifications::NotificationOperation::EmitOwnerAction {
                source_id: owner_action_after.source_id,
                occurrence_id: "owner-action-after-pair".into(),
                output: WorkflowOutputPayload::new("needs owner after pairing", vec![]),
                at: crate::session::unix_epoch_ms(),
            },
        )
        .unwrap();
    rig.pass().await;
    let queued = rig.queued_prompts();
    assert!(
        queued
            .iter()
            .any(|prompt| prompt.contains("needs owner after pairing")),
        "pre-pairing owner-action subscription must deliver after pairing: {queued:?}"
    );
}

#[tokio::test]
async fn software_updates_wake_the_subscribed_agent_only_on_a_project_match() {
    use crate::session::{RuntimeProject, RuntimeProjectKind};
    let rig = rig().await;
    let owned = &rig.runtime.owned;
    let directory = crate::test_support::TestTempDir::new("garden");
    std::fs::write(
        directory.join("package.json"),
        r#"{"dependencies":{"pine-kit":"2.4.0"}}"#,
    )
    .unwrap();
    let project = RuntimeProject::new(
        "garden",
        "local",
        directory.to_str().unwrap(),
        "Garden",
        RuntimeProjectKind::Named,
    );
    owned.session_store.restore_projects(vec![project]);
    assert!(owned.software_updates_source("guest", "garden").is_err());
    let source = owned.software_updates_source("local", "garden").unwrap();
    rig.trigger_on(&source.source_id).await;
    let list = || {
        serde_json::to_value(
            rig.runtime
                .list_notification_subscriptions("local")
                .unwrap(),
        )
        .unwrap()
    };
    let initial = list();
    let row = &initial["NotificationSubscriptions"]["subscriptions"][0];
    assert_eq!(row["source"]["kind"], "feed");
    assert_eq!(row["source"]["display_name"], "Software updates · Garden");
    assert_eq!(row["fired"], 0);
    let id = row["subscription"]["subscription_id"].as_str().unwrap();
    let release = |name: &str| serde_json::json!({"kind":"release","ecosystem":"npm","package":name,"versions":["2.4.1"]});
    owned
        .apply_software_updates("local", &[release("other")])
        .unwrap();
    rig.pass().await;
    assert!(rig.notification_inbox().is_empty());
    assert!(rig.queued_prompts().is_empty());
    let warning = serde_json::json!({"kind":"advisory","id":"DEMO-1","modified":"2027-01-01T10:00:00Z",
        "affected":[{"package":{"ecosystem":"npm","name":"pine-kit"},"range":"< 2.4.1"}]});
    for (count, fact) in [release("pine-kit"), warning].into_iter().enumerate() {
        let start = std::time::Instant::now();
        owned
            .apply_software_updates("local", std::slice::from_ref(&fact))
            .unwrap();
        rig.pass().await;
        eprintln!(
            "{} local receipt to queued wake {:?}",
            fact["kind"],
            start.elapsed()
        );
        assert_eq!(rig.notification_inbox().len(), count + 1);
        assert_eq!(rig.queued_prompts().len(), 1);
        let current = list();
        let row = &current["NotificationSubscriptions"]["subscriptions"][0];
        assert_eq!(row["subscription"]["subscription_id"], id);
        assert_eq!(row["fired"], count + 1);
        let trace = rig.runtime.read_notification_trace(id, "local").unwrap();
        let trace = serde_json::to_value(trace).unwrap();
        let latest = &trace["NotificationTrace"]["lines"][0];
        assert_eq!(latest["outcome"], "delivered");
        assert!(latest["title"].as_str().unwrap().contains("pine-kit"));
        owned.apply_software_updates("local", &[fact]).unwrap();
        rig.pass().await;
        assert_eq!(rig.notification_inbox().len(), count + 1);
    }
}

#[tokio::test]
async fn software_updates_picker_follows_only_active_projects_of_the_owner() {
    use crate::local::NotificationSourceKind;
    use crate::session::{RuntimeProject, RuntimeProjectKind};
    let rig = rig().await;
    let owned = &rig.runtime.owned;
    let project = |id: &str, owner: &str| {
        RuntimeProject::new(id, owner, "/unavailable", id, RuntimeProjectKind::Named)
    };
    let mut garden = project("garden", "local");
    let mut archived = project("archive", "local");
    archived.archive();
    owned.session_store.restore_projects(vec![
        garden.clone(),
        archived,
        project("private", "other"),
    ]);
    let picker = || {
        let response = rig
            .runtime
            .execute_workflow_notification_request(
                LocalDaemonRequest::ListWorkflowNotifications(ListWorkflowNotificationsRequest {
                    session_id: rig.session_id.clone(),
                }),
                "local",
            )
            .unwrap();
        let LocalDaemonResponse::WorkflowNotifications { sources, .. } = response else {
            panic!("expected notification sources")
        };
        sources
            .into_iter()
            .filter(|s| {
                s.kind == NotificationSourceKind::Feed
                    && s.available
                    && matches!(s.workflow_id.as_str(), "garden" | "private" | "archive")
            })
            .collect::<Vec<_>>()
    };
    let sources = rig
        .runtime
        .pickable_workflow_sources("local", false, &rig.session_id)
        .unwrap();
    assert!(sources
        .iter()
        .any(|s| s.kind == NotificationSourceKind::Feed && s.workflow_id == "garden"));
    let first = picker();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].workflow_id, "garden");
    let id = &first[0].source_id;
    assert!(rig
        .runtime
        .pickable_workflow_sources("local", true, &rig.session_id)
        .unwrap()
        .iter()
        .all(|s| s.kind != NotificationSourceKind::Feed));
    assert!(rig
        .runtime
        .resolve_workflow_notification_source("local", "guest", &rig.session_id, id)
        .is_err());
    rig.trigger_on(id).await;
    garden.rename("Orchard".into());
    owned.session_store.restore_projects(vec![garden.clone()]);
    let renamed = picker();
    assert_eq!(renamed.len(), 1);
    assert_eq!(&renamed[0].source_id, id);
    assert_eq!(renamed[0].display_name, "Software updates · Orchard");
    assert_eq!(rig.subscriptions().len(), 1);
    garden.archive();
    owned.session_store.restore_projects(vec![garden]);
    assert!(picker().is_empty());
}
