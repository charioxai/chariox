//! A sub-agent whose turn ends while it holds a live wake source is still working: its parent
//! hears one `child_finished` when no wake source remains and its last turn ended clean.
use super::*;
use crate::durable_state::agent_lifecycle::InboxEvent;

/// A parent parked on its sub-agent `agent`, which has a running turn and no task yet.
pub(super) async fn child_fixture(name: &str) -> Fixture {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    // Spawning a child needs the parent's live turn.
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-watch-open",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("child".to_owned())
                .with_parent_agent_id(parent.id())
                .with_spawn_key(format!("spawn-{name}")),
        )
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(child.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(child.id()),
            "wait for the test source",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("the child starts its prompt");
    };
    let parent_run = app
        .providers()
        .get_run_for_agent(session.id(), parent.id())
        .expect("the admitted turn has a run");
    spawn_inert_pty_for_run(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let driver = Arc::new(TestDriver {
        sink: runtime.wake_sink(KIND),
        armed: Default::default(),
        fail_arm: AtomicBool::new(false),
        cancel_pending: AtomicBool::new(false),
        lost: AtomicBool::new(false),
        lost_ids: Default::default(),
        stall: Default::default(),
    });
    runtime.register_wake_driver(Arc::downgrade(&driver) as std::sync::Weak<dyn WakeDriver>);
    // The parent ended its turn and parked on its child.
    runtime
        .owned
        .complete_local_prompt_without_advance(session.id(), parent.id(), Some(parent_run.id()))
        .unwrap();
    Fixture {
        runtime,
        driver,
        room: session.id().into(),
        agent: child.id().into(),
        parent: Some(parent.id().into()),
        run: run.id().into(),
        prompt_id: prompt.id().into(),
        _pty: InertPtyCleanup {
            app: app.clone(),
            provider_run_id: run.id().into(),
        },
        app,
        _worktree: worktree,
    }
}

impl Fixture {
    pub(super) fn child_finished(&self) -> Vec<InboxEvent> {
        self.store()
            .agent_inbox(&self.room, self.parent.as_ref().unwrap(), 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "child_finished")
            .collect()
    }

    /// Row 777: the parent heard of `task` once, at its turn's end, with what still ran then.
    fn assert_told_once(&self, task: &AgentTaskExecution, still_running: &[&str]) {
        let told: Vec<_> = self
            .child_finished()
            .into_iter()
            .map(|event| {
                (
                    event.payload["child_task_id"].clone(),
                    event.payload["background_work_still_running"].clone(),
                )
            })
            .collect();
        assert_eq!(
            told,
            [(
                serde_json::json!(task.task_id),
                serde_json::json!(still_running)
            )]
        );
    }

    fn published(&self, task: &AgentTaskExecution) -> bool {
        self.store().agent_task_terminal_recorded(task).unwrap()
    }

    async fn publishes(&self, task: &AgentTaskExecution) -> bool {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !self.published(task) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok()
    }

    /// Ends the child's running turn on `prompt` the way the output pump does: the ledger
    /// settles it, the prompt completes, and the task's end is published.
    pub(super) async fn end_turn(&self, prompt: &str) -> AgentTaskExecution {
        let Outcome::Settled { task, correction } = self
            .store()
            .agent_lifecycle(Operation::Settle {
                room: self.room.clone(),
                agent: self.agent.clone(),
                prompt: prompt.into(),
                run: self.run.clone(),
                has_answer: true,
                cancelled: false,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("settled")
        };
        let owned = &self.runtime.owned;
        let session = owned.session_store.get_session(&self.room).unwrap();
        // A turn that a test only began in the ledger has no prompt to complete.
        if owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.agent)
            .is_some()
        {
            owned
                .complete_local_prompt_without_advance(&self.room, &self.agent, Some(&self.run))
                .unwrap();
        }
        let source = crate::session::PromptQueueItem::new(
            prompt,
            "client-watch-open",
            &self.agent,
            "",
            crate::session::PromptStatus::Completed,
        );
        self.runtime
            .finish_agent_task_settlement(Some((task.clone(), correction)), &source)
            .await
            .unwrap();
        task
    }

    /// The wake's source ends; the turn the kernel starts for it is the task's next turn.
    async fn wake_ends(&self, wake: &str, task: &AgentTaskExecution) -> AgentTaskExecution {
        self.runtime
            .wake_sink(KIND)
            .occurred(self.occurrence(wake, "exit", Some(WakeEnd::Succeeded)))
            .unwrap();
        self.next_turn_of(task).await
    }

