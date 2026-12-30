// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 3170: an external `BEGIN EXCLUSIVE` lock on `history/operational.db`
//! must not lose accepted user prompts, drop already-shown answers, leave an
//! agent permanently `Working`, or block another Room behind a 10 s retry loop.

use super::*;
use crate::local::test_support::LocalRouterTestHarness;
use crate::local::{
    AttachToSessionRequest, LocalDaemonRequest, LocalDaemonResponse, SubmitPromptRequest,
};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::session::{PromptSubmissionOutcome, SessionAgentDefaults};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct ExclusiveDbLock {
    release: Option<mpsc::Sender<()>>,
    holder: Option<std::thread::JoinHandle<()>>,
}

impl ExclusiveDbLock {
    fn acquire(path: &Path) -> Self {
        let path = path.to_path_buf();
        let (acquired_tx, acquired_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&path).expect("open operational.db for lock");
            conn.busy_timeout(Duration::from_secs(10))
                .expect("set busy timeout");
            conn.execute_batch("BEGIN EXCLUSIVE")
                .expect("acquire BEGIN EXCLUSIVE on operational.db");
            acquired_tx.send(()).expect("signal lock acquired");
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK");
        });
        acquired_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("exclusive lock thread should acquire lock");
        Self {
            release: Some(release_tx),
            holder: Some(holder),
        }
    }

    fn release(mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(());
        }
        if let Some(holder) = self.holder.take() {
            holder.join().expect("lock holder thread should exit");
        }
    }
}

impl Drop for ExclusiveDbLock {
    fn drop(&mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(());
        }
        if let Some(holder) = self.holder.take() {
            let _ = holder.join();
        }
    }
}

fn history_contents(path: &Path, session_id: &str, kind: &str) -> Vec<String> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open operational.db read-only");
    let mut stmt = conn
        .prepare(
            "SELECT COALESCE(content, '') FROM history_events
             WHERE session_id = ?1 AND kind = ?2
             ORDER BY sequence ASC",
        )
        .expect("prepare history query");
    stmt.query_map(rusqlite::params![session_id, kind], |row| row.get(0))
        .expect("query history_events")
        .collect::<Result<Vec<String>, _>>()
        .expect("collect history contents")
}

fn wait_for_history_content(
    path: &Path,
    session_id: &str,
    kind: &str,
    needle: &str,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if history_contents(path, session_id, kind)
            .iter()
            .any(|content| content.contains(needle))
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn inert_codex_run(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
) -> crate::provider::RuntimeProviderRun {
    let request = crate::provider::LaunchProviderRequest::new(
        session_id,
        "codex",
        "codex",
        "default",
        "gpt-5.3-codex-spark",
    )
    .with_agent_id(agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-row3170-lock",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "test-row3170-lock".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("ws://test-row3170-lock".to_string()),
        },
    );
    run.mark_running();
    spawn_inert_pty_for_run(app, run.id());
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session_id, Some(run.id().to_string()))
        .expect("active provider run should be set");
    run
}

fn create_room_and_attach(
    harness: &LocalRouterTestHarness,
    label: &str,
    client_id: &str,
) -> (String, String, String) {
    let LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness
                .fixture_session_request(label)
                .with_agent_defaults(SessionAgentDefaults::new("dev-stub")),
        ))
        .expect("create room")
    else {
        panic!("expected SessionCreated with default agent");
    };
    let LocalDaemonResponse::SessionAttached { attachment, .. } = harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().into(),
                client_id: client_id.into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach client")
    else {
        panic!("expected SessionAttached");
    };
    (
        session.id().to_string(),
        agent.id().to_string(),
        attachment.id().to_string(),
    )
}

#[test]
fn row3170_locked_history_never_accepts_and_loses_user_prompt() {
    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id, attachment_id) =
        create_room_and_attach(&harness, "row3170-user-prompt", "client-user-prompt");
    let runtime = harness.runtime_state();
    let db_path: PathBuf = runtime.owned.operational_history_store.path().to_path_buf();

    let lock = ExclusiveDbLock::acquire(&db_path);
    let prompt_text = "row3170 user prompt under exclusive lock";
    let response = harness.dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id,
        target_agent_id: Some(agent_id.clone()),
        prompt: prompt_text.into(),
        attachments: Vec::new(),
    }));
    lock.release();

    match response {
        Ok(LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { prompt },
            ..
        }) => {
            assert!(
                wait_for_history_content(
                    &db_path,
                    &session_id,
                    "user_prompt",
                    prompt_text,
                    Duration::from_secs(3),
                ),
                "prompt {} was taken as sent while operational.db was locked, \
                 but its user_prompt row was lost even after the lock cleared (rows: {:?})",
                prompt.id(),
                history_contents(&db_path, &session_id, "user_prompt"),
            );
        }
        Ok(LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Queued { .. },
            ..
        }) => panic!("idle agent unexpectedly queued the prompt"),
        Ok(other) => panic!("unexpected SubmitPrompt response: {other:?}"),
        Err(_) => {
            let room = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            assert!(
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&room, &agent_id)
                    .is_none(),
                "a refused SubmitPrompt must not leave an active prompt started"
            );
        }
    }
}

