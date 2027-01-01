//! A worker's program is replaced while it takes a leased prompt, before the home has an answer.
//! Once the turn is started the next program runs it to its end, so the home must get its answer
//! once and must see it end. A turn that was not started yet ends at the home without an answer.
//! Stop ends the turn at the home at once. Each time the agent is free for the next prompt.
//! Real local relay, home and worker kernels; the worker's program is replaced in process.
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::runtime::state::admission_cut::{self, Point};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const ANSWER: &str = "slow-first-output-drill complete";
const RELAY_TOKEN: &str = "lease-reload-admission";
/// Worker programs started so far.
static PROGRAMS: AtomicU64 = AtomicU64::new(0);

struct Worker {
    app: Arc<Mutex<DaemonApp>>,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    // Restart recovery, which ends with the worker.
    _recovery: Box<dyn std::any::Any + Send + Sync>,
}

/// The worker kernel as `run` starts it. Both programs share this process, so the next one waits
/// for the stopped one to let go of the durable state.
async fn start_worker(config: &DaemonConfig) -> Worker {
    let app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
    // A program counts its prompts on from the last one's, which it reads from a file. A test build
    // starts at 1 each time: the next program would give a prompt the id of an ended one, and the
    // worker would hold back its end as one it has already sent.
    app.prompt_id_allocator().observe_prompt_id(&format!(
        "prompt-{}",
        PROGRAMS.fetch_add(1, Ordering::Relaxed) * 100
    ));
    crate::app::daemon_lifecycle::adopt_handed_over_clients(&app);
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ),
    );
    let recovery = router.runtime_state().spawn_durable_restart_recovery();
    let (stop, stop_rx) = watch::channel(false);
    let task = tokio::spawn({
        let app = Arc::clone(&app);
        async move {
            let state = app.lock().await.relay_client_state();
            crate::transport::relay_client::run_daemon_relay_connector_with_router(
                router, state, stop_rx,
            )
            .await;
        }
    });
    Worker {
        app,
        stop,
        task,
        _recovery: Box::new(recovery),
    }
}

/// A home with one agent on a worker.
struct World {
    registry: Arc<RwLock<chariox_relay::server::RelayRegistry>>,
    worker_config: DaemonConfig,
    worker: Option<Worker>,
    home: Arc<Mutex<DaemonApp>>,
    router: crate::runtime::router::CommandRouter,
    session_id: String,
    attachment_id: String,
    child_id: String,
    home_stop: watch::Sender<bool>,
    home_connector: tokio::task::JoinHandle<()>,
    relay_stop: oneshot::Sender<()>,
    relay_task: tokio::task::JoinHandle<()>,
    _room_dir: crate::test_support::TestWorktree,
}

fn kernel_config(daemon_id: &str, relay_url: &str) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = daemon_id.into();
    config.host_machine_id = format!("{daemon_id}-machine");
    config.relay_url = Some(relay_url.into());
    config.relay_token = Some(RELAY_TOKEN.into());
    config.relay_heartbeat_ms = 50;
    config
}