    pub(super) async fn next_turn_of(&self, task: &AgentTaskExecution) -> AgentTaskExecution {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let woken = self.task(&task.task_id);
                let delivered = self
                    .store()
                    .agent_inbox(&self.room, &self.agent, 0)
                    .unwrap()
                    .iter()
                    .all(|event| event.state != "pending" && event.state != "submitting");
                if woken.state == ExecutionState::Working
                    && woken.prompt_id != task.prompt_id
                    && delivered
                {
                    return woken;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the ended source starts the task's next turn")
    }

    /// The agent reads and handles every event its turn was woken for.
    pub(super) fn handle_inbox(&self) {
        for event in self
            .store()
            .agent_inbox(&self.room, &self.agent, 0)
            .unwrap()
        {
            if event.state == "accepted" {
                self.store()
                    .agent_lifecycle(Operation::Ack {
                        room: self.room.clone(),
                        agent: self.agent.clone(),
                        sequence: event.sequence,
                        handled: true,
                        now: crate::session::unix_epoch_ms(),
                        reader: None,
                    })
                    .unwrap();
            }
        }
    }
}

fn record_answer(f: &Fixture, prompt: &str, text: &str, at: u64) {
    use crate::history::SessionHistoryEntry;
    let history = &f.runtime.owned.operational_history_store;
    let mut ask = SessionHistoryEntry::user_prompt(&f.room, "client-watch-open", &f.agent, "Check");
    ask.merge_key = Some(format!("prompt:{prompt}"));
    let answer = SessionHistoryEntry::provider_output(
        &f.room,
        &f.run,
        Some(&f.agent),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        text,
    );
    for entry in [&ask, &answer] {
        history
            .append_transcript(
                entry,
                crate::history::HistoryEventTurnContext {
                    session_id: Some(f.room.clone()),
                    agent_id: Some(f.agent.clone()),
                    prompt_id: Some(prompt.into()),
                    provider_run_id: entry.provider_run_id.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    history
        .append_prompt_settlement(
            false,
            &f.room,
            &f.agent,
            prompt,
            Some(&f.run),
            at,
            "completed",
            None,
        )
        .unwrap();
}

async fn hand_ack_during_another_turn(name: &str, waits_again: bool) {
    let f = child_fixture(name).await;
    let earlier = f.begin("earlier");
    let wake = f.arm(&earlier, "wake-earlier").unwrap();
    let at = 1_798_477_316_595;
    record_answer(&f, &earlier.prompt_id, "The suite is running.", at);
    f.wait_on(&earlier, &wake.registration_id);

    // The active turn reads the result directly. No delivery ever assigned it to a prompt.
    let later = f.begin(&f.prompt_id);
    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: wake.id,
            occurrence: "earlier-exit".into(),
            kind: "exit".into(),
            payload: serde_json::json!({}),
            summary: None,
            end: Some(WakeEnd::Succeeded),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let event = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .remove(0);
    assert!(event.prompt_id.is_none() && event.target_prompt_id.is_none());
    let reader = InboxReader {
        task: later.task_id.clone(),
        prompt: later.prompt_id.clone(),
    };
    f.store()
        .agent_lifecycle(Operation::MarkShown {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequences: vec![event.sequence],
            reader: Some(reader.clone()),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: event.sequence,
            handled: true,
            reader: Some(reader),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    assert_eq!(f.task(&earlier.task_id).state, ExecutionState::Waiting);
    assert!(f.child_finished().is_empty());

    if waits_again {
        let next = f.arm(&later, "wake-later").unwrap();
        f.store()
            .agent_lifecycle(Operation::Yield {
                task: later.task_id.clone(),
                prompt: later.prompt_id.clone(),
                registrations: vec![next.registration_id],
                cursor: event.sequence,
                deadline: None,
                reason: "Wait for the next command".into(),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
    record_answer(&f, &later.prompt_id, "Another task's answer.", at + 60_000);
    let ended = f.end_turn(&later.prompt_id).await;
    let events = f.child_finished();
    assert_eq!(events.len(), if waits_again { 1 } else { 2 });
    let notice = |id: &str| {
        &events
            .iter()
            .find(|e| e.payload["child_task_id"] == id)
            .unwrap()
            .payload
    };
    let old = notice(&earlier.task_id);
    assert_eq!(old["public_answer"]["prompt_id"], earlier.prompt_id);
    assert_eq!(old["public_answer"]["excerpt"], "The suite is running.");
    assert_eq!(old["finished_at_ms"], at);
    let note = old["note"].as_str().expect("date the pre-wait answer");
    assert!(
        note.contains("17:01:56 UTC") && note.contains("waited"),
        "{note}"
    );
    assert!(
        note.contains("newer answer") && note.contains(&later.prompt_id),
        "{note}"
    );
    if waits_again {
        assert_eq!(ended.state, ExecutionState::Waiting);
        assert_eq!(old["other_tasks_unfinished"], true);
    } else {
        assert_eq!(ended.state, ExecutionState::Done);
        let ordinary = notice(&later.task_id);
        assert_eq!(
            ordinary["public_answer"]["excerpt"],
            "Another task's answer."
        );
        assert!(ordinary.get("note").is_none());
    }
}

#[tokio::test]
async fn row1854_hand_ack_dates_the_old_answer_but_not_the_ordinary_finish() {
    hand_ack_during_another_turn("old-answer-hand-ack", false).await;
}

#[tokio::test]
async fn row1854_hand_ack_dates_the_old_answer_when_the_closing_turn_also_waits() {
    hand_ack_during_another_turn("old-answer-waits-again", true).await;
}

/// The incident of 2026-11-14: the child's second task waited on a wake whose end the agent read
/// and handled while its first task waited on a live wake, and its parent took the child for
/// finished. Row 1854: the second task ends with its own wait, and its parent hears at once that
/// this task ended and that the child still has another one open.
#[tokio::test]
async fn row1854_a_settled_task_ends_and_its_parent_hears_that_another_one_is_open() {
    let f = child_fixture("watch-open-sibling").await;
    // The end of a last wait is told by the kernel's publisher, which always runs.
    let publisher = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let first = f.begin(&f.prompt_id);
    let first_wake = f.arm(&first, "wake-first").unwrap();
    f.wait_on(&first, &first_wake.registration_id);
    let second = f.begin("turn-second");
    let second_wake = f.arm(&second, "wake-second").unwrap();
    f.wait_on(&second, &second_wake.registration_id);
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();

    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: second_wake.id.clone(),
            occurrence: "second-exit".into(),
            kind: "exit".into(),
            payload: serde_json::json!({}),
            summary: None,
            end: Some(WakeEnd::Succeeded),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    // The agent reads the end in some turn and handles it; the first wake still runs.
    let ended = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(ended.len(), 1, "{ended:?}");
    f.store()
        .agent_lifecycle(Operation::MarkShown {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequences: vec![ended[0].sequence],
            reader: None,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: ended[0].sequence,
            handled: true,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(f.task(&second.task_id).state, ExecutionState::Done);
    assert_eq!(f.task(&first.task_id).state, ExecutionState::Waiting);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while f.child_finished().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the parent hears the second task's end");
    let told = f.child_finished();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].payload["child_task_id"], second.task_id.as_str());
    assert_eq!(
        told[0].payload["other_tasks_unfinished"], true,
        "the child still waits on wake-first"
    );

    let next = f.wake_ends(&first_wake.id, &first).await;
    f.handle_inbox();
    f.end_turn(&next.prompt_id).await;
    f.runtime.sweep_agent_lifecycle().await.unwrap();
    let mut ended: Vec<String> = f
        .child_finished()
        .iter()
        .map(|event| event.payload["child_task_id"].as_str().unwrap().to_owned())
        .collect();
    ended.sort();
    let mut expected = vec![first.task_id.clone(), second.task_id.clone()];
    expected.sort();
    assert_eq!(ended, expected, "one end for each task");
    let last = f
        .child_finished()
        .into_iter()
        .find(|event| event.payload["child_task_id"] == first.task_id.as_str())
        .unwrap();
    assert_eq!(last.payload["other_tasks_unfinished"], false);
    publisher.abort();
}

/// The child's tasks a supervision pass would visit.
fn swept_tasks_of(f: &Fixture) -> Vec<String> {
    f.store()
        .agent_tasks_to_sweep()
        .unwrap()
        .into_iter()
        .filter(|task| task.agent_id == f.agent)
        .map(|task| task.task_id)
        .collect()
}

/// Row 816: the end of a turn publishes every finished task of its agent at that moment. The
/// incident above, with no supervision sweep anywhere: the parent hears both ends when the turn
/// ends, and the idle child has nothing left for a sweep to visit.
#[tokio::test]
async fn a_turn_end_publishes_every_finished_task_of_its_agent_without_a_sweep() {
    let f = child_fixture("watch-open-turn-end").await;
    let first = f.begin(&f.prompt_id);
    let first_wake = f.arm(&first, "wake-first").unwrap();
    f.wait_on(&first, &first_wake.registration_id);
    let second = f.begin("turn-second");
    let second_wake = f.arm(&second, "wake-second").unwrap();
    f.wait_on(&second, &second_wake.registration_id);
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::WakeOccurred {
            id: second_wake.id.clone(),
            occurrence: "second-exit".into(),
            kind: "exit".into(),
            payload: serde_json::json!({}),
            summary: None,
            end: Some(WakeEnd::Succeeded),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let ended = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    f.store()
        .agent_lifecycle(Operation::MarkShown {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequences: vec![ended[0].sequence],
            reader: None,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: ended[0].sequence,
            handled: true,
            reader: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    let next = f.wake_ends(&first_wake.id, &first).await;
    f.handle_inbox();
    f.end_turn(&next.prompt_id).await;
    let mut ended: Vec<String> = f
        .child_finished()
        .iter()
        .map(|event| event.payload["child_task_id"].as_str().unwrap().to_owned())
        .collect();
    ended.sort();
    let mut expected = vec![first.task_id.clone(), second.task_id.clone()];
    expected.sort();
    assert_eq!(ended, expected, "both ends are heard when the turn ends");
    assert_eq!(
        swept_tasks_of(&f),
        Vec::<String>::new(),
        "an idle agent costs a sweep nothing"
    );
}

/// Row 816: a finished task whose turn ended while its timer was armed publishes the moment the
/// owner ends that timer, while its agent is idle: no sweep and no later turn carries it.
#[tokio::test]
async fn a_finished_task_is_told_at_its_end_and_publishes_when_its_last_wait_ends() {
    let f = child_fixture("watch-open-idle-wait-end").await;
    let publisher = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string()
    };
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"check in","delay_ms":3_600_000}),
    )
    .await
    .unwrap()
    .payload;
    let wake = timer["wake_id"].as_str().unwrap().to_owned();
    let ended = f.end_turn(&f.prompt_id).await;
    assert_eq!(ended.state, ExecutionState::Done, "{ended:?}");
    // Work the turn end started (a sweep it asked for) runs out before the wait ends.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    f.assert_told_once(&task, &["check in"]);
    assert!(
        !f.published(&task),
        "the armed timer keeps the task's sources open"
    );

    f.store()
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake,
            room: f.room.clone(),
            owner: f.task(&task.task_id).owner_user_id,
        })
        .unwrap();
    let published = f.publishes(&task).await;
    publisher.abort();
    assert!(published, "the task publishes when its last wait ends");
    f.assert_told_once(&task, &["check in"]);
    assert_eq!(
        swept_tasks_of(&f),
        Vec::<String>::new(),
        "an idle agent costs a sweep nothing"
    );
}

/// Row 816 / Row 777: the owner ends a finished task's last timer while an unrelated newer turn of
/// its agent runs (with a goal whose correction later cannot start). Under row 777 the unrelated
/// newer turn must not hold the finished older task back, while the newer task whose own
/// correction is still to come must not be published early.
#[tokio::test]
async fn a_task_whose_wait_ends_during_a_turn_whose_correction_cannot_start_still_publishes() {
    let f = child_fixture("watch-open-failed-correction").await;
    let publisher = {
        let runtime = f.runtime.clone();
        tokio::spawn(async move { runtime.run_finished_task_publisher().await })
    };
    let task = f.begin(&f.prompt_id);
    let token = {
        let app = f.app.lock().await;
        app.providers
            .get_run(&f.run)
            .unwrap()
            .runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string()
    };
    let timer = call(
        &f,
        &token,
        "chariox.events.timer",
        &task,
        serde_json::json!({"label":"check in","delay_ms":3_600_000}),
    )
    .await
    .unwrap()
    .payload;
    let wake = timer["wake_id"].as_str().unwrap().to_owned();
    assert_eq!(f.end_turn(&f.prompt_id).await.state, ExecutionState::Done);

    // An unrelated newer turn with a goal runs.
    let newer_prompt = {
        let mut app = f.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &f.room, &f.agent);
        app.sessions()
            .get_session(&f.room)
            .unwrap()
            .active_prompt_for_agent(&f.agent)
            .unwrap()
            .id()
            .to_owned()
    };
    let newer = f.begin(&newer_prompt);
    f.store()
        .agent_lifecycle(Operation::StartGoal {
            task: newer.task_id.clone(),
            owner: newer.owner_user_id.clone(),
            objective: "Answer the request".into(),
            minutes: 1,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    // The owner ends the older task's timer while the unrelated newer turn runs.
    f.store()
        .agent_lifecycle(Operation::CancelOwnerWake {
            id: wake,
            room: f.room.clone(),
            owner: f.task(&task.task_id).owner_user_id,
        })
        .unwrap();
    assert!(
        f.publishes(&task).await,
        "an unrelated newer turn must not hold a finished task back once its last timer ends"
    );
    f.assert_told_once(&task, &["check in"]);

    // The newer turn ends needing a correction that cannot start: it must not publish early.
    let Outcome::Settled {
        task: mut settled,
        correction,
    } = f
        .store()
        .agent_lifecycle(Operation::Settle {
            room: f.room.clone(),
            agent: f.agent.clone(),
            prompt: newer_prompt.clone(),
            run: f.run.clone(),
            has_answer: true,
            cancelled: false,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("settled")
    };
    assert!(correction, "the goal asks for a completion check");
    assert!(
        !f.published(&newer),
        "a task whose own correction is still to come must not be published early"
    );
    f.runtime
        .owned
        .complete_local_prompt_without_advance(&f.room, &f.agent, Some(&f.run))
        .unwrap();
    settled.pending_prompt_id = None;
    let source = crate::session::PromptQueueItem::new(
        newer_prompt,
        "client-watch-open",
        &f.agent,
        "",
        crate::session::PromptStatus::Completed,
    );
    f.runtime
        .finish_agent_task_settlement(Some((settled, correction)), &source)
        .await
        .unwrap();
    assert_eq!(f.task(&newer.task_id).state, ExecutionState::Blocked);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !f.published(&newer),
        "a blocked task whose correction failed to start must stay unpublished"
    );
    publisher.abort();
    f.assert_told_once(&task, &["check in"]);
}

/// Row 1389 helper: a `dev-stub` child whose agent profile stays `"dev-stub"` so retiring its
/// hung provider run during failure settlement allows `deliver_agent_inbox` to cold-relaunch a
/// fresh `dev-stub` run when the yielded wake fires (matching real production relaunch).
async fn dev_stub_child_fixture(name: &str) -> Fixture {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-watch-open",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("child".to_owned())
                .with_parent_agent_id(parent.id())
                .with_spawn_key(format!("spawn-{name}")),
        )
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(child.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(child.id()),
            "wait for the test source",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("the child starts its prompt");
    };
    let parent_run = app
        .providers()
        .get_run_for_agent(session.id(), parent.id())
        .expect("the admitted turn has a run");
    spawn_inert_pty_for_run(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let driver = Arc::new(TestDriver {
        sink: runtime.wake_sink(KIND),
        armed: Default::default(),
        fail_arm: AtomicBool::new(false),
        cancel_pending: AtomicBool::new(false),
        lost: AtomicBool::new(false),
        lost_ids: Default::default(),
        stall: Default::default(),
    });
    runtime.register_wake_driver(Arc::downgrade(&driver) as std::sync::Weak<dyn WakeDriver>);
    runtime
        .owned
        .complete_local_prompt_without_advance(session.id(), parent.id(), Some(parent_run.id()))
        .unwrap();
    Fixture {
        runtime,
        driver,
        room: session.id().into(),
        agent: child.id().into(),
        parent: Some(parent.id().into()),
        run: run.id().into(),
        prompt_id: prompt.id().into(),
        _pty: InertPtyCleanup {
            app: app.clone(),
            provider_run_id: run.id().into(),
        },
        app,
        _worktree: worktree,
    }
}

#[tokio::test]
async fn row2950_provider_exit_after_yield_does_not_request_a_resend() {
    let f = dev_stub_child_fixture("row2950-yield-exit").await;
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-provider-exit").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "waiting on build".into(),
            now,
        })
        .unwrap();
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);

    let outcome = f
        .runtime
        .settle_unexpected_provider_run_exit_with_diagnostic(
            &f.room,
            &f.run,
            &f.agent,
            crate::provider::ProviderRunTermination::process_exit(1, now),
            Some("fixture diagnostic"),
        )
        .await
        .unwrap();
    crate::runtime::state::assert_exit_lines(&f.runtime, &f.room, &f.agent, &f.run, &[]);
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Waiting);
    assert!(
        !outcome.had_active_prompt,
        "an accepted wait has no failed turn to resend"
    );
}

#[tokio::test]
async fn row2950_diagnostic_exit_continues_on_retry_without_a_second_request() {
    let f = dev_stub_child_fixture("row2950-retry-exit").await;
    f.begin(&f.prompt_id);
    let outcome = f
        .runtime
        .settle_unexpected_provider_run_exit_with_diagnostic(
            &f.room,
            &f.run,
            &f.agent,
            crate::provider::ProviderRunTermination::process_exit(
                1,
                crate::session::unix_epoch_ms(),
            ),
            Some("fixture diagnostic"),
        )
        .await
        .unwrap();
    assert!(
        !outcome.had_active_prompt,
        "automatic retry must own this failure"
    );
    crate::runtime::state::assert_exit_lines(&f.runtime, &f.room, &f.agent, &f.run, &[]);
}

/// Row 1389 (farmfix regression): when a turn has already called `chariox.events.yield`
/// (`task.wait.is_some()`, waiting to commit at turn end) and the provider stalls/fails before
/// closing the turn (e.g., Antigravity 120 s silence watchdog), settling the failed turn must
/// commit `ExecutionState::Waiting` (not `Blocked` / `AgentState::Error`) so the yielded wake
/// still delivers automatically when the awaited source finishes.
#[tokio::test]
async fn row1389_stalled_turn_after_accepted_yield_commits_waiting_and_delivers_pending_wake() {
    let f = dev_stub_child_fixture("row1389-yield-watchdog-wake").await;
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-farmfix-build").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "waiting on build".into(),
            now,
        })
        .unwrap();
    assert_eq!(f.task(&task.task_id).state, ExecutionState::Working);

    f.runtime
        .fail_owned_provider_prompt(
            &f.room,
            &f.run,
            "Antigravity stopped emitting runtime events for 120 s without completing the active turn; the turn was settled so queued messages can continue. Send the request again.",
            true,
        )
        .await
        .unwrap();

    let settled = f.task(&task.task_id);
    assert_eq!(
        settled.state,
        ExecutionState::Waiting,
        "a yielded turn settled by the stall watchdog must commit Waiting, not Blocked: {settled:?}"
    );
    let agent = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
    assert_ne!(
        agent.state(),
        crate::agent::AgentState::Error,
        "a yielded turn settled cleanly to Waiting must not leave the agent in Error"
    );

    // When the yielded build finishes later, the wake must cold-relaunch and start the next turn.
    let woken = f.wake_ends(&wake.id, &task).await;
    assert_eq!(woken.state, ExecutionState::Working);
    assert_ne!(woken.prompt_id, task.prompt_id);
    let relaunched = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.agent)
        .expect("wake delivery cold-relaunched a fresh provider run");
    assert_ne!(relaunched.id(), f.run);
    let _ = f.app.lock().await.end_agent_provider_run(&f.room, &f.agent);
}