#[tokio::test]
async fn row3170_locked_history_saves_shown_answer_once_lock_clears() {
    let worktree = crate::test_support::TestWorktree::new("row3170-shown-answer");
    let config = crate::config::DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("create session");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3170-client-answer",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attach client");
    app.providers_mut().use_manual_output_polls_for_tests();
    let run = inert_codex_run(&mut app, session.id(), agent.id());
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "question\n".to_string(),
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("start prompt")
    else {
        panic!("expected prompt to start");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("mark delivered");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();

    let lock = ExclusiveDbLock::acquire(&db_path);
    let answer_text = "row3170 shown answer under exclusive lock";
    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-shown-1".to_string()),
                    bytes: answer_text.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-shown-1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    let _ = runtime
        .pump_owned_structured_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
        )
        .await;
    let shown = runtime
        .owned
        .terminal_stream
        .drain_output_records(session.id(), attachment.id())
        .into_iter()
        .any(|record| String::from_utf8_lossy(&record.bytes).contains(answer_text));
    assert!(
        shown,
        "the answer must be shown live to the attached client"
    );

    lock.release();

    assert!(
        wait_for_history_content(
            &db_path,
            session.id(),
            "provider_output",
            answer_text,
            Duration::from_secs(3),
        ),
        "an answer already shown to the person was dropped instead of saved once operational.db unlocked (rows: {:?})",
        history_contents(&db_path, session.id(), "provider_output"),
    );
}

#[tokio::test]
async fn row3170_locked_history_at_turn_end_never_leaves_agent_working_forever() {
    use crate::durable_state::agent_lifecycle::Operation;

    let worktree = crate::test_support::TestWorktree::new("row3170-turn-end-working");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("create session");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3170-client-end",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attach client");
    app.providers_mut().use_manual_output_polls_for_tests();
    let run = inert_codex_run(&mut app, session.id(), agent.id());
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "finish cleanly\n".to_string(),
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("start prompt")
    else {
        panic!("expected prompt to start");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("mark delivered");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .expect("begin lifecycle task");
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();

    let lock = ExclusiveDbLock::acquire(&db_path);
    let final_reply = "row3170 final reply under exclusive lock";
    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-final-1".to_string()),
                    bytes: final_reply.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-final-1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    runtime.pump_ready_provider_output_run(run.id()).await;
    lock.release();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let after = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        if runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&after, agent.id())
            .is_none()
            || Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&after, agent.id())
            .is_none(),
        "agent stayed permanently Working after turn/completed while operational.db was locked"
    );
    assert!(
        wait_for_history_content(
            &db_path,
            session.id(),
            "provider_output",
            final_reply,
            Duration::from_secs(3),
        ),
        "final reply must be saved once operational.db unlocks (rows: {:?})",
        history_contents(&db_path, session.id(), "provider_output"),
    );
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .expect("read settlement");
    assert!(
        settlement.is_some(),
        "turn settlement must be persisted once operational.db unlocks"
    );
}

#[test]
fn row3170_locked_history_does_not_block_other_room_behind_ten_second_retry() {
    let harness = LocalRouterTestHarness::new();
    let (room_a, agent_a, attachment_a) =
        create_room_and_attach(&harness, "row3170-room-a", "client-room-a");
    let (room_b, agent_b, attachment_b) =
        create_room_and_attach(&harness, "row3170-room-b", "client-room-b");
    let runtime = harness.runtime_state();
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();

    let lock = ExclusiveDbLock::acquire(&db_path);
    let router_a = harness.router_for_test();
    let request_a = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        session_id: room_a.clone(),
        attachment_id: attachment_a,
        target_agent_id: Some(agent_a),
        prompt: "room A prompt under lock".into(),
        attachments: Vec::new(),
    });
    let command_a = KernelCommand::from_local_request_with_caller(
        "row3170-room-a-submit",
        KernelCommandSource::LocalCli,
        KernelCaller::default()
            .with_connection_class(crate::local::KernelConnectionClass::Terminal),
        None,
        None,
        &request_a,
    );
    let task_a =
        harness.spawn_test_task(async move { router_a.dispatch(command_a, request_a).await });

    std::thread::sleep(Duration::from_millis(200));

    let started_b = Instant::now();
    let response_b = harness.dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        session_id: room_b.clone(),
        attachment_id: attachment_b,
        target_agent_id: Some(agent_b),
        prompt: "room B prompt under lock".into(),
        attachments: Vec::new(),
    }));
    let elapsed_b = started_b.elapsed();

    lock.release();
    let _ = harness.block_on(task_a);

    assert!(
        elapsed_b < Duration::from_secs(4),
        "Room B SubmitPrompt waited {:?} behind Room A's locked operational.db write",
        elapsed_b
    );
    if matches!(
        response_b,
        Ok(LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { .. },
            ..
        })
    ) {
        assert!(
            wait_for_history_content(
                &db_path,
                &room_b,
                "user_prompt",
                "room B prompt under lock",
                Duration::from_secs(3),
            ),
            "Room B accepted prompt was lost after operational.db unlocked"
        );
    }
}

