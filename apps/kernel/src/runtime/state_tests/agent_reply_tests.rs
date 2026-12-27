//! MP-08 / MP-09 / MP-10 / MP-11: failed delegates cannot orphan requested replies.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, InboxEvent, Operation, Outcome};

pub(super) struct Fixture {
    pub(super) runtime: KernelRuntimeState,
    pub(super) room: String,
    pub(super) parent: String,
    pub(super) child: String,
    pub(super) owner: String,
    pub(super) _worktree: crate::test_support::TestWorktree,
}

impl Fixture {
    pub(super) fn new() -> Self {
        Self::with_child_provider("codex")
    }

    pub(super) fn with_child_provider(provider: &str) -> Self {
        let worktree = crate::test_support::TestWorktree::new("delegate-reply");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (room, parent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(room.id(), provider))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::for_user(
                room.id(),
                "client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
                room.owner_user_id(),
            ))
            .unwrap();
        app.prompt_owner_submit_prepared_prompt(
            room.id(),
            crate::session::PromptQueueItem::new(
                "parent-turn",
                attachment.id(),
                parent.id(),
                "work",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .unwrap();
        let runtime = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        )
        .runtime_state();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: room.owner_user_id().into(),
                room: room.id().into(),
                agent: parent.id().into(),
                prompt: "parent-turn".into(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        Self {
            runtime,
            room: room.id().into(),
            parent: parent.id().into(),
            child: child.id().into(),
            owner: room.owner_user_id().into(),
            _worktree: worktree,
        }
    }

    /// The reply request an urgent `agent steer --reply-requested` makes: it starts its receiver.
    pub(super) fn request(&self, key: &str) -> InboxEvent {
        self.message(key, true, true)
    }

    pub(super) fn message(&self, key: &str, urgent: bool, reply_requested: bool) -> InboxEvent {
        let Outcome::Event(event) = self
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Send {
                task: "parent-turn".into(),
                prompt: "parent-turn".into(),
                event: InboxEvent {
                    sequence: 0,
                    room_id: self.room.clone(),
                    agent_id: self.child.clone(),
                    source_id: self.parent.clone(),
                    occurrence_id: key.into(),
                    kind: "message".into(),
                    payload: serde_json::json!({"message":"return findings"}),
                    urgent,
                    reply_requested,
                    state: "pending".into(),
                    prompt_id: None,
                    target_prompt_id: None,
                    provider_run_id: None,
                    arrived_at_ms: None,
                    attempted_at_ms: None,
                    submit_epoch: None,
                    resumed_at_ms: None,
                },
            })
            .unwrap()
        else {
            panic!("event")
        };
        event
    }

    pub(super) fn replies(&self) -> Vec<InboxEvent> {
        self.runtime
            .owned
            .durable_state_store
            .agent_inbox(&self.room, &self.parent, 0)
            .unwrap()
    }

    pub(super) fn assert_gone(&self, count: usize) {
        let events = self.replies();
        assert_eq!(
            events.len(),
            count,
            "every requested reply needs a terminal result"
        );
        for event in &events {
            assert_eq!(event.kind, "source_lost");
            assert_eq!(event.payload["public_answer"]["kind"], "delegate_gone");
            assert_eq!(event.payload["public_answer"]["delegate_id"], self.child);
        }
        let tasks = self
            .runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&self.room), Some(&self.parent))
            .unwrap();
        assert!(tasks[0].obligations.iter().all(|o| o.status == "failed"));
        assert!(self
            .runtime
            .owned
            .durable_state_store
            .agent_registrations("parent-turn")
            .unwrap()
            .iter()
            .all(|r| !r.live));
    }
}

#[tokio::test]
async fn delegate_reply_never_started_deleted_settles_every_reply_once() {
    let f = Fixture::new();
    f.request("first");
    f.request("second");
    f.runtime.destroy_agent(&f.child, &f.owner).await.unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.assert_gone(2);
    let before = f.replies();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(
        serde_json::to_value(f.replies()).unwrap(),
        serde_json::to_value(before).unwrap()
    );
}

