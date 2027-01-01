//! "Send now" on a queued message: the message leaves the queue only once the
//! provider has it. What the provider did not take stays queued and goes out as
//! the next turn, exactly once.
use super::*;

const QUEUED: &str = "QUEUED_MESSAGE_MARKER";

struct Rig {
    _worktree: TestWorktree,
    app: Arc<Mutex<DaemonApp>>,
    runtime: AgentRuntime,
    lanes: ProviderRunOperationLanes,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    run_id: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    deliveries: usize,
    queued: usize,
}

async fn rig(name: &str) -> Rig {
    let worktree = TestWorktree::new(name);
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-steer-handover",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should succeed");
    app.update_provider_run_projection(run.clone());
    let snapshot = crate::app::KernelSessionReadService::new(&app)
        .session_snapshot(session.id())
        .expect("session snapshot should be available");
    let session_projection = app.session_state_projection_store();
    session_projection.update(snapshot.clone());
    let agent_runtime_projection = app.agent_runtime_projection_store();
    agent_runtime_projection.update_session(&snapshot);
    let prompt_state_owner = app.prompt_state_owner();
    let app = Arc::new(Mutex::new(app));
    let state = owned_runtime_state(&app).await;
    let lanes = state.provider_runtime_lanes_for_test();
    let runtime = AgentRuntime::new(
        state,
        lanes.clone(),
        FocusedAgentProjection::default(),
        session_projection,
        agent_runtime_projection,
        prompt_state_owner,
        crate::session::PromptIdAllocator::default(),
    );
    Rig {
        _worktree: worktree,
        app,
        runtime,
        lanes,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        attachment_id: attachment.id().to_string(),
        run_id: run.id().to_string(),
    }
}

impl Rig {
    fn command(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
    ) -> crate::runtime::command::KernelCommand {
        crate::runtime::command::KernelCommand::from_local_request(id, None, None, request)
    }

    async fn submit(&self, id: &str, prompt: &str) {
        let request = SubmitPromptRequest {
            notify: None,
            session_id: self.session_id.clone(),
            attachment_id: self.attachment_id.clone(),
            target_agent_id: Some(self.agent_id.clone()),
            prompt: prompt.to_string(),
            attachments: Vec::new(),
        };
        let local = LocalDaemonRequest::SubmitPrompt(request.clone());
        self.runtime
            .dispatch_prompt_submit(&self.command(id, &local), request)
            .await
            .expect("prompt should be admitted");
    }

    async fn queued_id(&self) -> String {
        self.app
            .lock()
            .await
            .sessions()
            .get_session(&self.session_id)
            .unwrap()
            .queued_prompts_for_agent(&self.agent_id)
            .and_then(|queued| queued.front())
            .expect("the message should wait in the queue")
            .id()
            .to_string()
    }

    async fn send_now(&self, prompt_id: &str) -> Result<LocalDaemonResponse, DaemonError> {
        let request = SteerQueuedPromptRequest {
            session_id: self.session_id.clone(),
            attachment_id: self.attachment_id.clone(),
            target_agent_id: self.agent_id.clone(),
            prompt_id: prompt_id.to_string(),
        };
        let local = LocalDaemonRequest::SteerQueuedPrompt(request.clone());
        self.runtime
            .dispatch_prompt_steer_queued(&self.command("send-now", &local), request)
            .await
    }

    async fn complete_turn(&self, id: &str) {
        let request = CompletePromptRequest {
            session_id: self.session_id.clone(),
        };
        let local = LocalDaemonRequest::CompletePrompt(request.clone());
        self.runtime
            .dispatch_prompt_complete(&self.command(id, &local), request)
            .await
            .expect("turn should complete");
    }

    async fn status(&self) -> Option<PromptStatus> {
        self.app
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent(&self.session_id, &self.agent_id)
            .unwrap()
            .map(|prompt| prompt.status())
    }

    async fn set_turn(&self, status: PromptStatus) {
        let app = self.app.lock().await;
        let session = app.sessions().get_session(&self.session_id).unwrap();
        app.prompt_state_owner().set_active_prompt_status_for_test(
            &session,
            &self.agent_id,
            status,
        );
    }