#[tokio::test]
async fn row3170_locked_history_reload_and_search_see_pending_message_and_answer_once_in_order() {
    use crate::durable_state::agent_lifecycle::Operation;

    let worktree = crate::test_support::TestWorktree::new("row3170-reload-search-locked");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("create session");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3170-reload-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attach client");
    app.providers_mut().use_manual_output_polls_for_tests();
    let run = inert_codex_run(&mut app, session.id(), agent.id());
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "zeldaquartz user question while locked\n".to_string(),
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("start prompt")
    else {
        panic!("expected prompt to start");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("mark delivered");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .expect("begin lifecycle task");
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();

    let lock = ExclusiveDbLock::acquire(&db_path);
    let user_msg = "zeldaquartz user question while locked";
    let reply_msg = "orioncobalt shown answer while locked";
    runtime
        .owned
        .append_started_user_prompt_history(
            session.id(),
            attachment.id(),
            &prompt,
            crate::session::unix_epoch_ms(),
        )
        .expect("user prompt spools cleanly while locked");
    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-reload-1".to_string()),
                    bytes: reply_msg.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-reload-1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );
    runtime.pump_ready_provider_output_run(run.id()).await;

    // STILL LOCKED: verify page reload, outline, history, search, public_history search & turn,
    // and settlement ALL see the message and shown answer ONCE, in order.
    assert!(runtime.owned.operational_history_store.has_pending_events());
    let assert_all_readers_consistent = |phase: &str| {
        let store = &runtime.owned.operational_history_store;
        let entries = store
            .load_session_history_entries(session.id(), Some(agent.id()))
            .expect("load_session_history_entries");
        let user_positions: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.text.contains(user_msg))
            .map(|(i, _)| i)
            .collect();
        let reply_positions: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.text.contains(reply_msg))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(user_positions.len(), 1, "{phase}: user prompt count");
        assert_eq!(reply_positions.len(), 1, "{phase}: reply count");
        assert!(
            user_positions[0] < reply_positions[0],
            "{phase}: user prompt must precede reply"
        );

        let (newest, _) = store
            .load_newest_agent_events(session.id(), agent.id(), 1024 * 1024)
            .expect("load_newest_agent_events");
        assert!(newest
            .iter()
            .any(|e| e.content.as_deref().is_some_and(|c| c.contains(user_msg))));
        assert!(newest
            .iter()
            .any(|e| e.content.as_deref().is_some_and(|c| c.contains(reply_msg))));

        let turn_entries = store
            .load_prompt_turn_history_entries(session.id(), agent.id(), prompt.id())
            .expect("load_prompt_turn_history_entries");
        assert!(
            turn_entries.iter().any(|e| e.text.contains(user_msg)),
            "{phase}: turn user"
        );
        assert!(
            turn_entries.iter().any(|e| e.text.contains(reply_msg)),
            "{phase}: turn reply"
        );

        let queried = store
            .query_events(crate::history::HistoryEventQuery {
                session_id: Some(session.id().to_string()),
                text: Some("orioncobalt".to_string()),
                ..Default::default()
            })
            .expect("query_events");
        assert_eq!(queried.len(), 1, "{phase}: query_events search hit");

        let _guard = store.lock_public_history().unwrap();
        let search = store
            .search_public_history_locked(
                session.owner_user_id(),
                session.id(),
                Some(agent.id()),
                "orioncobalt",
                10,
                None,
            )
            .expect("search_public_history_locked");
        assert_eq!(search.hits.len(), 1, "{phase}: public history search hit");
        let read_msg = store
            .read_public_message_locked(
                session.owner_user_id(),
                session.id(),
                &search.hits[0].event_ref,
            )
            .expect("read_public_message_locked");
        assert!(
            read_msg.is_some_and(|doc| doc.text.contains(reply_msg)),
            "{phase}: read_public_message_locked"
        );
        let pub_turn = store
            .public_history_turn_locked(
                session.owner_user_id(),
                session.id(),
                agent.id(),
                Some(prompt.id()),
                0,
                20,
            )
            .expect("public_history_turn_locked");
        assert!(
            pub_turn
                .events
                .iter()
                .any(|doc| doc.text.contains(reply_msg)),
            "{phase}: public_history_turn_locked"
        );
        drop(_guard);

        let settlement = store
            .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
            .expect("load_prompt_settlement_event");
        assert!(settlement.is_some(), "{phase}: settlement visible");
    };

    assert_all_readers_consistent("while-locked");

    lock.release();
    assert!(
        wait_for_history_content(
            &db_path,
            session.id(),
            "provider_output",
            reply_msg,
            Duration::from_secs(5)
        ),
        "reply must drain into operational.db"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime.owned.operational_history_store.has_pending_events() && Instant::now() < deadline
    {
        runtime
            .owned
            .operational_history_store
            .trigger_pending_drain_for_test();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_all_readers_consistent("after-drain");
}

#[test]
fn row3170_spool_cap_refuses_submit_prompt_and_agent_message_with_one_plain_sentence() {
    let harness = LocalRouterTestHarness::new();
    let (session_id, agent_id, attachment_id) =
        create_room_and_attach(&harness, "row3170-cap-refusal", "client-cap");
    let runtime = harness.runtime_state();
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();

    // Lock operational.db and fill a tight spool cap so the next message must be refused.
    runtime
        .owned
        .operational_history_store
        .set_pending_cap_bytes_for_test(400);
    let lock = ExclusiveDbLock::acquire(&db_path);
    runtime
        .owned
        .operational_history_store
        .append_operational_event(
            crate::history::HistoryEventKind::Notice,
            Some(crate::history::HistoryEventRole::System),
            Some("fill-cap".to_string()),
            Default::default(),
            crate::history::HistoryEventTurnContext {
                session_id: Some(session_id.clone()),
                ..Default::default()
            },
        )
        .expect("initial event fits inside 400-byte test cap");
    assert!(runtime.owned.operational_history_store.has_pending_events());

    // 1. Page / phone / CLI path (`SubmitPrompt`): refuses cleanly with plain sentence, no turn started.
    let refused = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            session_id: session_id.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: Some(agent_id.clone()),
            prompt: "this draft must stay in the prompt bar".into(),
            attachments: Vec::new(),
        }))
        .expect_err("SubmitPrompt must refuse when spool cap is full");
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&refused);
    assert_eq!(mapped.code, crate::boundary_constants::ROOM_TOOL_RETRY_CODE);
    assert!(mapped.retryable);
    assert_eq!(
        mapped.message,
        crate::history::pending_spool::HISTORY_BUSY_REFUSAL_MESSAGE
    );
    let room = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room, &agent_id)
            .is_none(),
        "refused SubmitPrompt must not start a turn"
    );

    // 2. Agent message path (`send_agent_message` via runtime tool): refuses with the same plain sentence.
    let sender = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    let agent_result = harness.block_on(runtime.handle_send_agent_message_runtime_tool(
        &room,
        &sender,
        serde_json::json!({
            "agent": agent_id,
            "message": "agent message while spool full",
            "origin_prompt_id": "prompt-origin-cap"
        }),
    ));
    let refused_text = match agent_result {
        Ok(tool_result) => tool_result.payload.to_string(),
        Err(error) => error.to_string(),
    };
    assert!(
        refused_text.contains(crate::history::pending_spool::HISTORY_BUSY_REFUSAL_MESSAGE),
        "agent message refusal must carry the plain sentence, got: {refused_text}"
    );

    lock.release();
}

