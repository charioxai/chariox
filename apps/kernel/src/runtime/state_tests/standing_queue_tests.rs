// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A queued message whose start is lost: whoever held the queue when its sender looked must look
//! again when it lets go. And no message starts twice, or after its Stop.
use super::agent_trigger_runtime_state::tests::durable_state_config;
use super::leased_worker_route_tests::leased_home;
use super::local_prompt_dispatch_runtime::tests::runtime_with_active_prompt_and_config;
use super::*;
use crate::app::RemoteLeaseRuntime;
use crate::runtime::prompt_state::TurnTake;
use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome};

struct Standing {
    _worktree: crate::test_support::TestWorktree,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    run_id: String,
}

impl Standing {
    /// A local agent with a running provider and no turn.
    async fn ready_agent(tag: &str) -> Self {
        let (_worktree, runtime, session_id, agent_id, attachment_id, _, run_id) =
            runtime_with_active_prompt_and_config(durable_state_config(tag), &[]).await;
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&session, &agent_id)
            .expect("the fixture's turn ends");
        runtime
            .owned
            .mirror_prompt_owner_agent_state(&session_id, &agent_id)
            .unwrap();
        Self {
            _worktree,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            run_id,
        }
    }

    fn queue(&self, text: &str) {
        queue_silently(
            &self.runtime,
            &self.session_id,
            &self.agent_id,
            &self.attachment_id,
            text,
        );
    }

    fn texts(&self) -> (Option<String>, Vec<String>) {
        texts(&self.runtime, &self.session_id, &self.agent_id)
    }

    fn session(&self) -> crate::session::RuntimeSession {
        self.runtime
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap()
    }

    /// Submits as a person does: the message waits only if something holds the agent.
    fn submit(&self, text: &str) -> PromptSubmissionOutcome {
        let prompt = PromptQueueItem::new(
            self.runtime.owned.session_store.reserve_prompt_id(),
            &self.attachment_id,
            &self.agent_id,
            text,
            PromptStatus::Queued,
        );
        self.runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt(&self.session(), prompt, false)
            .unwrap()
    }
}

fn queue_silently(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    source: &str,
    text: &str,
) {
    let session = runtime.owned.session_store.get_session(session_id).unwrap();
    let id = runtime.owned.session_store.reserve_prompt_id();
    let prompt = PromptQueueItem::new(id, source, agent_id, text, PromptStatus::Queued);
    let queued = runtime
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, prompt, true)
        .unwrap();
    assert!(matches!(
        queued,
        crate::session::PromptSubmissionOutcome::Queued { .. }
    ));
    runtime
        .owned
        .mirror_prompt_owner_agent_state(session_id, agent_id)
        .unwrap();
}