/// Row 1389 (farmfix regression — wake finishes BEFORE watchdog fires): if the awaited source
/// completes while the provider is still hung after `chariox.events.yield`, settling the stalled
/// turn must commit `Waiting` and immediately deliver the already-pending inbox wake.
#[tokio::test]
async fn row1389_stalled_turn_after_accepted_yield_delivers_already_pending_wake() {
    let f = dev_stub_child_fixture("row1389-yield-pending-wake").await;
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-farmfix-early-exit").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "waiting on build".into(),
            now,
        })
        .unwrap();

    // The watched process finishes while Antigravity is still hung before end_turn.
    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence(&wake.id, "early-exit", Some(WakeEnd::Succeeded)))
        .unwrap();

    f.runtime
        .fail_owned_provider_prompt(
            &f.room,
            &f.run,
            "Antigravity stopped emitting runtime events for 120 s without completing the active turn; the turn was settled so queued messages can continue. Send the request again.",
            true,
        )
        .await
        .unwrap();

    let woken = f.next_turn_of(&task).await;
    assert_eq!(woken.state, ExecutionState::Working);
    assert_ne!(woken.prompt_id, task.prompt_id);
    let tasks = f
        .store()
        .agent_tasks(Some(&f.room), Some(&f.agent))
        .unwrap();
    assert_eq!(
        tasks.len(),
        1,
        "early-exit wake must resume the yielded task instead of spawning a duplicate: {tasks:?}"
    );
    let relaunched = f
        .runtime
        .owned
        .provider_store
        .get_run_for_agent(&f.room, &f.agent)
        .expect("wake delivery cold-relaunched a fresh provider run");
    assert_ne!(relaunched.id(), f.run);
    let _ = f.app.lock().await.end_agent_provider_run(&f.room, &f.agent);
}