impl World {
    async fn start() -> Self {
        let server = RelayServer::new(RelayConfig {
            host: "127.0.0.1".into(),
            port: 0,
            shared_token: Some(RELAY_TOKEN.into()),
        });
        let listener = server.bind_listener().await.unwrap();
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let registry = server.registry();
        let (relay_stop, relay_stop_rx) = oneshot::channel();
        let relay_task = tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = relay_stop_rx.await;
                })
                .await
                .unwrap();
        });
        let mut worker_config = kernel_config("lease-reload-admission-worker", &relay_url);
        worker_config.accept_remote_leases = true;
        let worker = start_worker(&worker_config).await;
        wait_for_daemon_registration(registry.clone(), &worker_config.daemon_id).await;

        let home_config = kernel_config("lease-reload-admission-home", &relay_url);
        let home = Arc::new(Mutex::new(
            DaemonApp::bootstrap(home_config.clone()).unwrap(),
        ));
        let home_relay_state = home.lock().await.relay_client_state();
        let (home_stop, home_stop_rx) = watch::channel(false);
        let home_connector = tokio::spawn(run_daemon_relay_connector(
            Arc::clone(&home),
            home_relay_state,
            home_stop_rx,
        ));
        wait_for_daemon_registration(registry.clone(), &home_config.daemon_id).await;
        refresh_remote_inventory_projection_for_app_with_relay_state(&home)
            .await
            .unwrap();
        let room_dir = crate::test_support::TestWorktree::new("lease-reload-admission-room");
        let (session_id, attachment_id, child_id) = {
            let mut app = home.lock().await;
            let mut rooms = crate::app::KernelSessionService::new(&mut app);
            let (room, _) = rooms.create_session(room_dir.session_request()).unwrap();
            let attachment = rooms
                .attach(AttachRequest::new(
                    room.id(),
                    "lease-reload-admission-client",
                    ClientCapabilityLevel::InteractiveStructured,
                ))
                .unwrap();
            let child = rooms
                .spawn_agent(
                    CreateAgentRequest::new(room.id(), "dev-stub")
                        .with_alias("w1")
                        .with_model("slow-first-output-drill")
                        .with_kernel(&worker_config.daemon_id),
                )
                .expect("the child is spawned on the worker");
            (
                room.id().to_string(),
                attachment.id().to_string(),
                child.id().to_string(),
            )
        };
        let router =
            crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&home), 1);
        Self {
            registry,
            worker_config,
            worker: Some(worker),
            home,
            router,
            session_id,
            attachment_id,
            child_id,
            home_stop,
            home_connector,
            relay_stop,
            relay_task,
            _room_dir: room_dir,
        }
    }

    async fn submit(&self, text: &str) -> String {
        let outcome = self.submission(text).await;
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("the prompt starts on the idle remote agent: {outcome:?}");
        };
        prompt.id().to_string()
    }

    /// Submits the prompt after a turn that has just ended.
    async fn submit_next(&self, text: &str) -> String {
        self.submission(text).await;
        next_home_turn(&self.home, &self.session_id, &self.child_id, text).await
    }

    async fn submission(
        &self,
        text: &str,
    ) -> crate::session::PromptSubmissionOutcome<crate::local::PromptReceipt> {
        let request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
            notify: None,
            session_id: self.session_id.clone(),
            attachment_id: self.attachment_id.clone(),
            target_agent_id: Some(self.child_id.clone()),
            prompt: format!("{text}\n"),
            attachments: Vec::new(),
        });
        let command = KernelCommand::from_local_request(text, None, None, &request);
        let LocalDaemonResponse::PromptSubmitted { outcome, .. } = self
            .router
            .dispatch(command, request)
            .await
            .expect("the home takes the prompt")
        else {
            panic!("the home answers a prompt submission with its state");
        };
        outcome
    }

    /// Submits a prompt and replaces the worker's program at `point` of its admission.
    async fn submit_across_a_cut_admission(&mut self, text: &str, point: Point) -> String {
        let (reached, program_gone) = admission_cut::next_admission(point);
        let prompt_id = self.submit(text).await;
        tokio::time::timeout(Duration::from_secs(20), reached)
            .await
            .expect("the worker takes the prompt")
            .expect("the admission reaches its cut");

        let worker = self.worker.take().unwrap();
        let prepared = crate::hot_reload::PreparedForTests::new();
        let _ = worker.stop.send(true);
        // The home gets no answer of the cut admission: its connection is gone first.
        let deadline = Instant::now() + Duration::from_secs(15);
        while self
            .registry
            .read()
            .await
            .daemon(&self.worker_config.daemon_id)
            .is_some()
        {
            assert!(Instant::now() < deadline, "the worker leaves the relay");
            sleep(Duration::from_millis(5)).await;
        }
        worker
            .app
            .lock()
            .await
            .shutdown_cleanup()
            .expect("the worker stops for the hot reload");
        let _ = program_gone.send(());
        let _ = worker.task.await;
        drop(worker.app);
        drop(worker._recovery);
        crate::hot_reload::pass_prepared_to_next_program_for_tests(prepared);
        self.worker = Some(start_worker(&self.worker_config).await);
        wait_for_daemon_registration(self.registry.clone(), &self.worker_config.daemon_id).await;
        prompt_id
    }

    /// How long until `prompt_id` is no longer the agent's turn at the home; None after `limit`.
    async fn turn_ends_at_home(&self, prompt_id: &str, limit: Duration) -> Option<Duration> {
        let start = Instant::now();
        loop {
            let ended = self
                .home
                .lock()
                .await
                .prompt_owner_active_prompt_for_agent(&self.session_id, &self.child_id)
                .unwrap()
                .is_none_or(|prompt| prompt.id() != prompt_id);
            if ended {
                return Some(start.elapsed());
            }
            if start.elapsed() >= limit {
                return None;
            }
            sleep(Duration::from_millis(20)).await;
        }
    }

    async fn answers_at_home(&self) -> usize {
        answers(&*self.home.lock().await, &self.session_id, &self.child_id)
    }

    async fn answers_at_worker(&self) -> usize {
        let leased_agent_id = self
            .home
            .lock()
            .await
            .agents()
            .get_agent(&self.child_id)
            .unwrap()
            .remote_execution()
            .expect("the agent stays on its worker")
            .leased_agent_id
            .clone();
        let mut app = self.worker.as_ref().unwrap().app.lock().await;
        let leased = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent_id)
            .expect("the worker runs the leased agent");
        answers(&app, &leased.backing_session_id, &leased.backing_agent_id)
    }

    /// The home has more than `before` answers and each one of the worker's once. The stub answers
    /// every input line, so the worker's own history says how many there are.
    async fn home_gets_each_answer_once(&self, before: usize) -> usize {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let first = (self.answers_at_home().await, self.answers_at_worker().await);
            // A moment longer for one too many.
            sleep(Duration::from_secs(1)).await;
            let (home, worker) = (self.answers_at_home().await, self.answers_at_worker().await);
            if first == (home, worker) && home == worker && home > before {
                return home;
            }
            assert!(
                Instant::now() < deadline,
                "the home gets each answer once: {home} at the home, {worker} at the worker, {before} before this turn"
            );
        }
    }

    /// The agent is free: the next prompt runs, ends and is answered.
    async fn next_prompt_is_answered(&self) {
        let before = self.answers_at_home().await;
        let next = self.submit_next("next turn").await;
        assert!(
            self.turn_ends_at_home(&next, Duration::from_secs(30))
                .await
                .is_some(),
            "the next prompt runs and ends"
        );
        self.home_gets_each_answer_once(before).await;
    }

    async fn stop(mut self) {
        let worker = self.worker.take().unwrap();
        worker
            .app
            .lock()
            .await
            .teardown_provider_processes(Some("dev-stub"), true)
            .expect("clean the fixture's provider processes");
        let _ = worker.stop.send(true);
        let _ = worker.task.await;
        let _ = self.home_stop.send(true);
        let _ = self.home_connector.await;
        let _ = self.relay_stop.send(());
        let _ = self.relay_task.await;
    }
}

