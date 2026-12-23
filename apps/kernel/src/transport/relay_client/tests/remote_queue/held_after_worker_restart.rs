//! A message sent into a running turn on another machine is held while nobody knows whether it
//! arrived. The hold ends with that turn: a message the other machine never got goes out as the
//! next turn, any other stays in the conversation with a note, and what waits behind it goes on.
use super::*;

const HELD: &str = "HELD_MESSAGE_MARKER\n";
const BEHIND: &str = "BEHIND_MESSAGE_MARKER\n";
const NOTE: &str = "The turn ended before the agent confirmed this message. It may not have reached the agent. Send it again if you still need it.";
/// The other machine may answer for 10 s after the turn; the rest is a loaded test machine.
const HOLD_ENDS_WITHIN: Duration = Duration::from_secs(45);

struct HeldMessage {
    first: String,
    id: String,
    worker_run: String,
    leased_agent: String,
}

impl RemoteQueueFixture {
    /// The first turn runs on the worker, `HELD` was sent into it and no answer came back, and
    /// `BEHIND` waits. `worker_began` is a worker that had started to hand `HELD` to the agent.
    async fn hold_a_message(&self, worker_began: bool) -> HeldMessage {
        let PromptSubmissionOutcome::Started { prompt: first } = self
            .submit(&self.attachment_id, "FIRST_REMOTE_TURN\n")
            .await
        else {
            panic!("first remote prompt should start");
        };
        self.wait_for_delivered_prompt("FIRST_REMOTE_TURN\n").await;
        let mut waiting = Vec::new();
        for text in [HELD, BEHIND] {
            let PromptSubmissionOutcome::Queued { prompt } =
                self.submit(&self.attachment_id, text).await
            else {
                panic!("`{text}` should wait");
            };
            waiting.push(prompt.id().to_string());
        }
        let app = self.app_home.lock().await;
        let binding = app
            .agents()
            .get_agent(&self.agent_id)
            .unwrap()
            .remote_execution()
            .cloned()
            .expect("the agent runs on the worker");
        let worker_run = binding.active_worker_provider_run_id.clone().unwrap();
        let session = app.sessions().get_session(&self.session_id).unwrap();
        let queued = app
            .prompt_state_owner()
            .state_parts(&session, &self.agent_id)
            .1;
        drop(app);
        // What `SteerQueuedPrompt` leaves when its answer never comes; clones share it.
        let reservation = queued[0].reserve_remote_steer().expect("a free message");
        assert!(queued[0].mark_remote_steer_outcome_uncertain(
            reservation,
            first.id().to_string(),
            Some(worker_run.clone()),
            binding.worker_kernel_id,
            binding.worker_machine_id,
            binding.execution_lease_id,
            binding.leased_agent_id.clone(),
        ));
        assert!(queued[0].release_remote_steer(reservation));
        let held = HeldMessage {
            first: first.id().to_string(),
            id: waiting.remove(0),
            worker_run,
            leased_agent: binding.leased_agent_id,
        };
        if worker_began {
            let mut worker = self.app_worker.lock().await;
            assert!(RemoteLeaseRuntime::new(&mut worker)
                .reserve_leased_prompt_steer(
                    &held.leased_agent,
                    &held.id,
                    &held.first,
                    &held.worker_run,
                )
                .expect("the worker takes the message into its running turn"));
        }
        held
    }

    fn ask_for_the_receipt(&self, held: &HeldMessage) {
        self.router
            .runtime_state()
            .spawn_remote_queued_steer_receipt_reconciliation(
                self.session_id.clone(),
                self.agent_id.clone(),
                held.id.clone(),
            );
    }

    /// The worker's relay connection ends and does not come back.
    async fn lose_the_worker(&mut self) {
        let _ = self.shutdown_worker.send(true);
        (&mut self.connector_worker)
            .await
            .expect("worker connector should stop");
        self.connector_worker = tokio::spawn(async {});
    }