/// Row 1389 r4 regression (P2 #1): a workflow turn whose provider stalls/fails after
/// `chariox.events.yield` already fails the workflow run in `fail_turn_of_provider_run`;
/// it must NOT commit the failed workflow node's task into `ExecutionState::Waiting` or
/// wake a continuation into the already-failed workflow run.
#[tokio::test]
async fn row1389_stalled_workflow_turn_with_open_yield_does_not_settle_to_waiting() {
    let worktree = crate::test_support::TestWorktree::new("row1389-workflow-yield-stall");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("wf-r1389".to_string()))
        .unwrap();
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .unwrap();
    app.sessions_mut()
        .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
        .unwrap();
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .unwrap();
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("go".into()),
        )
        .unwrap();
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("wf-ack:{node_run_id}"),
            "workflow prompt".to_string(),
            None,
            None,
        )
        .unwrap();
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_id)
        .unwrap();
    let prompt_item = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent.id(),
        "workflow prompt",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &node_run_id);
    let prompt_id = prompt_item.id().to_string();
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt_item, false)
        .unwrap();
    spawn_inert_pty_for_run(&mut app, run.id());
    let room_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let run_id = run.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let driver = Arc::new(TestDriver {
        sink: runtime.wake_sink(KIND),
        armed: Default::default(),
        fail_arm: AtomicBool::new(false),
        cancel_pending: AtomicBool::new(false),
        lost: AtomicBool::new(false),
        lost_ids: Default::default(),
        stall: Default::default(),
    });
    runtime.register_wake_driver(Arc::downgrade(&driver) as std::sync::Weak<dyn WakeDriver>);
    let f = Fixture {
        runtime,
        driver,
        room: room_id,
        agent: agent_id,
        parent: None,
        run: run_id,
        prompt_id: prompt_id.clone(),
        _pty: InertPtyCleanup {
            app: app.clone(),
            provider_run_id: run.id().into(),
        },
        app,
        _worktree: worktree,
    };
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-wf-yield").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "waiting on workflow child".into(),
            now,
        })
        .unwrap();

    f.runtime
        .fail_owned_provider_prompt(
            &f.room,
            &f.run,
            "Antigravity stopped emitting runtime events for 120 s without completing the active turn.",
            true,
        )
        .await
        .unwrap();

    let settled = f.task(&task.task_id);
    assert_eq!(
        settled.state,
        ExecutionState::Blocked,
        "a failed workflow turn must settle Blocked, never Waiting into a failed workflow run: {settled:?}"
    );
    let agent_after = f.runtime.owned.agent_store.get_agent(&f.agent).unwrap();
    assert_eq!(agent_after.state(), crate::agent::AgentState::Error);
    let wf_run_after = f
        .runtime
        .owned
        .session_store
        .get_session(&f.room)
        .unwrap()
        .workflow_run(workflow_run.id())
        .cloned()
        .expect("workflow run should remain inspectable");
    assert!(
        wf_run_after.status().is_terminal(),
        "workflow run must already be failed/terminal: {:?}",
        wf_run_after.status()
    );

    // Even after the yielded source finishes later, no continuation wakes into the dead workflow run.
    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence(&wake.id, "late-exit", Some(WakeEnd::Succeeded)))
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let session_after = f.runtime.owned.session_store.get_session(&f.room).unwrap();
    assert!(
        f.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_after, &f.agent)
            .is_none(),
        "late wake must not launch a turn for a failed workflow run"
    );
    let _ = f.app.lock().await.end_agent_provider_run(&f.room, &f.agent);
}