#[tokio::test]
async fn delegate_reply_failed_start_settles_without_deletion() {
    let f = Fixture::new();
    // A known logged-out account gives a deterministic terminal admission refusal.
    let profiles = &f.runtime.owned.provider_account_profiles;
    let profile = profiles.get(&f.owner, "codex", "default").unwrap();
    profiles
        .mark_logged_out(&f.owner, "codex", &profile.profile_id)
        .unwrap();
    f.request("logged-out-profile");
    f.request("also-waiting");
    let capture = crate::logging::capture::start();
    let error = f
        .runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DaemonError::ProviderProfileRefused { .. }),
        "{error}"
    );
    assert!(
        capture.records().iter().any(|record| record
            .contains("delegate could not start its requested turn")
            && record.contains("not authenticated")),
        "a failed start must log why the delegate did not start"
    );
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.assert_gone(2);
    assert!(f
        .replies()
        .iter()
        .all(|event| event.payload["public_answer"]["reason"] == "failed_start"));
    assert!(
        f.runtime
            .owned
            .durable_state_store
            .agent_delivery_front(&f.room, &f.child)
            .unwrap()
            .is_none(),
        "terminal failures must retire every affected request"
    );
    // Another delivery pass must not even try the logged-out profile.
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
}

/// Row 449: a start refused because the turn's task already exists ("superseded turn or
/// conflicting task identity") told the parent "delegate gone: failed_start" about an agent
/// that was alive on that task. Only a delegate that cannot start is reported gone.
#[tokio::test]
async fn a_task_identity_conflict_does_not_report_the_delegate_gone() {
    let f = Fixture::new();
    f.request("already-started");
    f.runtime
        .owned
        .settle_failed_delegate_start(
            &f.room,
            &f.child,
            "local transport `agent.lifecycle` failed: superseded turn or conflicting task identity",
        )
        .unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert!(
        f.replies()
            .iter()
            .all(|event| event.payload["public_answer"]["reason"] != "failed_start"),
        "a delegate alive on its task was reported gone: {:?}",
        f.replies()
            .iter()
            .map(|e| e.payload.to_string())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn delegate_failed_start_closes_the_delegate_obligation_so_the_parent_turn_ends() {
    let f = Fixture::new();
    let store = &f.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: f.owner.clone(),
            room: f.room.clone(),
            agent: f.parent.clone(),
            prompt: "parent-turn".into(),
            run: None,
            id: "spawned-child".into(),
            kind: "delegate".into(),
            resource: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "spawned-child".into(),
            accepted: true,
            resource: Some(f.child.clone()),
        })
        .unwrap();
    let profiles = &f.runtime.owned.provider_account_profiles;
    let profile = profiles.get(&f.owner, "codex", "default").unwrap();
    profiles
        .mark_logged_out(&f.owner, "codex", &profile.profile_id)
        .unwrap();
    f.request("logged-out-profile");
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap_err();
    let task = store
        .agent_tasks(Some(&f.room), Some(&f.parent))
        .unwrap()
        .remove(0);
    assert!(
        task.obligations.iter().all(|o| o.status == "failed"),
        "a delegate that cannot start must not keep its obligation open: {:?}",
        task.obligations
    );
    let lost = f.replies();
    assert!(
        lost.iter().any(
            |e| e.kind == "source_lost" && e.payload["public_answer"]["delegate_id"] == f.child
        ),
        "the parent is told that its delegate is gone"
    );
    for event in lost {
        store
            .agent_lifecycle(Operation::Ack {
                room: f.room.clone(),
                agent: f.parent.clone(),
                sequence: event.sequence,
                handled: true,
                now: crate::session::unix_epoch_ms(),
                reader: None,
            })
            .expect("the parent handles the loss");
    }
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.parent.clone(),
            prompt: "parent-turn".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("settlement outcome")
    };
    assert!(!correction, "{}", task.reason);
    assert_eq!(task.state, ExecutionState::Done, "{}", task.reason);
}

#[tokio::test]
async fn delegate_reply_unsubscribed_then_deleted_survives_restart_and_duplicate_sweep() {
    let f = Fixture::new();
    let request = f.request("lost-source");
    let store = &f.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: f.room.clone(),
            source: f.child.clone(),
            occurrence: "helper-source-lost".into(),
            success: false,
            public_answer: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    f.assert_gone(1);
    assert_eq!(
        f.replies()[0].payload["public_answer"]["reason"],
        "source_lost"
    );
    store
        .agent_lifecycle(Operation::Unsubscribe {
            task: "parent-turn".into(),
            prompt: "parent-turn".into(),
            registration: format!("completion-reply-{}", request.sequence),
        })
        .unwrap();
    // Reopen the durable read view between source loss and deletion.
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(store.path().to_path_buf()).unwrap();
    assert!(!reopened.agent_registrations("parent-turn").unwrap()[0].live);
    drop(reopened);
    f.runtime.destroy_agent(&f.child, &f.owner).await.unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.assert_gone(1);
    let reopened =
        crate::durable_state::DurableKernelStateStore::open(store.path().to_path_buf()).unwrap();
    let events = reopened.agent_inbox(&f.room, &f.parent, 0).unwrap();
    assert_eq!(
        serde_json::to_value(&events).unwrap(),
        serde_json::to_value(f.replies()).unwrap()
    );
    assert_eq!(
        reopened
            .agent_tasks(Some(&f.room), Some(&f.parent))
            .unwrap()[0]
            .state,
        ExecutionState::Working
    );
    drop(reopened);
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(
        serde_json::to_value(f.replies()).unwrap(),
        serde_json::to_value(events).unwrap()
    );
}

