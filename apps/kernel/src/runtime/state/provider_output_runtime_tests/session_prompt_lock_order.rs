//! A prompt to any agent holds the sessions while it waits for the prompts. Whoever holds the
//! prompts and then asks for the sessions stops the kernel for good.
use super::inert_pty::{spawn_inert_pty_for_run, InertPtyCleanup};
use super::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(20);

/// Runs `scenario` on its own thread, so that a hang fails instead of standing.
fn within_limit(scenario: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        scenario();
        let _ = done.send(());
    });
    match finished.recv_timeout(LIMIT * 2) {
        Ok(()) => {}
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(thread.join().expect_err("the scenario panicked"))
        }
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("the scenario still stands"),
    }
}

/// Whether `read` gets its lock within `limit`; its thread stays behind if not.
fn answers(limit: Duration, read: impl FnOnce() + Send + 'static) -> bool {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        read();
        let _ = done.send(());
    });
    finished.recv_timeout(limit).is_ok()
}

fn wait_until(what: &str, mut reached: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !reached() {
        assert!(
            Instant::now() < deadline,
            "{what} took longer than {LIMIT:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A skill delivery of another prompt, returned once it holds the sessions and waits for the
/// prompts. It sends whether it was refused, as it is once it reads the prompts.
fn deliver_a_skill(
    runtime: &KernelRuntimeState,
    session: &crate::session::RuntimeSession,
    agent_id: &str,
) -> mpsc::Receiver<bool> {
    let (delivered, delivery) = mpsc::channel();
    let (deliverer, session_id, agent_id) = (
        runtime.clone(),
        session.id().to_string(),
        agent_id.to_string(),
    );
    std::thread::spawn(move || {
        let refused = deliverer
            .owned
            .prompt_state_owner
            .update_skill_authority_durably(
                &deliverer.owned.session_store,
                &deliverer.owned.durable_state_store,
                &session_id,
                &agent_id,
                "another-prompt",
                |_| unreachable!("the other prompt is not active"),
            );
        let _ = delivered.send(refused.is_err());
    });
    wait_until("the delivery", || {
        let (reader, session_id) = (runtime.clone(), session.id().to_string());
        !answers(Duration::from_millis(300), move || {
            let _ = reader.owned.session_store.get_session(&session_id);
        })
    });
    delivery
}

struct RunningAgent {
    _worktree: crate::test_support::TestWorktree,
    app: Arc<Mutex<DaemonApp>>,
    session: crate::session::RuntimeSession,
    agent_id: String,
    attachment_id: String,
    run_id: String,
}

fn running_agent() -> RunningAgent {
    let worktree = crate::test_support::TestWorktree::new("session-prompt-lock-order");
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "lock-order-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "stub",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    if !app.pty().has_process(run.id()) {
        spawn_inert_pty_for_run(&mut app, run.id());
    }
    app.update_provider_run_projection(run.clone());
    RunningAgent {
        _worktree: worktree,
        app: Arc::new(Mutex::new(app)),
        session,
        agent_id: agent.id().to_string(),
        attachment_id: attachment.id().to_string(),
        run_id: run.id().to_string(),
    }
}

#[test]
fn a_stop_and_a_skill_delivery_do_not_wait_for_each_other() {
    within_limit(|| {
        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let agent = running_agent();
        tokio
            .block_on(agent.app.lock())
            .prompt_owner_submit_prepared_prompt(
                agent.session.id(),
                crate::session::PromptQueueItem::new(
                    "stopped-prompt",
                    &agent.attachment_id,
                    &agent.agent_id,
                    "stop this turn",
                    crate::session::PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
        let _cleanup = InertPtyCleanup {
            app: agent.app.clone(),
            provider_run_id: agent.run_id.clone(),
        };
        let runtime = tokio.block_on(owned_runtime_state(&agent.app));
        runtime.owned.note_prompt_started(&agent.run_id);
        let dispatch = runtime
            .owned
            .cancel_local_prompt(agent.session.id(), &agent.agent_id, &agent.attachment_id)
            .unwrap()
            .unwrap()
            .dispatch
            .unwrap();

        // The Stop ends its provider process while it holds the prompts; this keeps it there.
        let process_tracking = runtime.owned.provider_process_tracking.write();
        {
            let _entered = tokio.enter();
            runtime.spawn_prompt_abort(dispatch, runtime.provider_runtime_lanes.clone());
        }
        wait_until("the Stop", || {
            let (runtime, session, agent_id) = (
                runtime.clone(),
                agent.session.clone(),
                agent.agent_id.clone(),
            );
            !answers(Duration::from_millis(300), move || {
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id);
            })
        });

        let delivery = deliver_a_skill(&runtime, &agent.session, &agent.agent_id);
        drop(process_tracking);
        assert_eq!(
            delivery.recv_timeout(LIMIT),
            Ok(true),
            "the delivery and the Stop wait for each other"
        );
        wait_until("the end of the stopped turn", || {
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&agent.session, &agent.agent_id)
                .is_none()
        });
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(agent.session.id())
                .unwrap()
                .active_provider_run_id(),
            None
        );
    });
}

#[test]
fn ending_a_stale_run_leaves_the_prompts_free_while_it_waits_for_the_sessions() {
    within_limit(|| {
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let agent = running_agent();
        let _cleanup = InertPtyCleanup {
            app: agent.app.clone(),
            provider_run_id: agent.run_id.clone(),
        };
        let runtime = tokio.block_on(owned_runtime_state(&agent.app));
        runtime
            .owned
            .provider_store
            .mark_agent_runs_settings_stale(agent.session.id(), &agent.agent_id);

        let sessions = runtime.owned.session_store.write();
        let ending = {
            let (runtime, session, agent_id, run_id) = (
                runtime.clone(),
                agent.session.clone(),
                agent.agent_id.clone(),
                agent.run_id.clone(),
            );
            std::thread::spawn(move || {
                runtime
                    .owned
                    .terminate_stale_idle_local_run(&session, &agent_id, &run_id)
            })
        };
        wait_until("the end of the run", || {
            runtime
                .owned
                .provider_store
                .get_run(&agent.run_id)
                .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Ended)
        });
        std::thread::sleep(Duration::from_millis(200));
        let (reader, session, agent_id) = (
            runtime.clone(),
            agent.session.clone(),
            agent.agent_id.clone(),
        );
        assert!(
            answers(Duration::from_secs(5), move || {
                reader
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id);
            }),
            "the ending run holds the prompts while it waits for the sessions"
        );
        drop(sessions);
        assert_eq!(ending.join().unwrap().unwrap(), Some(agent.run_id.clone()));
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(agent.session.id())
                .unwrap()
                .active_provider_run_id(),
            None
        );
    });
}