/// Row 1389 r4 regression (P2 #2): when all waited registrations have ended and their completion
/// outcomes were already handled in-turn, a leftover non-outcome inbox row (such as `timer_fired`)
/// referencing the same task must NOT make `task_has_open_accepted_yield` return true and allow
/// `Operation::Settle` to close the stalled/failed turn as `ExecutionState::Done`.
#[tokio::test]
async fn row1389_stalled_turn_with_only_non_outcome_inbox_event_does_not_close_as_done() {
    let f = dev_stub_child_fixture("row1389-non-outcome-inbox").await;
    let task = f.begin(&f.prompt_id);
    let wake = f.arm(&task, "wake-handled-before-stall").unwrap();
    let now = crate::session::unix_epoch_ms();
    f.store()
        .agent_lifecycle(Operation::Yield {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            registrations: vec![wake.registration_id.clone()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "waiting on build".into(),
            now,
        })
        .unwrap();

    // The waited wake finishes and is fully handled in the same turn.
    f.runtime
        .wake_sink(KIND)
        .occurred(f.occurrence(&wake.id, "handled-exit", Some(WakeEnd::Succeeded)))
        .unwrap();
    let completion_seq = f
        .store()
        .agent_inbox(&f.room, &f.agent, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.source_id == wake.id)
        .expect("completion inbox event")
        .sequence;
    f.store()
        .agent_lifecycle(Operation::MarkShown {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequences: vec![completion_seq],
            reader: None,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Ack {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: completion_seq,
            handled: true,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();

    // Insert an accepted non-outcome inbox row (`timer_fired`) referencing the same task.
    let Outcome::Event(timer_event) = f
        .store()
        .agent_lifecycle(Operation::Occur(
            crate::durable_state::agent_lifecycle::occurrence(
                &f.room,
                &f.agent,
                "timer-non-outcome",
                "timer-occ-1",
                "timer_fired",
                serde_json::json!({"task_id": task.task_id}),
            ),
        ))
        .unwrap()
    else {
        panic!("expected inbox event");
    };
    f.store()
        .agent_lifecycle(Operation::Attempt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: timer_event.sequence,
            prompt: f.prompt_id.clone(),
            target: Some(f.prompt_id.clone()),
            run: Some(f.run.clone()),
            now: crate::session::unix_epoch_ms(),
            work: None,
            through: timer_event.sequence,
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::Receipt {
            room: f.room.clone(),
            agent: f.agent.clone(),
            sequence: timer_event.sequence,
            state: "accepted".into(),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    // Now the provider stalls before closing the turn. Because all waited outcomes are already
    // handled and only a non-outcome `timer_fired` row remains, the task must settle `Blocked`
    // (via `end_failed_turn`), NOT `ExecutionState::Done`.
    f.runtime
        .fail_owned_provider_prompt(
            &f.room,
            &f.run,
            "Antigravity stopped emitting runtime events for 120 s without completing the active turn.",
            true,
        )
        .await
        .unwrap();

    let settled = f.task(&task.task_id);
    assert_eq!(
        settled.state,
        ExecutionState::Blocked,
        "non-outcome inbox row must not trigger Operation::Settle -> Done on a stalled turn: {settled:?}"
    );
    let _ = f.app.lock().await.end_agent_provider_run(&f.room, &f.agent);
}

#[tokio::test]
async fn only_every_turn_wakes_the_parent_when_a_child_yields_without_finishing() {
    use crate::durable_state::agent_lifecycle::finish_notice::Notify;
    for choice in [Notify::Results, Notify::EveryTurn, Notify::InboxOnly] {
        let f = child_fixture("child-yield-notice").await;
        let Outcome::Task(task) = f
            .store()
            .agent_lifecycle(Operation::BeginAssigned {
                owner: "local".into(),
                room: f.room.clone(),
                agent: f.agent.clone(),
                prompt: f.prompt_id.clone(),
                run: Some(f.run.clone()),
                notify: choice,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("expected an assigned task")
        };
        let wake = f.arm(&task, "check-again").unwrap();
        f.wait_on(&task, &wake.registration_id);
        let task = f.end_turn(&f.prompt_id).await;
        assert_eq!(task.state, ExecutionState::Waiting);
        assert!(f.child_finished().is_empty());
        assert!(!f.published(&task));
        let notices: Vec<_> = f
            .store()
            .agent_inbox(&f.room, f.parent.as_deref().unwrap(), 0)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "peer_event")
            .collect();
        assert_eq!(notices.len(), 1, "{choice:?}");
        assert_eq!(notices[0].quiet_notice(), choice != Notify::EveryTurn);
        assert_eq!(notices[0].payload["waiting"], true);
    }
}