fn texts(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> (Option<String>, Vec<String>) {
    let session = runtime.owned.session_store.get_session(session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, agent_id);
    (
        active.map(|prompt| prompt.prompt().to_string()),
        queued
            .iter()
            .map(|prompt| prompt.prompt().to_string())
            .collect(),
    )
}

async fn until_queue_is(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    expected: &[&str],
) {
    let reached = tokio::time::timeout(Duration::from_secs(20), async {
        while texts(runtime, session_id, agent_id).1 != expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        reached.is_ok(),
        "queue {expected:?} is not reached: {:?}",
        texts(runtime, session_id, agent_id)
    );
}

/// Runs `meanwhile` while an ending of `prompt_id` (`None`: of the turn active now) waits for
/// another write of prompt states, or has already found that there is nothing to end. The ending
/// must take no turn.
async fn while_an_ending_waits<R>(
    agent: &Standing,
    prompt_id: Option<String>,
    meanwhile: impl FnOnce() -> R,
) -> R {
    let owner = &agent.runtime.owned.prompt_state_owner;
    let (write_began, began) = std::sync::mpsc::channel();
    let (end_write, write_ends) = std::sync::mpsc::channel::<()>();
    let write = std::thread::spawn({
        let owner = owner.clone();
        move || {
            let _writes = owner.lock_prompt_state_writes();
            write_began.send(()).unwrap();
            let _ = write_ends.recv();
        }
    });
    began.recv().unwrap();
    let ending = std::thread::spawn({
        let (owner, session, agent_id) = (owner.clone(), agent.session(), agent.agent_id.clone());
        move || {
            owner
                .begin_turn_removal(
                    &session,
                    &agent_id,
                    prompt_id.as_deref(),
                    TurnTake::Any,
                    |taken| unreachable!("this turn was not meant: {}", taken.prompt()),
                )
                .is_none()
        }
    });
    // It is over at once, or it stands before the write for as long as that lasts.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while !ending.is_finished() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let done = meanwhile();
    end_write.send(()).unwrap();
    write.join().unwrap();
    assert!(ending.join().unwrap(), "there was no such turn to end");
    done
}

/// An ending that finds no turn looks into no queue, so no message may wait for it.
#[tokio::test]
async fn a_message_queued_while_a_turn_already_gone_is_ended_starts() {
    let agent = Standing::ready_agent("lost-signal-gone-turn").await;
    let outcome = while_an_ending_waits(&agent, None, || agent.submit("next")).await;
    assert!(
        matches!(outcome, PromptSubmissionOutcome::Started { .. }),
        "no turn is there to wait for: {outcome:?}"
    );
    assert_eq!(agent.texts(), (Some("next".to_string()), Vec::new()));
}

/// The turn an ending means is over by itself before the ending gets to it.
#[tokio::test]
async fn a_message_after_a_turn_that_ended_before_its_ending_starts_and_stays() {
    let agent = Standing::ready_agent("lost-signal-other-turn").await;
    let PromptSubmissionOutcome::Started { prompt } = agent.submit("first") else {
        panic!("a ready agent starts its message");
    };
    let outcome = while_an_ending_waits(&agent, Some(prompt.id().to_owned()), || {
        agent
            .runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&agent.session(), &agent.agent_id)
            .expect("the first turn ends by itself");
        agent.submit("next")
    })
    .await;
    assert!(
        matches!(outcome, PromptSubmissionOutcome::Started { .. }),
        "the first turn is over: {outcome:?}"
    );
    assert_eq!(agent.texts(), (Some("next".to_string()), Vec::new()));
}

/// An ending without a prompt id settles which turn it means before waiting, so a newer turn that
/// starts meanwhile is left alone.
#[tokio::test]
async fn a_turn_that_started_while_an_untargeted_ending_waited_is_left_alone() {
    let agent = Standing::ready_agent("lost-signal-untargeted-newer").await;
    let PromptSubmissionOutcome::Started { .. } = agent.submit("first") else {
        panic!("a ready agent starts its message");
    };
    let outcome = while_an_ending_waits(&agent, None, || {
        agent
            .runtime
            .owned
            .prompt_state_owner
            .complete_active_prompt_only(&agent.session(), &agent.agent_id)
            .expect("the first turn ends by itself");
        agent.submit("next")
    })
    .await;
    assert!(
        matches!(outcome, PromptSubmissionOutcome::Started { .. }),
        "the first turn is over: {outcome:?}"
    );
    assert_eq!(agent.texts(), (Some("next".to_string()), Vec::new()));
}

/// The machine that runs a leased agent: its turn is over, the home's next messages stand.
struct StandingWorker {
    runtime: KernelRuntimeState,
    leased_agent_id: String,
    session_id: String,
    agent_id: String,
    run_id: String,
}

impl StandingWorker {
    fn with_messages(messages: &[&str]) -> Self {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease(
                "home-kernel",
                "home-session",
                "home-agent",
                false,
                crate::session::DEFAULT_LOCAL_USER_ID,
            )
            .unwrap();
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("first-model".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let mut offer = |home_prompt_id: &str| {
            RemoteLeaseRuntime::new(&mut app)
                .begin_leased_prompt_receipt(&leased.id, home_prompt_id)
                .unwrap();
            RemoteLeaseRuntime::new(&mut app)
                .submit_leased_prompt_with_workflow_context(
                    &leased.id,
                    home_prompt_id,
                    Vec::new(),
                    None,
                    Some(crate::transport::relay_peer::RemoteGitTurnContext {
                        home_session_id: lease.home_session_id.clone(),
                        home_agent_id: lease.home_agent_id.clone(),
                        home_prompt_id: home_prompt_id.to_string(),
                        home_turn_id: format!("turn-of-{home_prompt_id}"),
                        source_attachment_id: None,
                        workspace_live_sync_mode: None,
                        prompt_origin: None,
                        external_provider: None,
                        external_provider_session_id: None,
                        external_provider_turn_id: None,
                        prompt_summary: home_prompt_id.to_string(),
                    }),
                    Vec::new(),
                    crate::extension::RemoteExtensionManifest::default(),
                )
                .expect("the worker takes the message")
        };
        let (run_id, first) = offer("earlier");
        assert!(matches!(first, PromptSubmissionOutcome::Started { .. }));
        for message in messages {
            let (_, outcome) = offer(message);
            assert!(matches!(outcome, PromptSubmissionOutcome::Queued { .. }));
        }
        app.prompt_owner_complete_active_prompt_only(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
        .unwrap();
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            4,
        );
        Self {
            runtime: router.runtime_state(),
            leased_agent_id: leased.id,
            session_id: leased.backing_session_id,
            agent_id: leased.backing_agent_id,
            run_id,
        }
    }

    async fn stop(&self, home_prompt_id: &str) {
        let stopped = self
            .runtime
            .cancel_relay_leased_prompt(&self.leased_agent_id, home_prompt_id, &self.run_id)
            .await
            .expect("the worker stops the message that stands");
        assert_eq!(stopped.prompt.status(), PromptStatus::Cancelled);
        assert!(stopped.started_next.is_none());
    }
}

/// The normal signals may still come after the Stop: they find nothing to start.
#[tokio::test]
async fn a_stopped_message_never_starts_on_the_worker() {
    let worker = StandingWorker::with_messages(&["stopped"]);
    let mut starts = Starts::from_now_on(&worker.runtime);
    worker.stop("stopped").await;
    for _ in 0..5 {
        assert!(!normal_signal(&worker.runtime, &worker.session_id, &worker.agent_id).await);
    }
    assert_eq!(
        texts(&worker.runtime, &worker.session_id, &worker.agent_id),
        (None, Vec::new())
    );
    assert_eq!(starts.of(&worker.agent_id, "stopped"), 0);
}

#[tokio::test]
async fn a_stop_of_the_first_waiting_message_starts_only_the_second() {
    let worker = StandingWorker::with_messages(&["stopped", "next"]);
    let mut starts = Starts::from_now_on(&worker.runtime);
    worker.stop("stopped").await;
    normal_signal(&worker.runtime, &worker.session_id, &worker.agent_id).await;
    until_queue_is(&worker.runtime, &worker.session_id, &worker.agent_id, &[]).await;
    starts.until_started(&worker.agent_id, "next").await;
    assert_eq!(starts.of(&worker.agent_id, "stopped"), 0);
    assert_eq!(starts.of(&worker.agent_id, "next"), 1);
}

/// An agent its owner stopped stays stopped: another agent's urgent message waits in its inbox and
/// is no queued message that stands.
#[tokio::test]
async fn an_urgent_message_to_an_agent_its_owner_stopped_starts_nothing() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    let agent = Standing::ready_agent("standing-queue-owner-stop").await;
    let store = &agent.runtime.owned.durable_state_store;
    let Outcome::Task(stopped) = store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: agent.session_id.clone(),
            agent: agent.agent_id.clone(),
            prompt: "stopped-turn".into(),
            run: Some(agent.run_id.clone()),
            now: 1,
        })
        .unwrap()
    else {
        panic!("a task begins with the turn")
    };
    store
        .agent_lifecycle(Operation::CancelTask {
            task: stopped.task_id.clone(),
            owner: "local".into(),
            revision: stopped.revision,
        })
        .unwrap();
    let mut message = occurrence(
        &agent.session_id,
        &agent.agent_id,
        "peer-agent",
        "urgent-after-stop",
        "message",
        serde_json::json!({"message": "status now"}),
    );
    message.urgent = true;
    store.agent_lifecycle(Operation::Occur(message)).unwrap();
    for _ in 0..14 {
        agent
            .runtime
            .deliver_agent_inbox(&agent.session_id, &agent.agent_id)
            .await
            .unwrap();
        assert!(!normal_signal(&agent.runtime, &agent.session_id, &agent.agent_id).await);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(agent.texts(), (None, Vec::new()));
    // Beside it only the notice of the stop itself.
    let inbox: Vec<_> = store
        .agent_inbox(&agent.session_id, &agent.agent_id, 0)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind != "work_cancelled")
        .collect();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].state, "pending", "it waits for the owner");
}