/// The answers in an agent's history on one kernel.
fn answers(app: &DaemonApp, session_id: &str, agent_id: &str) -> usize {
    app.operational_history_store()
        .load_session_events(session_id, Some(agent_id))
        .expect("the history loads")
        .iter()
        .filter_map(|event| event.content.as_deref())
        .map(|text| text.matches(ANSWER).count())
        .sum()
}

fn with_stub_delay(delay_ms: &str) {
    // Safe: `isolated_env_test` gives this test its own process.
    unsafe {
        std::env::set_var(crate::provider::DEV_STUB_ENV, "1");
        std::env::set_var("CHARIOX_DEV_STUB_FIRST_OUTPUT_DELAY_MS", delay_ms);
    }
}

async fn a_started_turn_answers_once_and_ends_at_the_home() {
    let _relay_guard = relay_client_test_guard().await;
    let _home_dir = RelayTestHome::new();
    let mut world = World::start().await;

    let first = world
        .submit_across_a_cut_admission("first turn", Point::TurnStarted)
        .await;
    let ended = world
        .turn_ends_at_home(&first, Duration::from_secs(30))
        .await;
    let home = world.answers_at_home().await;
    let worker = world.answers_at_worker().await;
    assert!(
        ended.is_some(),
        "the turn the next program ran ends at the home (answers: {home} there, {worker} at the worker)"
    );
    world.home_gets_each_answer_once(0).await;
    world.next_prompt_is_answered().await;
    world.stop().await;
}

#[test]
fn a_turn_started_before_the_hot_reload_answers_once_and_ends_at_the_home() {
    crate::test_support::isolated_env_test!();
    with_stub_delay("5000");
    run_async_with_large_test_stack(
        "lease-reload-admission",
        a_started_turn_answers_once_and_ends_at_the_home,
    );
}

// The turn is over before the home learns anything of it.
#[test]
fn a_turn_finished_right_after_the_hot_reload_answers_once_and_ends_at_the_home() {
    crate::test_support::isolated_env_test!();
    with_stub_delay("0");
    run_async_with_large_test_stack(
        "lease-reload-admission-finished",
        a_started_turn_answers_once_and_ends_at_the_home,
    );
}

#[test]
fn a_turn_not_started_before_the_hot_reload_ends_at_the_home_and_frees_the_agent() {
    crate::test_support::isolated_env_test!();
    with_stub_delay("0");
    run_async_with_large_test_stack("lease-reload-admission-early", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home_dir = RelayTestHome::new();
        let mut world = World::start().await;

        let first = world
            .submit_across_a_cut_admission("first turn", Point::RunBound)
            .await;
        assert!(
            world
                .turn_ends_at_home(&first, Duration::from_secs(30))
                .await
                .is_some(),
            "the turn that never started ends at the home"
        );
        assert_eq!(world.answers_at_home().await, 0);
        world.next_prompt_is_answered().await;
        world.stop().await;
    });
}

#[test]
fn stop_ends_a_turn_whose_admission_the_hot_reload_cut_at_once() {
    crate::test_support::isolated_env_test!();
    // Longer than the test: the turn cannot end by itself.
    with_stub_delay("120000");
    run_async_with_large_test_stack("lease-reload-admission-stop", || async {
        let _relay_guard = relay_client_test_guard().await;
        let _home_dir = RelayTestHome::new();
        let mut world = World::start().await;

        let first = world
            .submit_across_a_cut_admission("first turn", Point::TurnStarted)
            .await;
        let request =
            LocalDaemonRequest::CancelActivePrompt(crate::local::CancelActivePromptRequest {
                session_id: world.session_id.clone(),
                attachment_id: world.attachment_id.clone(),
                target_agent_id: Some(world.child_id.clone()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            });
        let command = KernelCommand::from_local_request("stop", None, None, &request);
        world
            .router
            .dispatch(command, request)
            .await
            .expect("the home takes the Stop");
        assert!(
            world
                .turn_ends_at_home(&first, Duration::from_secs(5))
                .await
                .is_some(),
            "Stop ends the turn at the home without the worker's receipt"
        );
        world.submit_next("the agent is free").await;
        world.stop().await;
    });
}