#[tokio::test]
async fn delegate_reply_pre_upgrade_accepted_orphan_is_recovered_by_sweep() {
    let f = Fixture::new();
    let event = f.request("accepted-before-upgrade");
    let store = &f.runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: event.sequence,
            prompt: format!("agent-event-{}-{}", f.child, event.sequence),
            target: None,
            run: None,
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: 0,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.child.clone(),
            sequence: event.sequence,
            state: "accepted".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    // Reproduce the old deletion path without the new runtime retirement hook.
    f.runtime
        .owned
        .agent_store
        .destroy_agent(&f.child, &mut f.runtime.owned.session_store.write())
        .unwrap();
    assert!(f.replies().is_empty());
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    f.assert_gone(1);
    let before = f.replies();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(before, f.replies());
}

/// Row 554: the agent works, so the message waits for its next turn; that turn is told of it.
#[tokio::test]
async fn a_turn_started_by_the_person_is_told_of_the_messages_queued_for_it() {
    let f = Fixture::new();
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: f.owner.clone(),
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: "person-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let queued = f.message("queued-1", false, true);
    f.runtime
        .deliver_agent_inbox(&f.room, &f.child)
        .await
        .unwrap();
    assert_eq!(
        f.runtime
            .owned
            .durable_state_store
            .agent_inbox(&f.room, &f.child, 0)
            .unwrap()
            .into_iter()
            .find(|e| e.sequence == queued.sequence)
            .unwrap()
            .prompt_id,
        None,
        "a message that is not urgent waits for the turn of an agent that works"
    );
    let context = f
        .runtime
        .owned
        .agent_task_context_hint(&f.room, &f.child, "person-turn")
        .unwrap()
        .expect("the turn has a task context");
    assert!(
        context.contains(&format!(
            "<chariox-queued-messages>1 message from another agent is queued for this turn. Before you answer, read with chariox.events.inbox after {}",
            queued.sequence - 1
        )),
        "{context}"
    );
}

/// Row 554 cell 4: an idle agent with nothing armed has no next turn coming, so its queued
/// message is released to start one. (Starting it is `unwatched_work::cell_4`; this fixture's
/// provider is not signed in, and a refused start must not leak into other tests.)
#[tokio::test]
async fn a_message_queued_for_an_idle_agent_with_nothing_armed_is_released_to_start_its_turn() {
    let f = Fixture::new();
    let queued = f.message("queued-idle", false, true);
    assert!(f
        .runtime
        .owned
        .release_queued_for_stranded(&f.room, &f.child)
        .unwrap());
    let (released, _read) = f
        .runtime
        .owned
        .durable_state_store
        .agent_inbox_event(queued.sequence)
        .unwrap()
        .expect("the message is stored");
    assert!(released.urgent, "{released:?}");
    assert!(
        !f.runtime
            .owned
            .release_queued_for_stranded(&f.room, &f.child)
            .unwrap(),
        "nothing is left to release"
    );
}

/// The agent works: the message stays queued for its next turn.
#[tokio::test]
async fn a_message_queued_for_a_working_agent_stays_queued() {
    let f = Fixture::new();
    f.runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: f.owner.clone(),
            room: f.room.clone(),
            agent: f.child.clone(),
            prompt: "working-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let queued = f.message("queued-working", false, true);
    assert!(!f
        .runtime
        .owned
        .release_queued_for_stranded(&f.room, &f.child)
        .unwrap());
    let (kept, _read) = f
        .runtime
        .owned
        .durable_state_store
        .agent_inbox_event(queued.sequence)
        .unwrap()
        .unwrap();
    assert!(!kept.urgent, "{kept:?}");
}

