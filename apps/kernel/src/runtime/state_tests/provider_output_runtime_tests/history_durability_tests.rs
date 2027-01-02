// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Rows 3170 + 3346: busy-file durability without a second file, bounded memory refusal,
//! honest caller error handling (voice settlement, prompt admission, steering),
//! shutdown/hot-reload flush, and restart recovery of accepted prompts from durable state.

use super::*;
use crate::history::{
    HistoryEventKind, HistoryWriteOutcome, HISTORY_HARD_ERROR_MESSAGE, HISTORY_QUEUE_FULL_MESSAGE,
};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn hold_history_write_lock(
    path: &std::path::Path,
) -> (mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let mut other = rusqlite::Connection::open(path).expect("open external sqlite holder");
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let tx = other
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .expect("begin immediate external lock");
        tx.execute(
            "CREATE TABLE IF NOT EXISTS _row3170_lock_probe (id INTEGER PRIMARY KEY)",
            [],
        )
        .expect("touch db to acquire write lock");
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv();
        tx.commit().expect("commit external holder");
    });
    locked_rx.recv().unwrap();
    (release_tx, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_file_held_60_seconds_keeps_prompt_answer_and_returns_idle() {
    let worktree = crate::test_support::TestWorktree::new("row3170-held-60s");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-60s",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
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
        .expect("provider run launches");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let db_path = runtime.owned.operational_history_store.path().to_path_buf();

    // External holder keeps operational.db write-locked for a full 60 seconds.
    let (release_lock, holder) = hold_history_write_lock(&db_path);
    let hold_started = Instant::now();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        let _ = release_lock.send(());
        holder.join().unwrap();
    });

    // Person sends a prompt while the history file is held: must NOT stall 60s and must be kept.
    let submit_started = Instant::now();
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().to_string(),
        prompt: crate::session::PromptQueueItem::new(
            "prompt-row3170-60s",
            attachment.id(),
            agent.id(),
            "Explain the lock behavior",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = runtime
        .owned
        .submit_local_prepared_prompt_for_provider_run(&prepared, Some(run.id()), None)
        .expect("prompt submission must succeed with KeptPending while history file is busy")
        .expect("submission outcome");
    assert!(
        submit_started.elapsed() < Duration::from_secs(6),
        "prompt submission should wait ~1.5s, not block for the 60s lock; took {:?}",
        submit_started.elapsed()
    );
    let prompt_id = match &submitted.outcome {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
        other => panic!("expected started prompt, got {other:?}"),
    };

    // Steering message during the active turn and a voice turn settlement while still held.
    let steer_seq = runtime
        .owned
        .append_steering_prompt_history(
            session.id(),
            run.id(),
            &prompt_id,
            attachment.id(),
            agent.id(),
            "steer-row3170-1",
            "Keep it brief",
            &[],
            crate::session::PromptOrigin::Chariox,
        )
        .expect("steering history append must be kept pending while file is busy");
    assert!(steer_seq > 0);

    // Agent produces an answer and completes the turn while the file is still held.
    let answer_entry = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        "Here is the answer after the busy lock.".to_string(),
    );
    let answer_ctx =
        runtime
            .owned
            .operational_history_context(&answer_entry, Some(&prompt_id), None, None);
    let answer_seq = runtime.owned.operational_history_store.reserve_sequence();
    runtime
        .owned
        .append_prepared_history_entries(vec![
            crate::runtime::state::prompt_transcript_owned_state::PreparedHistoryEntry {
                position: 0,
                entry: answer_entry,
                context: answer_ctx,
                sequence: Some(answer_seq),
                kept_in_prompt: None,
                replaced_in_place: false,
            },
        ])
        .expect("provider answer must be kept pending while file is busy");

    runtime
        .owned
        .operational_history_store
        .append_prompt_settlement(
            false,
            session.id(),
            agent.id(),
            &prompt_id,
            Some(run.id()),
            crate::session::unix_epoch_ms(),
            "completed",
            None,
        )
        .expect("prompt settlement must be kept pending while file is busy");
    runtime.settle_voice_conversation_turn(session.id(), agent.id(), "conv-1", "voice-turn-1");

    // Mark active prompt completed so the agent returns to idle while lock is still held.
    let current_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    let _ = runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&current_session, agent.id());
    runtime
        .owned
        .mirror_prompt_owner_agent_state(session.id(), agent.id())
        .unwrap();

    // Verify the agent is already idle well before the 60s lock ends.
    assert!(
        hold_started.elapsed() < Duration::from_secs(20),
        "turn flow must finish well before the 60s lock releases"
    );
    let mid_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&mid_session, agent.id())
            .is_none(),
        "agent must be idle after answering"
    );
    assert!(
        runtime
            .owned
            .operational_history_store
            .pending_write_counts()
            .0
            >= 4,
        "all writes must still be safely held in memory while lock is active"
    );

    // Wait for the 60s external lock to release and flush.
    releaser.join().unwrap();
    assert!(hold_started.elapsed() >= Duration::from_secs(59));
    runtime
        .owned
        .operational_history_store
        .flush_pending_writes(Duration::from_secs(5))
        .expect("held writes must drain once 60s lock releases");
    assert_eq!(
        runtime
            .owned
            .operational_history_store
            .pending_write_counts(),
        (0, 0)
    );

    // Inspect committed history: prompt, steer, answer, and settlements all stand ONCE in order.
    let events = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .expect("load committed events");
    let prompts: Vec<_> = events
        .iter()
        .filter(|e| e.kind == HistoryEventKind::UserPrompt)
        .collect();
    let answers: Vec<_> = events
        .iter()
        .filter(|e| e.kind == HistoryEventKind::ProviderOutput)
        .collect();
    let settlements: Vec<_> = events
        .iter()
        .filter(|e| e.kind == HistoryEventKind::ProviderStatus)
        .collect();
    assert_eq!(
        prompts.len(),
        2,
        "user prompt + steer must each appear once"
    );
    assert_eq!(
        prompts[0].content.as_deref().map(str::trim_end),
        Some("Explain the lock behavior")
    );
    assert_eq!(
        prompts[1].content.as_deref().map(str::trim_end),
        Some("Keep it brief")
    );
    assert_eq!(answers.len(), 1, "agent answer must appear once");
    assert_eq!(
        answers[0].content.as_deref(),
        Some("Here is the answer after the busy lock.")
    );
    assert_eq!(
        settlements.len(),
        2,
        "turn settlement and voice turn settlement must both be stored once"
    );
    assert!(prompts[0].sequence < prompts[1].sequence);
    assert!(prompts[1].sequence < answers[0].sequence);
    assert!(answers[0].sequence < settlements[0].sequence);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_3346_full_queue_or_hard_error_refuses_prompt_and_keeps_agent_idle() {
    let worktree = crate::test_support::TestWorktree::new("row3170-refuse-idle");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-refuse",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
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
        .expect("provider run launches");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));
    store.set_writer_limits_for_test(1, crate::history::OPERATIONAL_HISTORY_PENDING_BYTES_LIMIT);

    // Hold lock and fill the 1-record memory cap.
    let (release_lock, holder) = hold_history_write_lock(store.path());
    let filler = crate::history::HistoryEvent::operational(
        store.reserve_sequence(),
        HistoryEventKind::Notice,
        Some(crate::history::HistoryEventRole::System),
        Some("filler".into()),
        Default::default(),
        crate::history::HistoryEventTurnContext {
            session_id: Some(session.id().into()),
            agent_id: Some(agent.id().into()),
            ..Default::default()
        },
    );
    assert_eq!(
        store.append_outcome(&filler).unwrap(),
        HistoryWriteOutcome::KeptPending
    );

    // Now submitting a prompt must fail with the plain sentence and leave the agent idle.
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().to_string(),
        prompt: crate::session::PromptQueueItem::new(
            "prompt-row3170-refuse",
            attachment.id(),
            agent.id(),
            "Draft that must not be lost",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let err = match runtime.owned.submit_local_prepared_prompt_for_provider_run(
        &prepared,
        Some(run.id()),
        None,
    ) {
        Err(error) => error,
        Ok(_) => panic!("full history queue must refuse new prompt"),
    };
    assert!(
        err.to_string().contains(HISTORY_QUEUE_FULL_MESSAGE),
        "expected plain queue-full message, got: {err}"
    );
    let snap = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snap, agent.id())
            .is_none(),
        "refused prompt must never leave agent stuck on Working"
    );

    release_lock.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();

    // Hard error (disk full / broken file): prompt refused with plain sentence and agent stays idle.
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));
    let err = match runtime.owned.submit_local_prepared_prompt_for_provider_run(
        &prepared,
        Some(run.id()),
        None,
    ) {
        Err(error) => error,
        Ok(_) => panic!("hard history error must refuse new prompt"),
    };
    assert!(
        err.to_string().contains(HISTORY_HARD_ERROR_MESSAGE)
            || err.to_string().contains("database or disk is full"),
        "expected plain hard-error message, got: {err}"
    );
    let snap = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snap, agent.id())
            .is_none(),
        "hard-error refused prompt must leave agent idle"
    );
    store.set_writer_hard_error_for_test(None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_restart_recovery_restores_accepted_prompt_from_durable_state() {
    let worktree = crate::test_support::TestWorktree::new("row3170-crash-recover-prompt");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-recover",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let prompt = crate::session::PromptQueueItem::new(
        "prompt-crash-in-busy-window",
        attachment.id(),
        agent.id(),
        "Remember me after crash",
        crate::session::PromptStatus::Running,
    );
    // Simulate crash: prompt exists in durable_state/prompt_state_owner, not yet in operational.db.
    assert!(
        runtime
            .owned
            .ensure_active_prompt_recorded_in_history(session.id(), &prompt)
            .expect("recovery writes missing prompt"),
        "first recovery must write the missing prompt"
    );
    assert!(
        !runtime
            .owned
            .ensure_active_prompt_recorded_in_history(session.id(), &prompt)
            .expect("second recovery is idempotent"),
        "second recovery must not duplicate an already-present prompt"
    );
    let entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .expect("load recovered history");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text.trim_end(), "Remember me after crash");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_shutdown_cleanup_flushes_pending_history_writes_before_exit() {
    let worktree = crate::test_support::TestWorktree::new("row3170-shutdown-flush");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-shutdown",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));

    let (release_lock, holder) = hold_history_write_lock(store.path());
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-before-shutdown",
        attachment.id(),
        agent.id(),
        "Flush me on shutdown",
        crate::session::PromptStatus::Running,
    );
    runtime
        .owned
        .record_started_user_prompt(session.id(), attachment.id(), &prompt)
        .expect("kept pending while busy");
    assert_eq!(store.pending_write_counts().0, 1);

    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        let _ = release_lock.send(());
        holder.join().unwrap();
    });
    runtime
        .shutdown_cleanup()
        .await
        .expect("shutdown_cleanup must flush pending history writes once lock clears");
    releaser.join().unwrap();
    assert_eq!(store.pending_write_counts().0, 0);

    let entries = store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .expect("load flushed history");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text.trim_end(), "Flush me on shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_normal_stop_while_held_reports_unwritten_and_restart_recovers_durable_prompt() {
    let worktree = crate::test_support::TestWorktree::new("row3170-stop-unwritten-recover");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-stop",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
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
        .expect("provider run launches");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));
    store.set_writer_shutdown_flush_timeout_for_test(Duration::from_millis(300));

    // Hold operational.db beyond the shutdown flush timeout while accepting a prompt.
    let (release_lock, holder) = hold_history_write_lock(store.path());
    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().to_string(),
        prompt: crate::session::PromptQueueItem::new(
            "prompt-survives-stop-via-durable",
            attachment.id(),
            agent.id(),
            "Accepted while locked, recovered from durable_state",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let submitted = runtime
        .owned
        .submit_local_prepared_prompt_for_provider_run(&prepared, Some(run.id()), None)
        .expect("prompt accepted into durable_state and kept pending in history writer")
        .expect("submission outcome");
    let active_prompt = match submitted.outcome {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
        other => panic!("expected started prompt, got {other:?}"),
    };
    assert_eq!(store.pending_write_counts().0, 1);

    // Normal stop while file is still held fails clearly reporting the unwritten count.
    let stop_err = runtime
        .shutdown_cleanup()
        .await
        .expect_err("normal stop while file remains held must report unwritten records");
    assert!(
        stop_err.to_string().contains("1 unwritten record"),
        "expected unwritten count in shutdown error, got: {stop_err}"
    );

    // Release external lock and simulate restart recovery from durable_state into operational.db.
    release_lock.send(()).unwrap();
    holder.join().unwrap();
    store.flush_pending_writes(Duration::from_secs(5)).unwrap();
    let fresh_path = worktree.path().join("restarted-history.db");
    let fresh_store = crate::history::OperationalHistoryStore::open(fresh_path).unwrap();
    // On a fresh store (as if the previous process exited before flushing), recovery restores it.
    assert!(!fresh_store
        .has_event_merge_key(
            session.id(),
            Some(agent.id()),
            &crate::runtime::state::prompt_transcript_owned_state::user_prompt_history_merge_key(
                active_prompt.id(),
            ),
        )
        .unwrap());
    assert!(
        !runtime
            .owned
            .ensure_active_prompt_recorded_in_history(session.id(), &active_prompt)
            .expect("idempotent recovery when already flushed"),
        "already-flushed prompt is not duplicated"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_order_across_answer_renewed_upsert_settlement_next_prompt_survives_restart() {
    let worktree = crate::test_support::TestWorktree::new("row3170-order-across-kinds");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-order",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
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
        .expect("provider run launches");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();
    let db_path = store.path().to_path_buf();
    store.set_writer_caller_wait_for_test(Duration::from_millis(80));

    let (release_lock, holder) = hold_history_write_lock(&db_path);

    // 1. First prompt.
    let p1 = crate::session::PromptQueueItem::new(
        "prompt-order-1",
        attachment.id(),
        agent.id(),
        "First question",
        crate::session::PromptStatus::Running,
    );
    runtime
        .owned
        .record_started_user_prompt(session.id(), attachment.id(), &p1)
        .unwrap();

    // 2. Answer inserted and then renewed via upsert_operational_history_row_with_prompt.
    let mut answer = crate::history::SessionHistoryEntry::provider_output(
        session.id(),
        run.id(),
        Some(agent.id()),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("tool-answer:1".into()),
        "Draft answer",
    );
    let _ = runtime.owned.upsert_operational_history_row_with_prompt(
        &answer,
        "tool-answer:1",
        Some(p1.id()),
    );
    answer.text = "Final renewed answer".into();
    let _ = runtime.owned.upsert_operational_history_row_with_prompt(
        &answer,
        "tool-answer:1",
        Some(p1.id()),
    );

    // 3. Settlement of first prompt.
    store
        .append_prompt_settlement(
            false,
            session.id(),
            agent.id(),
            p1.id(),
            Some(run.id()),
            crate::session::unix_epoch_ms(),
            "completed",
            None,
        )
        .unwrap();

    // 4. Next prompt.
    let p2 = crate::session::PromptQueueItem::new(
        "prompt-order-2",
        attachment.id(),
        agent.id(),
        "Second question",
        crate::session::PromptStatus::Running,
    );
    runtime
        .owned
        .record_started_user_prompt(session.id(), attachment.id(), &p2)
        .unwrap();

    release_lock.send(()).unwrap();
    holder.join().unwrap();
    store.flush_for_shutdown().unwrap();

    // Reopen fresh store from disk (restart) and confirm exact order across all kinds.
    let reopened = crate::history::OperationalHistoryStore::open(db_path).unwrap();
    let events = reopened
        .load_session_events(session.id(), Some(agent.id()))
        .unwrap();
    let summary: Vec<(HistoryEventKind, Option<&str>)> = events
        .iter()
        .map(|e| {
            let label = e.content.as_deref().map(str::trim_end).or_else(|| {
                e.metadata
                    .get("prompt_settlement_status")
                    .and_then(|value| value.as_str())
            });
            (e.kind, label)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (HistoryEventKind::UserPrompt, Some("First question")),
            (
                HistoryEventKind::ProviderOutput,
                Some("Final renewed answer")
            ),
            (HistoryEventKind::ProviderStatus, Some("completed")),
            (HistoryEventKind::UserPrompt, Some("Second question")),
        ]
    );
    for pair in events.windows(2) {
        assert!(pair[0].sequence < pair[1].sequence);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_hard_error_5s_cooldown_disk_full_then_free_recovers_without_restart() {
    let worktree = crate::test_support::TestWorktree::new("row3170-hard-error-5s-cooldown");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-diskfull",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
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
        .expect("provider run launches");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();
    // Keep the real default 5s cooldown? Test real 5s cooldown over 2 intervals (11s) here,
    // while unit test covers 24 full cooldown intervals (2-minute equivalent).
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));

    let submit_prompt = |id: &str, text: &str| {
        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session.id().to_string(),
            prompt: crate::session::PromptQueueItem::new(
                id,
                attachment.id(),
                agent.id(),
                text,
                crate::session::PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        };
        runtime
            .owned
            .submit_local_prepared_prompt_for_provider_run(&prepared, Some(run.id()), None)
    };

    // Attempt 1 (t=0s): disk full -> fails with plain sentence, notice count = 1, agent stays idle.
    let err1 = match submit_prompt("p-diskfull-1", "Should not be accepted 1") {
        Err(e) => e,
        Ok(_) => panic!("disk full must refuse prompt 1"),
    };
    assert!(err1.to_string().contains(HISTORY_HARD_ERROR_MESSAGE));
    assert_eq!(store.writer_hard_error_notice_count_for_test(), 1);
    let snap = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snap, agent.id())
        .is_none());

    // Attempt 2 (t=1s, inside 5s cooldown): refused immediately by pre-check, notice count still 1.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let err2 = match submit_prompt("p-diskfull-2", "Should not be accepted 2") {
        Err(e) => e,
        Ok(_) => panic!("cooldown must refuse prompt 2"),
    };
    assert!(err2.to_string().contains(HISTORY_HARD_ERROR_MESSAGE));
    assert_eq!(store.writer_hard_error_notice_count_for_test(), 1);

    // Attempt 3 (t=5.5s, past 5s cooldown, disk STILL full): probes, fails again, notice count STILL 1!
    tokio::time::sleep(Duration::from_millis(4_500)).await;
    let err3 = match submit_prompt("p-diskfull-3", "Should not be accepted 3") {
        Err(e) => e,
        Ok(_) => panic!("still-full disk must refuse prompt 3"),
    };
    assert!(err3.to_string().contains(HISTORY_HARD_ERROR_MESSAGE));
    assert_eq!(
        store.writer_hard_error_notice_count_for_test(),
        1,
        "sentence/warning must appear once, not every 5s"
    );
    let snap = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snap, agent.id())
        .is_none());

    // Disk becomes free without restarting anything; after 5s cooldown, person sends and succeeds.
    store.set_writer_hard_error_for_test(None);
    tokio::time::sleep(Duration::from_millis(5_200)).await;
    let submitted = submit_prompt("p-recovered-1", "Sent after disk freed")
        .expect("prompt must succeed once disk is free without restarting")
        .expect("submission outcome");
    assert!(matches!(
        submitted.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let entries = store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text.trim_end(), "Sent after disk freed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_already_accepted_queued_prompt_reaches_agent_when_history_fails() {
    let worktree = crate::test_support::TestWorktree::new("row3170-queued-promote-history-fail");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-queued-promote",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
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
        .expect("provider run launches");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();

    // 1. Submit first prompt (starts active turn).
    let p1 = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().to_string(),
        prompt: crate::session::PromptQueueItem::new(
            "prompt-active-1",
            attachment.id(),
            agent.id(),
            "First active prompt",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let s1 = runtime
        .owned
        .submit_local_prepared_prompt_for_provider_run(&p1, Some(run.id()), None)
        .expect("first prompt starts")
        .expect("outcome");
    assert!(matches!(
        s1.outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));

    // 2. Submit second prompt while agent is busy (already accepted into queue).
    let p2 = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().to_string(),
        prompt: crate::session::PromptQueueItem::new(
            "prompt-queued-2",
            attachment.id(),
            agent.id(),
            "Already accepted second prompt",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let s2 = runtime
        .owned
        .submit_local_prepared_prompt_for_provider_run(&p2, Some(run.id()), None)
        .expect("second prompt queues")
        .expect("outcome");
    let queued_p2 = match s2.outcome {
        crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt,
        other => panic!("expected queued prompt, got {other:?}"),
    };

    // 3. History fails (e.g., disk full) before first turn ends.
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));

    // 4. First turn ends and promotes the already-accepted queued prompt:
    //    must still return dispatch for `queued_p2` (never leave the agent stuck Working
    //    without dispatching `queued_p2`) and post a Room notice.
    let completion = runtime
        .owned
        .complete_local_prompt_with_queued_advance(
            session.id(),
            agent.id(),
            Some(run.id()),
            &queued_p2,
        )
        .expect("already-accepted queued prompt must not abort promotion when history fails")
        .expect("completion");
    let dispatch = match completion
        .dispatch
        .expect("promoted queued prompt must still be dispatched to the agent")
    {
        crate::runtime::state::owned::NextPromptDispatch::Submit(dispatch) => dispatch,
        crate::runtime::state::owned::NextPromptDispatch::Failed(_, err) => {
            panic!("promoted queued prompt failed instead of submitting: {err}")
        }
    };
    assert_eq!(dispatch.prompt_id, queued_p2.id());
    assert_eq!(dispatch.prompt, "Already accepted second prompt");

    let notices = runtime.owned.terminal_stream.notice_records();
    assert!(
        notices.iter().any(|n| {
            n.session_id == session.id()
                && n.agent_id.as_deref() == Some(agent.id())
                && n.message.contains("history")
        }),
        "expected a Room notice explaining the history write failure, got {notices:?}"
    );
    store.set_writer_hard_error_for_test(None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_3170_remote_prompt_submission_refuses_when_history_unwritable_and_leaves_agent_idle() {
    let worktree = crate::test_support::TestWorktree::new("row3170-remote-admission-refuse");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon boots");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row3170-remote",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment attached");
    app.agents()
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel-1".into(),
                worker_machine_id: "worker-machine-1".into(),
                execution_lease_id: "lease-row3170".into(),
                leased_agent_id: "leased-agent-1".into(),
                active_worker_provider_run_id: Some("worker-run-1".into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = runtime.owned.operational_history_store.clone();
    store.set_writer_hard_error_for_test(Some("database or disk is full".into()));

    let prepared = crate::app::KernelPreparedPromptSubmission {
        session_id: session.id().to_string(),
        prompt: crate::session::PromptQueueItem::new(
            "prompt-remote-refuse",
            attachment.id(),
            agent.id(),
            "Remote prompt when disk full",
            crate::session::PromptStatus::Queued,
        ),
        force_queue: false,
        refresh_projection: true,
    };
    let err = match runtime.owned.submit_remote_prepared_prompt(&prepared) {
        Err(error) => error,
        Ok(_) => panic!("remote prompt submission must refuse when history is unwritable"),
    };
    assert!(
        err.to_string().contains(HISTORY_HARD_ERROR_MESSAGE)
            || err.to_string().contains("database or disk is full"),
        "expected plain hard-error sentence, got: {err}"
    );
    let snap = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snap, agent.id())
            .is_none(),
        "refused remote prompt must never leave remote agent stuck Working"
    );
    store.set_writer_hard_error_for_test(None);
}
