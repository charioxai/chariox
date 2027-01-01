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