/// Which messages became their agent's turn, from the durable log.
struct Starts {
    log: tokio::sync::broadcast::Receiver<crate::durable_state::DurableStateEvent>,
    turns: std::collections::BTreeMap<String, String>,
    started: Vec<(String, String)>,
}

impl Starts {
    fn from_now_on(runtime: &KernelRuntimeState) -> Self {
        Self {
            log: runtime.durable_state_store().subscribe_appended_events(),
            turns: Default::default(),
            started: Vec::new(),
        }
    }

    fn of(&mut self, agent_id: &str, text: &str) -> usize {
        loop {
            let event = match self.log.try_recv() {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                Err(error) => panic!("the log is read completely: {error}"),
            };
            if event.kind != crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND {
                continue;
            }
            let agent = event.payload["agent_id"].as_str().unwrap().to_string();
            let active = &event.payload["active_prompt"];
            let Some(turn) = active["id"].as_str() else {
                self.turns.remove(&agent);
                continue;
            };
            if self
                .turns
                .insert(agent.clone(), turn.to_string())
                .as_deref()
                != Some(turn)
            {
                let text = active["prompt"].as_str().unwrap().trim().to_string();
                self.started.push((agent, text));
            }
        }
        self.started
            .iter()
            .filter(|(agent, started)| agent == agent_id && started == text)
            .count()
    }