    async fn wait_for_running(&self) {
        timeout(Duration::from_secs(10), async {
            while self.status().await != Some(PromptStatus::Running) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the turn should be running");
    }

    async fn seen(&self) -> Seen {
        let mut app = self.app.lock().await;
        Seen {
            deliveries: app
                .terminal()
                .input_records()
                .iter()
                .filter(|record| String::from_utf8_lossy(&record.bytes).contains(QUEUED))
                .count(),
            queued: app
                .prompt_owner_queued_prompt_count_for_agent(&self.session_id, &self.agent_id)
                .unwrap(),
        }
    }

    /// Everything the provider got, in its order.
    async fn inputs(&self) -> String {
        self.app
            .lock()
            .await
            .terminal()
            .input_records()
            .iter()
            .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
            .collect()
    }

    /// Waits for the first delivery, then long enough for a second one to show.
    async fn settled(&self) -> Seen {
        for _ in 0..75 {
            if self.seen().await.deliveries > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.seen().await
    }
}

const ROUNDS: usize = 1;

fn assert_every_round_delivered_once(seen: &[Seen]) {
    let wrong = seen
        .iter()
        .enumerate()
        .filter(|(_, seen)| seen.deliveries != 1 || seen.queued != 0)
        .collect::<Vec<_>>();
    println!("rounds {} wrong {}: {:?}", seen.len(), wrong.len(), wrong);
    assert!(
        wrong.is_empty(),
        "{} of {} rounds lost or doubled the message: {wrong:?}",
        wrong.len(),
        seen.len()
    );
}

#[tokio::test]
async fn send_now_while_the_turn_is_still_dispatching_keeps_the_message_queued() {
    crate::test_support::isolated_env_test!();
    let mut seen = Vec::new();
    for _ in 0..ROUNDS {
        let rig = rig("steer-dispatching").await;
        let lane = rig.lanes.acquire(&rig.run_id).await;
        rig.submit("first", "active prompt").await;
        rig.submit("second", QUEUED).await;
        // A turn that comes out of the queue is in this state until the provider
        // has it (`activate_owned_queued_prompt`). A first turn counts as running
        // from its admission (`submit_prepared_prompt_with_queue_policy`): see
        // `send_now_while_the_first_message_is_on_its_way_stays_behind_it`.
        rig.set_turn(PromptStatus::Dispatching).await;
        let queued = rig.queued_id().await;
        let refused = rig.send_now(&queued).await;
        assert!(refused.is_err(), "a turn that is not running takes nothing");
        assert_eq!(
            rig.seen().await,
            Seen {
                deliveries: 0,
                queued: 1
            }
        );
        rig.set_turn(PromptStatus::Running).await;
        drop(lane);
        rig.complete_turn("complete-first").await;
        seen.push(rig.settled().await);
    }
    assert_every_round_delivered_once(&seen);
}

#[tokio::test]
async fn send_now_while_the_first_message_is_on_its_way_stays_behind_it() {
    crate::test_support::isolated_env_test!();
    let mut seen = Vec::new();
    for _ in 0..ROUNDS {
        let rig = rig("steer-first-on-its-way").await;
        let lane = rig.lanes.acquire(&rig.run_id).await;
        rig.submit("first", "FIRST_MESSAGE_MARKER").await;
        rig.submit("second", QUEUED).await;
        assert_eq!(rig.status().await, Some(PromptStatus::Running));
        let queued = rig.queued_id().await;
        let pressed = press_while_another_write_holds_the_provider(&rig, &queued).await;
        assert_eq!(
            rig.inputs().await.matches("FIRST_MESSAGE_MARKER").count(),
            0,
            "the provider has not got the first message yet"
        );
        drop(lane);
        pressed.await.expect("the first turn takes it");
        let delivered = rig.settled().await;
        let inputs = rig.inputs().await;
        assert_eq!(inputs.matches("FIRST_MESSAGE_MARKER").count(), 1);
        assert!(inputs.find("FIRST_MESSAGE_MARKER") < inputs.find(QUEUED));
        rig.complete_turn("complete-first").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            rig.seen().await,
            delivered,
            "nothing follows the turn's end"
        );
        seen.push(delivered);
    }
    assert_every_round_delivered_once(&seen);
}

/// The turn it was meant for ended by itself: the press is no refusal, the message goes out next.
fn assert_goes_out_next(pressed: Result<LocalDaemonResponse, DaemonError>, queued: &str) {
    let prompt = match pressed {
        Ok(LocalDaemonResponse::QueuedPromptSteered { prompt, .. }) => prompt,
        refused => panic!("the press is accepted: {refused:?}"),
    };
    assert_eq!(prompt.id(), queued);
    assert!(matches!(
        prompt.status(),
        PromptStatus::Queued | PromptStatus::Dispatching | PromptStatus::Running
    ));
}

#[tokio::test]
async fn send_now_whose_turn_ends_before_the_handover_still_delivers_the_message_once() {
    crate::test_support::isolated_env_test!();
    let mut seen = Vec::new();
    for _ in 0..ROUNDS {
        let rig = rig("steer-turn-ended").await;
        rig.submit("first", "active prompt").await;
        rig.wait_for_running().await;
        rig.submit("second", QUEUED).await;
        let queued = rig.queued_id().await;
        // Another write holds the provider while the person presses the button.
        let lane = rig.lanes.acquire(&rig.run_id).await;
        let pressed = press_while_another_write_holds_the_provider(&rig, &queued).await;
        timeout(AT_ONCE, rig.complete_turn("complete-first"))
            .await
            .expect("the turn's end does not wait for the message");
        drop(lane);
        assert_goes_out_next(pressed.await, &queued);
        seen.push(rig.settled().await);
    }
    assert_every_round_delivered_once(&seen);
}

#[tokio::test]
async fn send_now_into_a_running_turn_delivers_the_message_once() {
    crate::test_support::isolated_env_test!();
    let mut seen = Vec::new();
    for _ in 0..ROUNDS {
        let rig = rig("steer-running").await;
        rig.submit("first", "active prompt").await;
        rig.wait_for_running().await;
        rig.submit("second", QUEUED).await;
        let queued = rig.queued_id().await;
        rig.send_now(&queued)
            .await
            .expect("a running turn takes it");
        let delivered = rig.settled().await;
        rig.complete_turn("complete-first").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            rig.seen().await,
            delivered,
            "nothing follows the turn's end"
        );
        seen.push(delivered);
    }
    assert_every_round_delivered_once(&seen);
}

/// Far less than any provider needs, far more than the agent's own line needs.
const AT_ONCE: Duration = Duration::from_secs(5);

/// Presses "send now"; the answer is still open when this returns.
async fn press_while_another_write_holds_the_provider<'a>(
    rig: &'a Rig,
    prompt_id: &'a str,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + 'a>,
> {
    let mut pressed: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<LocalDaemonResponse, DaemonError>> + 'a>,
    > = Box::pin(rig.send_now(prompt_id));
    assert!(
        timeout(Duration::from_millis(100), &mut pressed)
            .await
            .is_err(),
        "nothing is sent yet, so nothing may be answered"
    );
    assert_eq!(
        rig.seen().await,
        Seen {
            deliveries: 0,
            queued: 1
        }
    );
    pressed
}

#[tokio::test]
async fn a_stop_reaches_the_turn_while_send_now_waits_and_the_message_is_kept() {
    crate::test_support::isolated_env_test!();
    for _ in 0..ROUNDS {
        let rig = rig("steer-stop").await;
        rig.submit("first", "active prompt").await;
        rig.wait_for_running().await;
        rig.submit("second", QUEUED).await;
        let queued = rig.queued_id().await;
        let lane = rig.lanes.acquire(&rig.run_id).await;
        let pressed = press_while_another_write_holds_the_provider(&rig, &queued).await;
        let request = CancelActivePromptRequest {
            session_id: rig.session_id.clone(),
            attachment_id: rig.attachment_id.clone(),
            target_agent_id: Some(rig.agent_id.clone()),
            expected_prompt_id: None,
            expected_stop_ends: None,
        };
        let local = LocalDaemonRequest::CancelActivePrompt(request.clone());
        timeout(
            AT_ONCE,
            rig.runtime
                .dispatch_prompt_cancel(&rig.command("stop", &local), request),
        )
        .await
        .expect("a Stop does not wait for the message")
        .expect("the turn stops");
        drop(lane);
        assert!(pressed.await.is_err(), "a stopped turn takes nothing");
        let seen = rig.settled().await;
        assert_eq!(seen.deliveries + seen.queued, 1, "{seen:?}");
    }
}

#[tokio::test]
async fn a_second_press_and_a_removal_are_refused_while_send_now_waits() {
    crate::test_support::isolated_env_test!();
    for _ in 0..ROUNDS {
        let rig = rig("steer-twice").await;
        rig.submit("first", "active prompt").await;
        rig.wait_for_running().await;
        rig.submit("second", QUEUED).await;
        let queued = rig.queued_id().await;
        let lane = rig.lanes.acquire(&rig.run_id).await;
        let pressed = press_while_another_write_holds_the_provider(&rig, &queued).await;
        let again = timeout(AT_ONCE, rig.send_now(&queued))
            .await
            .expect("a second press does not wait");
        assert!(again.is_err(), "it is already on its way");
        let request = CancelQueuedPromptRequest {
            session_id: rig.session_id.clone(),
            attachment_id: rig.attachment_id.clone(),
            target_agent_id: rig.agent_id.clone(),
            prompt_id: queued.clone(),
        };
        let local = LocalDaemonRequest::CancelQueuedPrompt(request.clone());
        let removed = timeout(
            AT_ONCE,
            rig.runtime
                .dispatch_prompt_cancel_queued(&rig.command("remove", &local), request),
        )
        .await
        .expect("a removal does not wait");
        assert!(removed.is_err(), "it may already be with the agent");
        drop(lane);
        pressed.await.expect("the first press sends it");
        rig.complete_turn("complete-first").await;
        assert_every_round_delivered_once(&[rig.settled().await]);
    }
}

#[tokio::test]
async fn a_new_message_is_taken_while_send_now_waits_and_stays_behind_it() {
    crate::test_support::isolated_env_test!();
    for _ in 0..ROUNDS {
        let rig = rig("steer-order").await;
        rig.submit("first", "active prompt").await;
        rig.wait_for_running().await;
        rig.submit("second", QUEUED).await;
        let queued = rig.queued_id().await;
        let lane = rig.lanes.acquire(&rig.run_id).await;
        let pressed = press_while_another_write_holds_the_provider(&rig, &queued).await;
        timeout(AT_ONCE, rig.submit("third", "LATER_MESSAGE_MARKER"))
            .await
            .expect("a new message does not wait");
        // The turn ends behind both: the first one still goes first.
        rig.complete_turn("complete-first").await;
        drop(lane);
        assert_goes_out_next(pressed.await, &queued);
        let seen = rig.settled().await;
        assert_eq!((seen.deliveries, seen.queued), (1, 1), "{seen:?}");
        rig.wait_for_running().await;
        rig.complete_turn("complete-second").await;
        timeout(Duration::from_secs(10), async {
            while rig.seen().await.queued > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the later message follows");
        rig.wait_for_running().await;
        let inputs = rig.inputs().await;
        let (first, later) = (
            inputs.find(QUEUED).expect("the first message"),
            inputs
                .find("LATER_MESSAGE_MARKER")
                .expect("the later message"),
        );
        assert!(first < later);
        assert_eq!(inputs.matches(QUEUED).count(), 1);
        assert_eq!(inputs.matches("LATER_MESSAGE_MARKER").count(), 1);
    }
}

/// Puts the agent's run on `provider`, which has no live process here: its own
/// adapter refuses the steer, as it does when its turn or process is gone.
fn put_on_refusing_provider(rig: &Rig, app: &mut DaemonApp, provider: &str) {
    let request =
        LaunchProviderRequest::new(&rig.session_id, provider, provider, "default", "model")
            .with_agent_id(&rig.agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        &rig.run_id,
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "refusing".into(),
            pty_target: None,
            pty_program: None,
            pty_args: vec![],
            pty_env: Default::default(),
            pty_env_remove: vec![],
            working_directory: None,
            structured_endpoint: Some("test".into()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run);
}

#[tokio::test]
async fn send_now_that_the_provider_refuses_keeps_the_message_and_delivers_it_once() {
    crate::test_support::isolated_env_test!();
    for provider in ["codex", "antigravity", "opencode", "claude"] {
        let mut seen = Vec::new();
        for _ in 0..ROUNDS {
            let rig = rig("steer-refused").await;
            rig.submit("first", "active prompt").await;
            rig.wait_for_running().await;
            rig.submit("second", QUEUED).await;
            let queued = rig.queued_id().await;
            let (taking, probe) = {
                let mut app = rig.app.lock().await;
                let taking = app.providers().get_run(&rig.run_id).unwrap();
                put_on_refusing_provider(&rig, &mut app, provider);
                let probe = app.providers_mut().submit_probe_for_run(&rig.run_id);
                (taking, probe)
            };
            let answer = rig.send_now(&queued).await;
            probe
                .wait_for_submit_count(1, Duration::from_secs(10))
                .await;
            assert_eq!(probe.submitted_prompt_ids(), std::slice::from_ref(&queued));
            // The write is over once the provider is free again.
            drop(rig.lanes.acquire(&rig.run_id).await);
            assert!(
                matches!(answer, Err(DaemonError::ProviderPromptSteerRejected { .. })),
                "{provider} refused, so the person must hear it: {answer:?}"
            );
            assert_eq!(rig.seen().await.queued, 1, "{provider}: still in its place");
            {
                let app = rig.app.lock().await;
                app.providers_mut().insert_run_for_test(taking.clone());
                app.update_provider_run_projection(taking);
            }
            rig.complete_turn("complete-first").await;
            seen.push(rig.settled().await);
        }
        println!("{provider}");
        assert_every_round_delivered_once(&seen);
    }
}