    /// What the agent's program on the worker was given, one entry for each write. After a restart
    /// a turn also carries the earlier conversation as background; that is no delivery.
    async fn worker_requests(&self) -> Vec<String> {
        self.app_worker
            .lock()
            .await
            .terminal()
            .input_records()
            .iter()
            .map(|record| {
                let text = String::from_utf8_lossy(&record.bytes).into_owned();
                match text.rsplit_once("</chariox_context_handoff>") {
                    Some((_, request)) => request.to_string(),
                    None => text,
                }
            })
            .collect()
    }

    async fn worker_deliveries_of(&self, text: &str) -> usize {
        self.worker_requests()
            .await
            .iter()
            .filter(|request| request.contains(text.trim()))
            .count()
    }

    async fn wait_until_the_turn_is_over(&self) {
        for _ in 0..200 {
            if self.home_active_prompt().await.is_none() {
                return;
            }
            sleep(Duration::from_millis(25)).await;
        }
        panic!("the turn goes on: {:?}", self.home_active_prompt().await);
    }

    async fn wait_until_the_task_ended(&self, prompt: &str, what: &str) {
        let store = self.app_home.lock().await.durable_state_store();
        let limit = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let task = store
                .agent_turn_task(&self.session_id, &self.agent_id, prompt)
                .expect("the task should load")
                .expect("every message has a task");
            if task.state != crate::durable_state::agent_lifecycle::ExecutionState::Working {
                return;
            }
            assert!(
                tokio::time::Instant::now() < limit,
                "the task of {what} is still open: {task:?}"
            );
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_until_not_queued(&self, text: &str) {
        let limit = tokio::time::Instant::now() + HOLD_ENDS_WITHIN;
        while self.queued_prompt_texts().await.contains(&text.to_string()) {
            assert!(
                tokio::time::Instant::now() < limit,
                "`{}` is held for ever; waiting: {:?}, running: {:?}",
                text.trim(),
                self.queued_prompt_texts().await,
                self.home_active_prompt()
                    .await
                    .map(|p| p.prompt().to_string())
            );
            sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_until_the_worker_ran(&self, text: &str) {
        let limit = tokio::time::Instant::now() + HOLD_ENDS_WITHIN;
        while self.worker_deliveries_of(text).await == 0 {
            assert!(
                tokio::time::Instant::now() < limit,
                "`{}` never reached the agent; waiting: {:?}, running: {:?}",
                text.trim(),
                self.queued_prompt_texts().await,
                self.home_active_prompt()
                    .await
                    .map(|p| p.prompt().to_string())
            );
            sleep(Duration::from_millis(50)).await;
        }
    }

    /// The prompts and notes of the agent's conversation that hold `text`.
    async fn conversation_entries_with(&self, text: &str) -> usize {
        let events = self
            .app_home
            .lock()
            .await
            .operational_history_store()
            .load_session_events(&self.session_id, Some(&self.agent_id))
            .expect("the conversation should load");
        let shown: Vec<_> = events
            .iter()
            .filter(|event| {
                // The notice that a prompt was queued names its id, which holds the text here.
                matches!(
                    event.kind,
                    crate::history::HistoryEventKind::UserPrompt
                        | crate::history::HistoryEventKind::Notice
                ) && event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.trim() == text.trim())
            })
            .collect();
        if shown.len() > 1 {
            eprintln!("`{}` stands here: {shown:#?}", text.trim());
        }
        shown.len()
    }

    async fn finish(self) {
        self.app_worker
            .lock()
            .await
            .teardown_provider_processes(Some("managed-dev-stub"), true)
            .expect("clean the fixture's provider processes");
        self.shutdown().await;
    }
}

fn held_test<F: std::future::Future<Output = ()> + Send + 'static>(
    name: &'static str,
    test: impl FnOnce(RemoteQueueFixture) -> F + Send + 'static,
) {
    run_async_with_large_test_stack(name, move || async move {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        test(RemoteQueueFixture::start(name).await).await;
    });
}

/// The other machine restarted and has no receipt: the message never reached the agent there.
#[test]
fn a_held_message_the_restarted_worker_never_got_goes_out_once() {
    crate::test_support::isolated_env_test!();
    held_test("held-not-received", |mut fixture| async move {
        let held = fixture.hold_a_message(false).await;
        let recovery = fixture.restart_worker().await;
        {
            let mut worker = fixture.app_worker.lock().await;
            let mut worker = RemoteLeaseRuntime::new(&mut worker);
            assert!(
                worker
                    .reconcile_leased_prompt_steer_receipt(
                        &held.leased_agent,
                        &held.id,
                        &held.first,
                        &held.worker_run,
                        "another-lease",
                    )
                    .is_err(),
                "a caller without the lease of the lost agent learns nothing"
            );
            assert!(
                worker
                    .reserve_leased_prompt_steer(
                        &held.leased_agent,
                        &held.id,
                        &held.first,
                        &held.worker_run,
                    )
                    .is_err(),
                "a late copy of the request finds no agent, so the answer stays true"
            );
        }
        fixture.ask_for_the_receipt(&held);
        fixture.wait_until_the_worker_ran(HELD).await;
        // Long enough for a second copy to show.
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(fixture.worker_deliveries_of(HELD).await, 1);
        assert_eq!(
            fixture.worker_deliveries_of(BEHIND).await,
            0,
            "{:#?}",
            fixture.worker_requests().await
        );
        assert_eq!(
            fixture.queued_prompt_texts().await,
            vec![BEHIND.to_string()],
            "the order of the waiting messages stays"
        );
        assert_eq!(
            fixture.conversation_entries_with(NOTE).await,
            0,
            "a message that is delivered carries no doubt"
        );
        drop(recovery);
        fixture.finish().await;
    });
}

/// The other machine restarted while it handed the message to the agent: nobody knows.
#[test]
fn a_held_message_lost_inside_its_delivery_is_told_and_not_sent_again() {
    crate::test_support::isolated_env_test!();
    held_test("held-interrupted", |mut fixture| async move {
        let held = fixture.hold_a_message(true).await;
        let recovery = fixture.restart_worker().await;
        fixture.ask_for_the_receipt(&held);
        fixture.wait_until_the_worker_ran(BEHIND).await;
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(
            fixture.worker_deliveries_of(HELD).await,
            0,
            "a message the agent may have is not sent again by itself: {:#?}",
            fixture.worker_requests().await
        );
        assert_eq!(fixture.worker_deliveries_of(BEHIND).await, 1);
        assert!(fixture.queued_prompt_texts().await.is_empty());
        assert_eq!(fixture.conversation_entries_with(HELD).await, 1);
        assert_eq!(fixture.conversation_entries_with(NOTE).await, 1);
        drop(recovery);
        fixture.finish().await;
    });
}

/// The other machine never comes back: the turn is over, so the hold is too.
#[test]
fn a_held_message_ends_with_its_turn_when_the_worker_never_answers() {
    crate::test_support::isolated_env_test!();
    held_test("held-no-answer", |mut fixture| async move {
        let held = fixture.hold_a_message(false).await;
        fixture.lose_the_worker().await;
        fixture.ask_for_the_receipt(&held);
        sleep(Duration::from_secs(2)).await;
        assert_eq!(
            fixture.queued_prompt_texts().await,
            vec![HELD.to_string(), BEHIND.to_string()],
            "the message is held while its turn runs"
        );
        fixture
            .project_first_completion(&held.first, held.worker_run.clone())
            .await;
        fixture.wait_until_not_queued(HELD).await;
        fixture.wait_until_not_queued(BEHIND).await;
        assert_eq!(
            fixture
                .home_active_prompt()
                .await
                .map(|prompt| prompt.prompt().to_string()),
            Some(BEHIND.to_string()),
            "what waited behind it goes on"
        );
        assert_eq!(fixture.conversation_entries_with(NOTE).await, 1);
        assert_eq!(fixture.conversation_entries_with(HELD).await, 1);
        fixture.finish().await;
    });
}

/// The worker says after the end of the turn that the agent has the message: what waits behind it
/// starts, since the end of the turn found the queue held and nothing else starts it.
#[test]
fn what_waits_behind_a_message_confirmed_after_its_turn_starts() {
    crate::test_support::isolated_env_test!();
    held_test("held-confirmed-late", |fixture| async move {
        let held = fixture.hold_a_message(true).await;
        RemoteLeaseRuntime::new(&mut *fixture.app_worker.lock().await)
            .mark_leased_prompt_steer_accepted(
                &held.leased_agent,
                &held.id,
                &held.first,
                &held.worker_run,
            )
            .expect("the agent's program took the message");
        let run = fixture.complete_worker_turn().await;
        fixture.project_first_completion(&held.first, run).await;
        for _ in 0..200 {
            if fixture.home_active_prompt().await.is_none() {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        assert!(fixture.home_active_prompt().await.is_none());
        fixture.ask_for_the_receipt(&held);
        fixture.wait_until_the_worker_ran(BEHIND).await;
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(
            fixture.worker_deliveries_of(HELD).await,
            0,
            "not sent again"
        );
        assert_eq!(fixture.worker_deliveries_of(BEHIND).await, 1);
        assert!(fixture.queued_prompt_texts().await.is_empty());
        assert_eq!(fixture.conversation_entries_with(HELD).await, 1);
        assert_eq!(fixture.conversation_entries_with(NOTE).await, 0);
        fixture.finish().await;
    });
}

/// Stop on an agent that runs nothing: the messages that wait stay, and the answer says that
/// there was nothing to stop.
#[test]
fn stop_on_an_idle_agent_loses_no_waiting_message() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("held-stop", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        // Every message then has a task, as on a released machine.
        unsafe { std::env::set_var("CHARIOX_ROOM_AGENT_TOOLS", "1") };
        let mut fixture = RemoteQueueFixture::start("held-stop").await;
        let held = fixture.hold_a_message(false).await;
        fixture.lose_the_worker().await;
        fixture
            .project_first_completion(&held.first, held.worker_run.clone())
            .await;
        for _ in 0..200 {
            if fixture.home_active_prompt().await.is_none() {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        assert!(fixture.home_active_prompt().await.is_none());
        let request =
            LocalDaemonRequest::CancelActivePrompt(crate::local::CancelActivePromptRequest {
                session_id: fixture.session_id.clone(),
                attachment_id: fixture.attachment_id.clone(),
                target_agent_id: Some(fixture.agent_id.clone()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            });
        let command = KernelCommand::from_local_request("stop-idle", None, None, &request);
        let answer = fixture.router.dispatch(command, request).await;
        assert_eq!(
            fixture.queued_prompt_texts().await,
            vec![HELD.to_string(), BEHIND.to_string()],
            "Stop takes no waiting message; it answered {answer:?}"
        );
        assert!(
            matches!(answer, Ok(LocalDaemonResponse::NothingToStop { .. })),
            "{answer:?}"
        );
        fixture.finish().await;
        unsafe { std::env::remove_var("CHARIOX_ROOM_AGENT_TOOLS") };
    });
}

/// The hold ended, but the first try to start what waits came too early (the end of the turn was
/// still being written) and nobody tried again: the agent stood idle with a waiting message.
#[test]
fn what_waits_starts_although_nothing_started_it_when_the_hold_ended() {
    crate::test_support::isolated_env_test!();
    held_test("held-nobody-started", |fixture| async move {
        let held = fixture.hold_a_message(true).await;
        let run = fixture.complete_worker_turn().await;
        fixture.project_first_completion(&held.first, run).await;
        fixture.wait_until_the_turn_is_over().await;
        {
            // The held message left the queue; the shown copy of the queue still names it.
            let app = fixture.app_home.lock().await;
            let session = app.sessions().get_session(&fixture.session_id).unwrap();
            assert!(app
                .prompt_state_owner()
                .remove_queued_prompt(&session, &fixture.agent_id, &held.id)
                .is_some());
        }
        fixture.ask_for_the_receipt(&held);
        fixture.wait_until_the_worker_ran(BEHIND).await;
        sleep(Duration::from_millis(1_500)).await;
        assert_eq!(fixture.worker_deliveries_of(BEHIND).await, 1);
        assert_eq!(fixture.worker_deliveries_of(HELD).await, 0);
        fixture.finish().await;
    });
}

/// The live fault: 48 ms after the turn, its end was still publishing the queue it had read
/// before the hold ended. The start of what waits read that older queue, found the held message
/// in front and gave up without a word.
#[test]
fn what_waits_starts_while_the_ending_still_shows_the_older_queue() {
    crate::test_support::isolated_env_test!();
    held_test("held-older-queue", |fixture| async move {
        let held = fixture.hold_a_message(true).await;
        RemoteLeaseRuntime::new(&mut *fixture.app_worker.lock().await)
            .mark_leased_prompt_steer_accepted(
                &held.leased_agent,
                &held.id,
                &held.first,
                &held.worker_run,
            )
            .expect("the agent's program took the message");
        let run = fixture.complete_worker_turn().await;
        fixture.project_first_completion(&held.first, run).await;
        fixture.wait_until_the_turn_is_over().await;
        let (shown, owner, session) = {
            let app = fixture.app_home.lock().await;
            (
                app.agent_runtime_projection_store(),
                app.prompt_state_owner(),
                app.sessions().get_session(&fixture.session_id).unwrap(),
            )
        };
        let agent = fixture.agent_id.clone();
        let front = owner.state_parts(&session, &agent).1[0].clone();
        assert_eq!(front.id(), held.id);
        let ending = std::thread::spawn(move || {
            let limit = std::time::Instant::now() + HOLD_ENDS_WITHIN;
            let mut left = None;
            // Until shortly after the held message left the queue.
            while left.is_none_or(|left: std::time::Instant| left.elapsed().as_millis() < 300)
                && std::time::Instant::now() < limit
            {
                shown.update_agent_prompt_state(session.id(), &agent, None, Some(front.clone()), 2);
                let queued = owner.state_parts(&session, &agent).1;
                if left.is_none() && queued.iter().all(|prompt| prompt.id() != front.id()) {
                    left = Some(std::time::Instant::now());
                }
            }
        });
        fixture.ask_for_the_receipt(&held);
        fixture.wait_until_the_worker_ran(BEHIND).await;
        sleep(Duration::from_millis(1_500)).await;
        ending.join().expect("the ending's thread");
        assert_eq!(fixture.worker_deliveries_of(BEHIND).await, 1);
        assert_eq!(fixture.worker_deliveries_of(HELD).await, 0);
        assert_eq!(fixture.conversation_entries_with(HELD).await, 1);
        fixture.finish().await;
    });
}

/// A message whose hold ends after its turn has no turn of its own and no turn left to end with:
/// its task ends with the hold. Left open, Stop took it for work, and two minutes later the
/// conversation said "Stopped" about a turn that never was.
#[test]
fn the_task_of_a_message_whose_hold_ends_after_its_turn_ends_too() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("held-task", || async {
        let _relay_test_guard = relay_client_test_guard().await;
        let _test_home = RelayTestHome::new();
        unsafe { std::env::set_var("CHARIOX_ROOM_AGENT_TOOLS", "1") };
        for confirmed in [true, false] {
            // Each round is a new worker with a key of its own, so it needs a name of its own.
            let name = if confirmed {
                "held-task-told"
            } else {
                "held-task-lost"
            };
            let mut fixture = RemoteQueueFixture::start(name).await;
            let held = fixture.hold_a_message(confirmed).await;
            if confirmed {
                RemoteLeaseRuntime::new(&mut *fixture.app_worker.lock().await)
                    .mark_leased_prompt_steer_accepted(
                        &held.leased_agent,
                        &held.id,
                        &held.first,
                        &held.worker_run,
                    )
                    .expect("the agent's program took the message");
            } else {
                fixture.lose_the_worker().await;
            }
            fixture
                .project_first_completion(&held.first, held.worker_run.clone())
                .await;
            fixture.wait_until_the_turn_is_over().await;
            fixture
                .wait_until_the_task_ended(&held.first, "the turn")
                .await;
            fixture.ask_for_the_receipt(&held);
            fixture.wait_until_not_queued(HELD).await;
            fixture
                .wait_until_the_task_ended(&held.id, "the message")
                .await;
            fixture.finish().await;
        }
        unsafe { std::env::remove_var("CHARIOX_ROOM_AGENT_TOOLS") };
    });
}