    /// A queue is empty a moment before the start of its last message is written down.
    async fn until_started(&mut self, agent_id: &str, text: &str) {
        let started = tokio::time::timeout(Duration::from_secs(20), async {
            while self.of(agent_id, text) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(started.is_ok(), "`{text}` never became a turn");
    }
}

/// The signal that starts a queued message normally. Whether it started one.
async fn normal_signal(runtime: &KernelRuntimeState, session_id: &str, agent_id: &str) -> bool {
    let agent = runtime.owned.agent_store.get_agent(agent_id).unwrap();
    if agent.remote_execution().is_some() {
        match runtime
            .spawn_next_queued_remote_prompt(session_id, agent_id)
            .await
        {
            Ok(started) => started.is_some(),
            // The other signal was first: its message runs, and this one says so.
            Err(DaemonError::LocalTransport {
                operation: "activate queued prompt",
                ..
            }) => false,
            Err(error) => panic!("{error}"),
        }
    } else {
        runtime
            .advance_project_queued_prompt_after_settlement(session_id, agent_id)
            .await
            .is_some()
    }
}

const ROUNDS: usize = 8;

/// `text` waits. Two signals come at the same instant and more later: it starts once.
async fn starts_once(runtime: &KernelRuntimeState, session_id: &str, agent_id: &str, text: &str) {
    let mut starts = Starts::from_now_on(runtime);
    let both = Arc::new(tokio::sync::Barrier::new(2));
    let signals = [(); 2].map(|()| {
        let (runtime, both) = (runtime.clone(), Arc::clone(&both));
        let (session_id, agent_id) = (session_id.to_string(), agent_id.to_string());
        tokio::spawn(async move {
            both.wait().await;
            normal_signal(&runtime, &session_id, &agent_id).await
        })
    });
    for signal in signals {
        signal.await.unwrap();
    }
    until_queue_is(runtime, session_id, agent_id, &[]).await;
    starts.until_started(agent_id, text).await;
    for _ in 0..4 {
        assert!(
            !normal_signal(runtime, session_id, agent_id).await,
            "a signal that comes later starts nothing"
        );
    }
    assert_eq!(starts.of(agent_id, text), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_starts_once_when_two_signals_come() {
    for _ in 0..ROUNDS {
        let agent = Standing::ready_agent("late-signal").await;
        agent.queue("next");
        starts_once(&agent.runtime, &agent.session_id, &agent.agent_id, "next").await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_starts_once_on_the_worker_when_two_signals_come() {
    for _ in 0..ROUNDS {
        let worker = StandingWorker::with_messages(&["next"]);
        starts_once(
            &worker.runtime,
            &worker.session_id,
            &worker.agent_id,
            "next",
        )
        .await;
    }
}

/// The home counts twice: the turns it started and the messages that reached the worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_is_sent_once_to_the_worker_when_two_signals_come() {
    for _ in 0..ROUNDS {
        let mut home = leased_home("late-signal-home").await;
        let attachment_id = home
            .state
            .with_app_side_effect(|app| {
                crate::app::KernelSessionService::new(app)
                    .attach(crate::attachment::AttachRequest::new(
                        home.session_id.as_str(),
                        "late-signal-client",
                        crate::attachment::ClientCapabilityLevel::FullTerminal,
                    ))
                    .map(|attachment| attachment.id().to_string())
            })
            .await
            .unwrap();
        queue_silently(
            &home.state,
            &home.session_id,
            &home.agent_id,
            &attachment_id,
            "next",
        );
        starts_once(&home.state, &home.session_id, &home.agent_id, "next").await;
        let mut sent = 0;
        while let Ok((_, request)) =
            tokio::time::timeout(Duration::from_millis(500), home.rig.receive()).await
        {
            sent += usize::from(matches!(
                request,
                RelayPeerRequest::SubmitLeasedPrompt { .. }
            ));
        }
        assert_eq!(sent, 1, "the worker gets the message once");
    }
}