impl Fixture {
    /// The child's own turn, during which it reads its inbox.
    fn begin_child_turn(&self) {
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: self.owner.clone(),
                room: self.room.clone(),
                agent: self.child.clone(),
                prompt: "child-turn".into(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }

    fn child_tells_parent(&self, text: &str) {
        let event = InboxEvent {
            sequence: 0,
            room_id: self.room.clone(),
            agent_id: self.parent.clone(),
            source_id: self.child.clone(),
            occurrence_id: "child-answer".into(),
            kind: "message".into(),
            payload: serde_json::json!({ "message": text }),
            urgent: false,
            reply_requested: false,
            state: "pending".into(),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        };
        self.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Send {
                task: "child-turn".into(),
                prompt: "child-turn".into(),
                event,
            })
            .unwrap();
    }
}

/// An urgent reply request the child reads with `events.read` during its own turn, acknowledged
/// or not, is answered by the message that turn sent the asker when the turn ends.
#[tokio::test]
async fn an_urgent_request_read_in_a_turn_is_answered_by_the_message_that_turn_sent() {
    for ack in [None, Some(false), Some(true)] {
        let f = Fixture::new();
        f.begin_child_turn();
        let question = f.message("ask", true, true);
        let read = f
            .runtime
            .read_agent_inbox(&f.room, &f.child, None, &serde_json::json!({}))
            .unwrap();
        assert!(
            read["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["sequence"] == question.sequence),
            "ack {ack:?}: {read}"
        );
        if let Some(handled) = ack {
            f.runtime
                .ack_agent_inbox(
                    &f.room,
                    &f.child,
                    None,
                    &serde_json::json!({"sequence": question.sequence, "handled": handled}),
                    1,
                )
                .await
                .unwrap();
        }
        f.child_tells_parent("Findings: two open, both minor.");
        f.runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::SourceOutcome {
                room: f.room.clone(),
                source: "child-turn".into(),
                occurrence: "task-terminal-child-turn".into(),
                success: true,
                public_answer: Some(serde_json::json!({"excerpt": "private"})),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let source = format!("agent-event-{}-{}", f.child, question.sequence);
        let results: Vec<_> = f
            .replies()
            .into_iter()
            .filter(|event| event.source_id == source)
            .collect();
        assert_eq!(results.len(), 1, "ack {ack:?}: {results:?}");
        assert_eq!(results[0].kind, "source_completed", "ack {ack:?}");
        assert_eq!(
            results[0].payload["public_answer"],
            serde_json::json!({"agent_id": f.child, "excerpt": "Findings: two open, both minor."}),
            "ack {ack:?}"
        );
    }
}

#[test]
fn row2649_turn_end_and_wake_paths_read_constant_history_rows_at_60_and_600_turns() {
    let run_id = "provider-run-row2649";
    let measure = |turns: usize| -> (u64, u64, u64, u64) {
        let f = Fixture::new();
        let store = &f.runtime.owned.operational_history_store;
        let mut batch: Vec<(
            crate::history::SessionHistoryEntry,
            crate::history::HistoryEventTurnContext,
        )> = Vec::new();
        for i in 1..=turns {
            let pid = format!("prompt-turn-{i:05}");
            let mut user = crate::history::SessionHistoryEntry::user_prompt(
                &f.room,
                "att-2649",
                &f.child,
                format!("turn {i} request"),
            );
            user.merge_key = Some(format!("prompt:{pid}"));
            let tool = crate::history::SessionHistoryEntry::provider_output(
                &f.room,
                run_id,
                Some(&f.child),
                crate::terminal::TerminalOutputKind::ProviderTool,
                Some(format!("tool:{pid}")),
                format!("tool output {i}"),
            );
            let reply = crate::history::SessionHistoryEntry::provider_output(
                &f.room,
                run_id,
                Some(&f.child),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                Some(format!("msg:{pid}")),
                format!("final answer for turn {i}"),
            );
            let ctx = crate::history::HistoryEventTurnContext {
                session_id: Some(f.room.clone()),
                agent_id: Some(f.child.clone()),
                prompt_id: Some(pid),
                provider_run_id: Some(run_id.into()),
                ..Default::default()
            };
            batch.push((user, ctx.clone()));
            batch.push((tool, ctx.clone()));
            batch.push((reply, ctx));
            if batch.len() >= 150 || i == turns {
                let refs: Vec<_> = batch.iter().map(|(e, c)| (e, c.clone())).collect();
                store.append_transcripts(refs).unwrap();
                batch.clear();
            }
        }

        let last_pid = format!("prompt-turn-{turns:05}");
        let prompt_item = crate::session::PromptQueueItem::new(
            &last_pid,
            "att-2649",
            &f.child,
            "last turn",
            crate::session::PromptStatus::Completed,
        );

        // 1) Turn end (`settle_agent_task_answered_by`)
        store.reset_history_rows_read();
        let (task, _) = f
            .runtime
            .owned
            .settle_agent_task_answered_by(&f.room, &f.child, &prompt_item, run_id, run_id, false)
            .unwrap()
            .expect("turn end should settle task");
        let settle_rows = store.history_rows_read();

        // 2) Task public answer (`public_agent_task_answer`)
        store.reset_history_rows_read();
        let answer = f
            .runtime
            .owned
            .public_agent_task_answer(&task)
            .unwrap()
            .expect("task answer should exist");
        assert!(answer
            .to_string()
            .contains(&format!("final answer for turn {turns}")));
        let answer_rows = store.history_rows_read();

        // 3) Substantive-answer check (`source_prompt_has_substantive_answer`)
        store.reset_history_rows_read();
        assert!(f.runtime.owned.source_prompt_has_substantive_answer(
            &f.room,
            &f.child,
            &last_pid,
            Some(run_id),
            0,
        ));
        let substantive_rows = store.history_rows_read();

        // 4) Wake continuation original-prompt lookup (`load_user_prompt_by_merge_key`)
        store.reset_history_rows_read();
        let key = format!("prompt:{last_pid}");
        let original = store
            .load_user_prompt_by_merge_key(&f.room, &f.child, &key)
            .unwrap()
            .expect("original prompt should be found");
        assert!(original.text.contains(&format!("turn {turns} request")));
        let wake_original_rows = store.history_rows_read();

        (
            settle_rows,
            answer_rows,
            substantive_rows,
            wake_original_rows,
        )
    };

    let (settle_60, answer_60, sub_60, wake_60) = measure(60);
    let (settle_600, answer_600, sub_600, wake_600) = measure(600);
    eprintln!(
            "ROW2649_COUNTS at_60=({settle_60},{answer_60},{sub_60},{wake_60}) at_600=({settle_600},{answer_600},{sub_600},{wake_600})"
        );
    assert_eq!(
        settle_600, settle_60,
        "turn end at 600 turns must read the same number of history rows as at 60 turns"
    );
    assert_eq!(
        answer_600, answer_60,
        "task answer at 600 turns must read the same number of history rows as at 60 turns"
    );
    assert_eq!(
            sub_600, sub_60,
            "substantive answer check at 600 turns must read the same number of history rows as at 60 turns"
        );
    assert_eq!(
            wake_600, wake_60,
            "wake original-prompt lookup at 600 turns must read the same number of history rows as at 60 turns"
        );
}

#[test]
fn row2649_prompt_spread_over_restart_and_background_answer_matches_full_history() {
    let f = Fixture::new();
    let store = &f.runtime.owned.operational_history_store;
    let run_id = "provider-run-restart";
    let ctx_for = |pid: &str| crate::history::HistoryEventTurnContext {
        session_id: Some(f.room.clone()),
        agent_id: Some(f.child.clone()),
        prompt_id: Some(pid.to_string()),
        provider_run_id: Some(run_id.into()),
        ..Default::default()
    };

    // 60 older turns that must never be read when inspecting `target`.
    let mut seed = Vec::new();
    for i in 1..=60 {
        let pid = format!("old-{i:04}");
        let mut u = crate::history::SessionHistoryEntry::user_prompt(
            &f.room,
            "att",
            &f.child,
            format!("old request {i}"),
        );
        u.merge_key = Some(format!("prompt:{pid}"));
        let a = crate::history::SessionHistoryEntry::provider_output(
            &f.room,
            run_id,
            Some(&f.child),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some(format!("msg:{pid}")),
            format!("old answer {i}"),
        );
        let ctx = ctx_for(&pid);
        seed.push((u, ctx.clone()));
        seed.push((a, ctx));
    }
    let seed_refs: Vec<_> = seed.iter().map(|(e, c)| (e, c.clone())).collect();
    store.append_transcripts(seed_refs).unwrap();

    // Target prompt spread across an interleaved background turn + restart resume + steering,
    // followed by a newer unrelated prompt.
    let mut target_start = crate::history::SessionHistoryEntry::user_prompt(
        &f.room,
        "att",
        &f.child,
        "target original request",
    );
    target_start.merge_key = Some("prompt:target".into());
    let part1 = crate::history::SessionHistoryEntry::provider_output(
        &f.room,
        run_id,
        Some(&f.child),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("msg:part1".into()),
        "part 1 before restart",
    );

    let mut bg_prompt = crate::history::SessionHistoryEntry::user_prompt(
        &f.room,
        "att",
        &f.child,
        "background check",
    );
    bg_prompt.merge_key = Some("prompt:bg-task".into());
    let bg_out = crate::history::SessionHistoryEntry::provider_output(
        &f.room,
        run_id,
        Some(&f.child),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("msg:bg".into()),
        "unrelated background answer",
    );

    let mut target_resumed = crate::history::SessionHistoryEntry::user_prompt(
        &f.room,
        "att",
        &f.child,
        "resume after restart",
    );
    target_resumed.merge_key = Some(crate::history::resumed_prompt_merge_key("target"));
    let part2 = crate::history::SessionHistoryEntry::provider_output(
        &f.room,
        run_id,
        Some(&f.child),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("msg:part2".into()),
        "part 2 after restart",
    );

    let mut steer =
        crate::history::SessionHistoryEntry::user_prompt(&f.room, "att", &f.child, "steering note");
    steer.merge_key = Some(crate::history::steering_prompt_merge_key("steer-1"));
    let part3 = crate::history::SessionHistoryEntry::provider_output(
        &f.room,
        run_id,
        Some(&f.child),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("msg:part3".into()),
        "part 3 after steer",
    );

    let mut later_prompt = crate::history::SessionHistoryEntry::user_prompt(
        &f.room,
        "att",
        &f.child,
        "newer prompt after target",
    );
    later_prompt.merge_key = Some("prompt:later".into());
    let later_out = crate::history::SessionHistoryEntry::provider_output(
        &f.room,
        run_id,
        Some(&f.child),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("msg:later".into()),
        "later unrelated answer",
    );

    let tail_events = vec![
        (target_start, ctx_for("target")),
        (part1, ctx_for("target")),
        (bg_prompt, ctx_for("bg-task")),
        (bg_out, ctx_for("bg-task")),
        (target_resumed, ctx_for("target")),
        (part2, ctx_for("target")),
        (steer, ctx_for("steer-1")),
        (part3, ctx_for("target")),
        (later_prompt, ctx_for("later")),
        (later_out, ctx_for("later")),
    ];
    let tail_refs: Vec<_> = tail_events.iter().map(|(e, c)| (e, c.clone())).collect();
    store.append_transcripts(tail_refs).unwrap();

    let full = store
        .load_session_history_entries(&f.room, Some(&f.child))
        .unwrap();
    store.reset_history_rows_read();
    let scoped = store
        .load_prompt_turn_history_entries(&f.room, &f.child, "target")
        .unwrap();
    let scoped_rows = store.history_rows_read();

    assert_eq!(
        chariox_kernel_state::runtime::state::agent_task_projection::task_public_outputs(
            &scoped,
            "target",
            Some(run_id),
        ),
        chariox_kernel_state::runtime::state::agent_task_projection::task_public_outputs(
            &full,
            "target",
            Some(run_id),
        ),
        "scoped prompt-turn load must match full history across restart, steering, and later turns"
    );
    assert_eq!(
        chariox_kernel_state::runtime::state::agent_task_projection::final_answer(
            &scoped,
            "target",
            Some(run_id),
        ),
        chariox_kernel_state::runtime::state::agent_task_projection::final_answer(
            &full,
            "target",
            Some(run_id),
        ),
    );
    assert_eq!(
        scoped_rows, 10,
        "scoped load must stop at prompt:target and never read the 60 older turns (120 rows)"
    );

    // Verify the existing index `idx_history_events_agent_sequence` is used with zero new indexes.
    let conn = rusqlite::Connection::open(store.path()).unwrap();
    let mut plan_stmt = conn
        .prepare(
            "EXPLAIN QUERY PLAN
                 SELECT kind, merge_key, event_json
                 FROM history_events INDEXED BY idx_history_events_agent_sequence
                 WHERE agent_id = ?1 AND session_id = ?2
                 ORDER BY sequence DESC",
        )
        .unwrap();
    let plan: Vec<String> = plan_stmt
        .query_map(rusqlite::params![&f.child, &f.room], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let joined = plan.join(" | ");
    assert!(
        joined.contains("USING INDEX idx_history_events_agent_sequence"),
        "expected existing agent_sequence index, got: {joined}"
    );
    assert!(
        !joined.contains("TEMP B-TREE"),
        "expected backwards index walk without temp sort, got: {joined}"
    );
}