#[tokio::test]
async fn row3170_unwritable_history_on_all_early_exit_paths_still_settles_turn() {
    use crate::durable_state::agent_lifecycle::Operation;

    let worktree = crate::test_support::TestWorktree::new("row3170-early-exits");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("create session");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row3170-early-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attach client");
    app.providers_mut().use_manual_output_polls_for_tests();
    let run = inert_codex_run(&mut app, session.id(), agent.id());
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "turn when saving fails completely\n".to_string(),
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("start prompt")
    else {
        panic!("expected prompt to start");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("mark delivered");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .expect("begin lifecycle task");

    // Force EVERY history write (including spool) to fail via 0-byte spool cap + exclusive DB lock.
    runtime
        .owned
        .operational_history_store
        .set_pending_cap_bytes_for_test(0);
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();
    let lock = ExclusiveDbLock::acquire(&db_path);

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-fail-1".to_string()),
                    bytes: b"unsaved final output".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-fail-1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    // Even when BOTH operational.db AND the pending spool fail on record_provider_usage,
    // flush_provider_history, and append_prompt_settlement, the turn must end honestly.
    runtime.pump_ready_provider_output_run(run.id()).await;
    lock.release();

    let after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&after, agent.id())
            .is_none(),
        "turn must still settle honestly when both DB and spool cannot save"
    );
}