#[test]
fn a_workflow_turn_that_starts_and_a_skill_delivery_do_not_wait_for_each_other() {
    within_limit(|| {
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let agent = running_agent();
        let (session_id, agent_id) = (agent.session.id(), agent.agent_id.as_str());
        let mut app = tokio.block_on(agent.app.lock());
        let mut sessions = app.sessions_mut();
        let workflow = sessions
            .create_workflow(session_id, Some("lock-order".to_string()))
            .unwrap();
        let node = sessions
            .add_workflow_node(session_id, workflow.id(), agent_id)
            .unwrap();
        let endpoint = sessions
            .create_workflow_endpoint(
                session_id,
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .unwrap();
        let workflow_run = sessions
            .invoke_workflow_endpoint(
                session_id,
                workflow.id(),
                endpoint.id(),
                Some("one turn".to_string()),
            )
            .unwrap();
        let node_run_id = workflow_run.node_runs()[0].id().to_string();
        sessions
            .prepare_workflow_turn(
                session_id,
                workflow_run.id(),
                &node_run_id,
                format!("workflow-ack:{node_run_id}"),
                "queued workflow turn".to_string(),
                None,
                None,
            )
            .unwrap();
        drop(sessions);
        let submitted = app.prompt_owner_submit_prepared_prompt(
            session_id,
            crate::session::PromptQueueItem::new(
                "queued-workflow-turn",
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
                agent_id,
                "queued workflow turn",
                crate::session::PromptStatus::Queued,
            )
            .with_workflow_context(workflow_run.id(), &node_run_id),
            true,
        );
        let Ok(crate::session::PromptSubmissionOutcome::Queued { prompt: queued }) = submitted
        else {
            panic!("the workflow turn waits in the queue");
        };
        drop(app);
        let _cleanup = InertPtyCleanup {
            app: agent.app.clone(),
            provider_run_id: agent.run_id.clone(),
        };
        let runtime = tokio.block_on(owned_runtime_state(&agent.app));

        let (waiting, deliveries) = mpsc::channel();
        {
            let (runtime, session, agent_id) = (
                runtime.clone(),
                agent.session.clone(),
                agent.agent_id.clone(),
            );
            super::super::prompt_queue_owned_state::AFTER_QUEUED_TURN_TASK_READ.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    let _ = waiting.send(deliver_a_skill(&runtime, &session, &agent_id));
                }));
            });
        }
        let _entered = tokio.enter();
        let started = runtime
            .owned
            .advance_next_queued_prompt_dispatch(session_id, agent_id, &agent.run_id)
            .unwrap()
            .expect("the workflow turn starts");
        assert_eq!(started.prompt_id, queued.id());
        assert_eq!(
            deliveries.recv().unwrap().recv_timeout(LIMIT),
            Ok(true),
            "the delivery and the starting turn wait for each other"
        );
    });
}
