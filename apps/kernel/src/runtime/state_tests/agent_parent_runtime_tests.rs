// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11: moving an agent re-limits its leased subtree on the worker
//! and the existing provider runs of its local subtree, so the next provider turn of either
//! starts within the new parent chain.
use super::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::provider::{AgentExecutionMode as Mode, AgentPermissionLevel as Level};
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::Mutex;

const USER: &str = crate::session::DEFAULT_LOCAL_USER_ID;
const RELAY_URL: &str = "ws://127.0.0.1:1";
const WORKER_ID: &str = "worker-leased-limits";

/// Room agents `low` (Required/Plan) and `high` (Yolo/Build); `child` under `high` and
/// `grandchild` under `child`, both executing on one worker. `local` (with `child`'s settings)
/// under `high` and `local_child` (Yolo/Build) under `local` run here, each with a launched run;
/// so does `claude_like` (Yolo/Build) under `high`, whose provider takes settings only at launch.
struct LeasedTree {
    app: Arc<Mutex<crate::app::DaemonApp>>,
    runtime: KernelRuntimeState,
    relay_state: Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>,
    priority_rx: tokio::sync::mpsc::Receiver<chariox_relay::protocol::RelayEnvelope>,
    home: crate::config::DaemonConfig,
    worker: crate::config::DaemonConfig,
    home_public_key: String,
    room: String,
    attachment: String,
    low: String,
    high: String,
    child: String,
    grandchild: String,
    local: String,
    local_child: String,
    claude_like: String,
}

fn limit(app: &crate::app::DaemonApp, agent: &str, mode: Mode, level: Level) {
    app.agents()
        .update_agent_config(agent, Some(Some(mode)), Some(Some(level)), None, None)
        .unwrap();
}

/// Takes new settings in the run it already has, as Codex does at its next turn start.
const CODEX_LIKE: &str = "managed-dev-stub";
/// Takes settings only when its process launches, as Claude does.
const CLAUDE_LIKE: &str = "dev-stub";

/// Launches the provider run of `agent` with `settings` through `adapter`.
fn launch(
    app: &mut crate::app::DaemonApp,
    room: &str,
    agent: &str,
    adapter: &str,
    (mode, level): (Mode, Level),
) {
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                room,
                adapter,
                "dev-stub",
                "default",
                "room-model",
            )
            .with_agent_id(agent)
            .with_execution_mode(mode)
            .with_permission_level(level),
        )
        .unwrap();
    app.update_provider_run_projection(run);
}

fn lease(app: &crate::app::DaemonApp, agent: &str) {
    app.agents()
        .bind_remote_execution(
            agent,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-leased-limits".to_string(),
                execution_lease_id: format!("lease-{agent}"),
                leased_agent_id: format!("leased-{agent}"),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
}

async fn leased_tree(child_mode: Mode, child_level: Level) -> LeasedTree {
    leased_tree_under(Some((Mode::Build, Level::Yolo)), child_mode, child_level).await
}

/// `high` follows the room default when it has no settings of its own.
async fn leased_tree_under(
    high_settings: Option<(Mode, Level)>,
    child_mode: Mode,
    child_level: Level,
) -> LeasedTree {
    let mut config = crate::config::DaemonConfig::for_tests();
    // As configured kernels run: a settled leased Stop records itself through the Room's tasks.
    config.room_agent_tools = true;
    config.relay_url = Some(RELAY_URL.to_string());
    config.relay_token = Some("relay-token".to_string());
    let home_public_key = config.relay_public_key.clone();
    let worker = crate::config::DaemonConfig::for_tests();
    let mut app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    let (session, low) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "workspace-leased-limits",
            std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ))
        .unwrap();
    let room = session.id().to_string();
    let low = low.id().to_string();
    let spawn = |app: &mut crate::app::DaemonApp, alias: &str, parent: Option<&str>| {
        let mut request =
            crate::agent::CreateAgentRequest::new(&room, "dev-stub").with_alias(alias);
        if let Some(parent) = parent {
            crate::test_support::admit_room_test_turn(app, &room, parent);
            request = request.with_parent_agent_id(parent);
        }
        crate::app::KernelSessionService::new(app)
            .spawn_agent(request)
            .unwrap()
            .id()
            .to_string()
    };
    let high = spawn(&mut app, "high", None);
    let child = spawn(&mut app, "child", Some(&high));
    let grandchild = spawn(&mut app, "grandchild", Some(&child));
    limit(&app, &low, Mode::Plan, Level::Required);
    if let Some((mode, level)) = high_settings {
        limit(&app, &high, mode, level);
    }
    limit(&app, &child, child_mode, child_level);
    limit(&app, &grandchild, Mode::Build, Level::Yolo);
    // The local agents launch their runs with their own settings, on a provider that takes
    // settings per turn as Codex does.
    let local = spawn(&mut app, "local", Some(&high));
    limit(&app, &local, child_mode, child_level);
    launch(
        &mut app,
        &room,
        &local,
        CODEX_LIKE,
        (child_mode, child_level),
    );
    let local_child = spawn(&mut app, "local-child", Some(&local));
    limit(&app, &local_child, Mode::Build, Level::Yolo);
    launch(&mut app, &room, &local_child, CODEX_LIKE, OPEN);
    crate::test_support::admit_room_test_turn(&mut app, &room, &local_child);
    let claude_like = spawn(&mut app, "claude-like", Some(&high));
    limit(&app, &claude_like, Mode::Build, Level::Yolo);
    launch(&mut app, &room, &claude_like, CLAUDE_LIKE, OPEN);
    // The spawning turns end, so the room can raise `high` again.
    for agent in [&high, &child, &local, &local_child] {
        app.complete_active_prompt(&room, agent, None).unwrap();
    }
    lease(&app, &child);
    lease(&app, &grandchild);
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            &room,
            "leased-limits-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap()
        .id()
        .to_string();
    let relay_state = app.relay_client_state();
    let app = Arc::new(Mutex::new(app));
    let runtime =
        crate::runtime::state::provider_launch_owned_state::owned_runtime_state(&app).await;
    let (outgoing_tx, priority_rx, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, RELAY_URL);
        relay.remember_peer_public_key(WORKER_ID, worker.relay_public_key.clone());
    }
    LeasedTree {
        app,
        runtime,
        relay_state,
        priority_rx,
        home: config,
        worker,
        home_public_key,
        room,
        attachment,
        low,
        high,
        child,
        grandchild,
        local,
        local_child,
        claude_like,
    }
}

impl LeasedTree {
    /// Places `child` under `parent` while acting as the worker: answers each config update and
    /// returns what the worker was told per leased agent.
    async fn place_child(&mut self, parent: &str) -> BTreeMap<String, (Mode, Level)> {
        self.place(&self.child.clone(), parent).await
    }

    /// Places `agent` under `parent` while acting as the worker.
    async fn place(&mut self, agent: &str, parent: &str) -> BTreeMap<String, (Mode, Level)> {
        let placement = tokio::spawn({
            let runtime = self.runtime.clone();
            let request = crate::local::SetAgentParentRequest {
                session_id: self.room.clone(),
                agent_id: agent.to_string(),
                parent_agent_id: Some(parent.to_string()),
            };
            async move {
                runtime
                    .set_agent_parent(USER, None, request)
                    .await
                    .map(drop)
            }
        });
        self.answer_worker(placement).await
    }

    /// Sets `agent`'s own mode and level through UpdateAgentConfig while acting as the worker.
    async fn set_settings(
        &mut self,
        agent: &str,
        mode: Mode,
        level: Level,
    ) -> BTreeMap<String, (Mode, Level)> {
        let update = self.spawn_settings(agent, mode, level);
        self.answer_worker(update).await
    }

    fn spawn_settings(
        &self,
        agent: &str,
        mode: Mode,
        level: Level,
    ) -> tokio::task::JoinHandle<Result<(), DaemonError>> {
        tokio::spawn({
            let (runtime, room, agent) =
                (self.runtime.clone(), self.room.clone(), agent.to_owned());
            async move {
                runtime
                    .update_agent_config(
                        &room,
                        &agent,
                        USER,
                        Some(Some(mode)),
                        Some(Some(level)),
                        None,
                        None,
                        None,
                    )
                    .await
                    .map(drop)
            }
        })
    }

    /// Sets the room default mode and level through UpdateSessionConfig while acting as the worker.
    async fn set_room_default(
        &mut self,
        mode: Mode,
        level: Level,
    ) -> BTreeMap<String, (Mode, Level)> {
        let update = tokio::spawn({
            let (runtime, room, attachment) = (
                self.runtime.clone(),
                self.room.clone(),
                self.attachment.clone(),
            );
            let values = [
                ("agents.mode".to_string(), mode.as_str().to_string()),
                ("agents.permissions".to_string(), level.as_str().to_string()),
            ]
            .into();
            async move {
                runtime
                    .update_session_config(&room, &attachment, values, false)
                    .await
                    .map(drop)
            }
        });
        self.answer_worker(update).await
    }

    /// Answers every config update the worker gets until `task` ends, and returns what the
    /// worker was last told per leased agent.
    async fn answer_worker(
        &mut self,
        mut task: tokio::task::JoinHandle<Result<(), DaemonError>>,
    ) -> BTreeMap<String, (Mode, Level)> {
        let mut told = BTreeMap::new();
        loop {
            tokio::select! {
                result = &mut task => {
                    result.unwrap().unwrap();
                    return told;
                }
                Some(envelope) = self.priority_rx.recv() => {
                    let request = self.read_request(envelope);
                    told.insert(request.1.clone(), (request.2, request.3));
                    self.answer(request).await;
                }
            }
        }
    }

    /// The next config update the worker gets, unanswered.
    async fn next_request(&mut self) -> WorkerRequest {
        let envelope =
            tokio::time::timeout(std::time::Duration::from_secs(2), self.priority_rx.recv())
                .await
                .expect("the worker must be told the leased team's limits")
                .unwrap();
        self.read_request(envelope)
    }

    /// The next non-Ping peer request the worker gets, unanswered (background connectivity pings
    /// are answered automatically).
    async fn next_peer_request(&mut self) -> (String, RelayPeerRequest) {
        loop {
            let envelope =
                tokio::time::timeout(std::time::Duration::from_secs(2), self.priority_rx.recv())
                    .await
                    .expect("the worker must receive a peer request")
                    .unwrap();
            let (request_id, request) = self.read_peer_request(envelope);
            if let RelayPeerRequest::Ping { value } = request {
                self.answer_ping(request_id, value).await;
                continue;
            }
            return (request_id, request);
        }
    }

    async fn answer_ping(&self, request_id: String, value: String) {
        let response = RelayPeerResponse::Pong {
            value,
            daemon_id: WORKER_ID.to_string(),
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
        };
        self.respond(request_id, response).await;
    }

    async fn respond(&self, request_id: String, response: RelayPeerResponse) {
        let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &self.worker.relay_private_key,
            &self.home_public_key,
            &serde_json::to_vec(&response).unwrap(),
        )
        .unwrap();
        crate::transport::relay_client::resolve_pending_peer_response_for_test(
            &self.relay_state,
            request_id,
            WORKER_ID.to_string(),
            encrypted,
        )
        .await;
    }

    fn read_peer_request(
        &self,
        envelope: chariox_relay::protocol::RelayEnvelope,
    ) -> (String, RelayPeerRequest) {
        let chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest {
            request_id,
            target,
            encrypted_request,
        } = envelope
        else {
            panic!("expected a peer request to the worker");
        };
        assert_eq!(target.daemon_id.as_deref(), Some(WORKER_ID));
        let plaintext = crate::transport::relay_crypto::decrypt_payload_for_private_key(
            &self.worker.relay_private_key,
            &encrypted_request,
        )
        .unwrap()
        .plaintext;
        let request = serde_json::from_slice(&plaintext).unwrap();
        (request_id, request)
    }

    fn read_request(&self, envelope: chariox_relay::protocol::RelayEnvelope) -> WorkerRequest {
        let (request_id, request) = self.read_peer_request(envelope);
        let RelayPeerRequest::UpdateLeasedAgentConfig {
            leased_agent_id,
            execution_mode,
            permission_level,
        } = request
        else {
            panic!("expected a leased agent config update, got {request:?}");
        };
        (
            request_id,
            leased_agent_id,
            execution_mode,
            permission_level,
        )
    }

    /// The worker applies `request`.
    async fn answer(&self, (request_id, leased_agent_id, mode, level): WorkerRequest) {
        let response = RelayPeerResponse::LeasedAgentConfigUpdated {
            leased_agent: leased_agent(&leased_agent_id, mode, level),
        };
        let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &self.worker.relay_private_key,
            &self.home_public_key,
            &serde_json::to_vec(&response).unwrap(),
        )
        .unwrap();
        crate::transport::relay_client::resolve_pending_peer_response_for_test(
            &self.relay_state,
            request_id,
            WORKER_ID.to_string(),
            encrypted,
        )
        .await;
    }

    /// What the existing provider run of local `agent` starts its next turn with: the Codex
    /// turn start reads these from the run it reuses.
    fn next_turn(&self, agent: &str) -> (Mode, Level) {
        let run = self
            .runtime
            .owned
            .provider_store
            .get_run_for_agent(&self.room, agent)
            .expect("the local agent keeps its launched provider run");
        assert_ne!(run.state(), crate::provider::ProviderRunState::Ended);
        (run.execution_mode(), run.permission_level())
    }

    /// The live provider run of `agent`, if it has one.
    fn live_run(&self, agent: &str) -> Option<crate::provider::RuntimeProviderRun> {
        self.runtime
            .owned
            .provider_store
            .get_run_for_agent(&self.room, agent)
            .filter(|run| run.state() != crate::provider::ProviderRunState::Ended)
    }

    /// Sends idle `agent` an ordinary prompt through runtime submission and returns the run its
    /// turn starts on: the run it reused, or the one it launched and waits for.
    async fn submit(&self, agent: &str, prompt_id: &str) -> crate::provider::RuntimeProviderRun {
        self.submit_prompt(agent, prompt_id).await;
        self.live_run(agent)
            .expect("an ordinary prompt has a provider run to start on")
    }

    async fn submit_prompt(
        &self,
        agent: &str,
        prompt_id: &str,
    ) -> crate::app::KernelPromptSubmission {
        self.runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: self.room.clone(),
                prompt: crate::session::PromptQueueItem::new(
                    prompt_id,
                    &self.attachment,
                    agent,
                    "continue",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .unwrap()
    }

    /// Sends `agent` the entry prompt of a new one-node workflow that keeps the agent's context,
    /// through the admission every workflow prompt takes, and returns what it dispatched.
    async fn submit_workflow(&self, agent: &str, prompt_id: &str) -> WorkflowPromptDispatches {
        let (run_id, node_run_id) = {
            let app = self.app.lock().await;
            let mut sessions = app.sessions_mut();
            let workflow = sessions
                .create_workflow(&self.room, Some(prompt_id.to_string()))
                .unwrap();
            // A flushing workflow relaunches the run anyway; one that keeps context reuses it.
            sessions
                .set_workflow_flush_agent_context_before_run(&self.room, workflow.id(), false)
                .unwrap();
            let node = sessions
                .add_workflow_node(&self.room, workflow.id(), agent)
                .unwrap();
            let endpoint = sessions
                .create_workflow_endpoint(
                    &self.room,
                    workflow.id(),
                    node.id(),
                    Some("entry".to_string()),
                )
                .unwrap();
            let run = sessions
                .invoke_workflow_endpoint(
                    &self.room,
                    workflow.id(),
                    endpoint.id(),
                    Some("continue".to_string()),
                )
                .unwrap();
            let node_run_id = run.node_runs()[0].id().to_string();
            sessions
                .prepare_workflow_turn(
                    &self.room,
                    run.id(),
                    &node_run_id,
                    format!("workflow-ack:{node_run_id}"),
                    "continue".to_string(),
                    None,
                    None,
                )
                .unwrap();
            (run.id().to_string(), node_run_id)
        };
        self.runtime
            .owned
            .workflow_submit_prepared_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: self.room.clone(),
                    prompt: crate::session::PromptQueueItem::new(
                        prompt_id,
                        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&run_id),
                        agent,
                        "continue",
                        crate::session::PromptStatus::Queued,
                    )
                    .with_workflow_context(&run_id, &node_run_id),
                    force_queue: false,
                    refresh_projection: true,
                },
                &run_id,
                &node_run_id,
            )
            .unwrap()
    }

    /// Delivers metaagent `agent` an event from `local`, as every metaagent event is delivered.
    fn deliver_event(&self, agent: &str) -> WorkflowPromptDispatches {
        let metaagent = self.runtime.owned.agent_store.get_agent(agent).unwrap();
        self.runtime.owned.metaagent_event_prompt_for_metaagent(
            &self.room,
            &metaagent,
            "agent.turn.completed",
            Some(&self.local),
            &self.attachment,
            "local completed",
            "local completed its turn",
            serde_json::json!({ "worker_id": self.local }),
            self.local.clone(),
        )
    }

    /// The settings `agent` asked for itself.
    fn own_settings(&self, agent: &str) -> (Option<Mode>, Option<Level>) {
        let agent = self.runtime.owned.agent_store.get_agent(agent).unwrap();
        (
            agent.execution_mode_override(),
            agent.permission_level_override(),
        )
    }

    fn local_runs(&self) -> [(Mode, Level); 2] {
        [
            self.next_turn(&self.local),
            self.next_turn(&self.local_child),
        ]
    }

    fn told(&self, plan: [(&str, Mode, Level); 2]) -> BTreeMap<String, (Mode, Level)> {
        plan.into_iter()
            .map(|(agent, mode, level)| (format!("leased-{agent}"), (mode, level)))
            .collect()
    }
}

/// Request id, leased agent id, mode and level of one config update to the worker.
type WorkerRequest = (String, String, Mode, Level);

fn leased_agent(id: &str, mode: Mode, level: Level) -> crate::execution_lease::LeasedAgent {
    crate::execution_lease::LeasedAgent {
        id: id.to_string(),
        lease_id: format!("lease-{id}"),
        home_agent_id: id.trim_start_matches("leased-").to_string(),
        provider: "dev-stub".to_string(),
        account_profile: "default".to_string(),
        model: None,
        effort: None,
        service_tier: None,
        execution_mode: Some(mode),
        permission_level: Some(level),
        backing_session_id: "worker-session".to_string(),
        backing_agent_id: format!("worker-{id}"),
        backing_attachment_id: "worker-attachment".to_string(),
        created_worktree_id: None,
        projected_prompt_ids: Vec::new(),
        projected_completion_keys: Vec::new(),
        projected_output_history_keys: Vec::new(),
        projected_provider_run: None,
        active_home_prompt_id: None,
        active_home_prompt_started_at_ms: None,
        active_home_prompt_promoted_at_ms: None,
        applied_home_steer_ids: Vec::new(),
        home_steer_receipts: Vec::new(),
        replayable_completion: None,
        skill_names: None,
        skill_view_revision: 0,
        created_at_ms: 1,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_subtree_moved_under_a_lower_root_runs_at_its_limit_on_the_worker() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let low = tree.low.clone();
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    let told = tree.place_child(&low).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Plan, Level::Required),
            (&grandchild, Mode::Plan, Level::Required),
        ]),
        "a Yolo/Build leased subtree under a Required/Plan root must launch at Required/Plan"
    );

    // Moved back, the subtree runs at its own settings again.
    let high = tree.high.clone();
    let told = tree.place_child(&high).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Build, Level::Yolo),
            (&grandchild, Mode::Build, Level::Yolo),
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_higher_root_never_raises_a_leased_agent_above_its_own_settings() {
    let mut tree = leased_tree(Mode::Plan, Level::Required).await;
    let (low, high) = (tree.low.clone(), tree.high.clone());
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    tree.place_child(&low).await;
    let told = tree.place_child(&high).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Plan, Level::Required),
            (&grandchild, Mode::Plan, Level::Required),
        ]),
        "a Required/Plan agent and the team below it stay at Required/Plan under a Yolo/Build root"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_raise_of_a_leased_agent_above_its_parent_stays_on_the_home_record_and_in_later_limits(
) {
    let mut tree = leased_tree(Mode::Plan, Level::Required).await;
    let (low, child, grandchild) = (
        tree.low.clone(),
        tree.child.clone(),
        tree.grandchild.clone(),
    );
    tree.place_child(&low).await;

    let raised = tree.told([
        (&child, Mode::Build, Level::Yolo),
        (&grandchild, Mode::Build, Level::Yolo),
    ]);
    let told = tree.set_settings(&child, Mode::Build, Level::Yolo).await;
    assert_eq!(told, raised, "the worker runs the person's raise");
    let record = tree.runtime.owned.agent_store.get_agent(&child).unwrap();
    assert!(
        record.parent_limit_waived(),
        "the home record keeps the person's raise, so the limit does not come back"
    );

    // The limits of the tree go out again: the raise stays.
    let told = tree.set_settings(&low, Mode::Plan, Level::Required).await;
    assert_eq!(
        told, raised,
        "a later limit propagation must not send the old limit back to the worker"
    );

    let home = tree.home.clone();
    drop(tree);
    let restored = crate::app::DaemonApp::bootstrap(home).unwrap();
    assert!(
        restored
            .agents()
            .get_agent(&child)
            .unwrap()
            .parent_limit_waived(),
        "the acknowledged waiver survives a home kernel restart"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lowering_a_parent_limits_its_leased_team_on_the_worker() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let high = tree.high.clone();
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    let told = tree.set_settings(&high, Mode::Plan, Level::Required).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Plan, Level::Required),
            (&grandchild, Mode::Plan, Level::Required),
        ]),
        "a Yolo/Build leased team under a parent lowered to Required/Plan must launch at Required/Plan"
    );

    // Raised again, the team runs at its own settings again.
    let told = tree.set_settings(&high, Mode::Build, Level::Yolo).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Build, Level::Yolo),
            (&grandchild, Mode::Build, Level::Yolo),
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raising_a_parent_never_raises_a_leased_agent_above_its_own_settings() {
    let mut tree = leased_tree(Mode::Plan, Level::Required).await;
    let high = tree.high.clone();
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    let told = tree.set_settings(&high, Mode::Build, Level::Yolo).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Plan, Level::Required),
            (&grandchild, Mode::Plan, Level::Required),
        ]),
        "a Required/Plan agent and the team below it stay at Required/Plan under a raised parent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lowering_the_room_default_limits_a_leased_team_whose_parent_follows_it() {
    let mut tree = leased_tree_under(None, Mode::Build, Level::Yolo).await;
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    let told = tree.set_room_default(Mode::Plan, Level::Required).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Plan, Level::Required),
            (&grandchild, Mode::Plan, Level::Required),
        ]),
        "a leased team under a parent on the lowered room default must launch at Required/Plan"
    );

    let told = tree.set_room_default(Mode::Build, Level::Yolo).await;
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Build, Level::Yolo),
            (&grandchild, Mode::Build, Level::Yolo),
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worker_told_a_limit_that_changed_meanwhile_is_told_the_current_one() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let high = tree.high.clone();
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    let lowering = tree.spawn_settings(&high, Mode::Plan, Level::Required);
    let first = tree.next_request().await;
    // `high` is raised again while the worker still applies the lowered limit.
    tree.runtime
        .owned
        .agent_store
        .update_agent_config(
            &high,
            Some(Some(Mode::Build)),
            Some(Some(Level::Yolo)),
            None,
            None,
        )
        .unwrap();
    let mut told = BTreeMap::from([(first.1.clone(), (first.2, first.3))]);
    tree.answer(first).await;
    told.extend(tree.answer_worker(lowering).await);
    assert_eq!(
        told,
        tree.told([
            (&child, Mode::Build, Level::Yolo),
            (&grandchild, Mode::Build, Level::Yolo),
        ]),
        "the worker must end at what the parent chain allows now, not at a limit computed before"
    );
}

const LIMITED: (Mode, Level) = (Mode::Plan, Level::Required);
const OPEN: (Mode, Level) = (Mode::Build, Level::Yolo);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_agent_the_person_raised_beneath_a_lower_parent_runs_at_the_persons_setting() {
    let mut tree = leased_tree(Mode::Plan, Level::Required).await;
    let (low, local) = (tree.low.clone(), tree.local.clone());
    tree.place(&local, &low).await;
    assert_eq!(tree.local_runs(), [LIMITED, LIMITED]);
    tree.set_settings(&local, Mode::Build, Level::Yolo).await;
    assert_eq!(
        tree.next_turn(&local),
        OPEN,
        "the person's Yolo/Build for an agent beneath a Required/Plan parent holds against the parent's limit"
    );
    assert_eq!(
        tree.own_settings(&local),
        (Some(Mode::Build), Some(Level::Yolo)),
        "the agent keeps the settings it asked for"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lowering_a_parent_limits_the_existing_runs_of_its_local_team() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let high = tree.high.clone();
    assert_eq!(tree.local_runs(), [OPEN, OPEN]);
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    assert_eq!(
        tree.local_runs(),
        [LIMITED, LIMITED],
        "the next turns of a local team under a parent lowered to Required/Plan must run at Required/Plan"
    );

    // Raised again, the team runs at its own settings again.
    tree.set_settings(&high, Mode::Build, Level::Yolo).await;
    assert_eq!(tree.local_runs(), [OPEN, OPEN]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lowering_the_room_default_limits_the_runs_of_a_local_team_whose_parent_follows_it() {
    let mut tree = leased_tree_under(None, Mode::Build, Level::Yolo).await;
    tree.set_room_default(Mode::Build, Level::Yolo).await;
    assert_eq!(tree.local_runs(), [OPEN, OPEN]);
    tree.set_room_default(Mode::Plan, Level::Required).await;
    assert_eq!(
        tree.local_runs(),
        [LIMITED, LIMITED],
        "a local team under a parent on the lowered room default must run at Required/Plan"
    );

    tree.set_room_default(Mode::Build, Level::Yolo).await;
    assert_eq!(tree.local_runs(), [OPEN, OPEN]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_launched_local_team_moved_under_a_lower_root_runs_at_its_limit() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (low, high, local) = (tree.low.clone(), tree.high.clone(), tree.local.clone());
    tree.place(&local, &low).await;
    assert_eq!(
        tree.local_runs(),
        [LIMITED, LIMITED],
        "a launched Yolo/Build local team moved under a Required/Plan root must run at Required/Plan"
    );

    tree.place(&local, &high).await;
    assert_eq!(tree.local_runs(), [OPEN, OPEN]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_higher_root_never_raises_a_local_run_above_its_agents_own_settings() {
    let mut tree = leased_tree(Mode::Plan, Level::Required).await;
    let (low, high, local) = (tree.low.clone(), tree.high.clone(), tree.local.clone());
    tree.place(&local, &low).await;
    tree.place(&local, &high).await;
    assert_eq!(
        tree.local_runs(),
        [LIMITED, LIMITED],
        "a Required/Plan local agent and the team below it stay at Required/Plan under a Yolo/Build root"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_local_and_leased_paths_limit_the_same_tree_alike() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let high = tree.high.clone();
    let (child, grandchild) = (tree.child.clone(), tree.grandchild.clone());
    for (mode, level) in [LIMITED, (Mode::Build, Level::Required), OPEN] {
        let told = tree.set_settings(&high, mode, level).await;
        // `local` and `local_child` sit where `child` and `grandchild` do, with their settings.
        assert_eq!(
            told,
            tree.told([
                (&child, tree.local_runs()[0].0, tree.local_runs()[0].1),
                (&grandchild, tree.local_runs()[1].0, tree.local_runs()[1].1),
            ]),
            "a local and a leased agent at one place in the tree must run under one limit"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_run_that_takes_settings_only_at_launch_relaunches_at_a_lowered_limit() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (high, claude_like) = (tree.high.clone(), tree.claude_like.clone());
    let launched = tree.live_run(&claude_like).unwrap();
    assert_eq!(
        (launched.execution_mode(), launched.permission_level()),
        OPEN
    );
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    assert!(
        tree.live_run(&claude_like).is_none(),
        "an idle process that cannot take a lowered limit must end"
    );
    let next = tree.submit(&claude_like, "next-turn").await;
    assert_ne!(next.id(), launched.id());
    assert_eq!(
        (next.execution_mode(), next.permission_level()),
        LIMITED,
        "its next turn must launch at the parent's Required/Plan"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_turn_keeps_its_process_and_the_next_dispatch_moves_the_run() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, high) = (tree.room.clone(), tree.high.clone());
    let (claude_like, local) = (tree.claude_like.clone(), tree.local.clone());
    {
        let mut app = tree.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &room, &claude_like);
        crate::test_support::admit_room_test_turn(&mut app, &room, &local);
    }
    let launched = tree.live_run(&claude_like).unwrap();
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    assert_eq!(
        tree.live_run(&claude_like).map(|run| run.id().to_owned()),
        Some(launched.id().to_owned()),
        "a lowered limit must never end a turn in progress"
    );
    assert_eq!(
        tree.next_turn(&local),
        LIMITED,
        "a run that takes settings per turn takes a lowered limit at once"
    );
    tree.app
        .lock()
        .await
        .complete_active_prompt(&room, &claude_like, None)
        .unwrap();
    let next = tree.submit(&claude_like, "next-turn").await;
    assert_ne!(next.id(), launched.id());
    assert_eq!(
        (next.execution_mode(), next.permission_level()),
        LIMITED,
        "the turn after it launches at the lowered limit"
    );

    // A raise waits for the turn to end, then the run takes it in place.
    let running = tree.live_run(&local).unwrap();
    tree.set_settings(&high, Mode::Build, Level::Yolo).await;
    assert_eq!(
        tree.next_turn(&local),
        LIMITED,
        "a running turn must not be raised"
    );
    tree.app
        .lock()
        .await
        .complete_active_prompt(&room, &local, None)
        .unwrap();
    let next = tree.submit(&local, "next-turn-local").await;
    assert_eq!(next.id(), running.id());
    assert_eq!((next.execution_mode(), next.permission_level()), OPEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_prompt_after_a_turn_that_outlived_a_lowered_limit_launches_at_it() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, high, claude_like) = (
        tree.room.clone(),
        tree.high.clone(),
        tree.claude_like.clone(),
    );
    crate::test_support::admit_room_test_turn(&mut *tree.app.lock().await, &room, &claude_like);
    let launched = tree.live_run(&claude_like).unwrap();
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    tree.app
        .lock()
        .await
        .complete_active_prompt(&room, &claude_like, None)
        .unwrap();
    // No Project environment and no queued successor: only the tree limit is out of date.
    let next = tree.submit(&claude_like, "after-lowered-limit").await;
    assert_ne!(
        next.id(),
        launched.id(),
        "an idle Yolo/Build process must not start a turn under a Required/Plan parent"
    );
    assert_eq!((next.execution_mode(), next.permission_level()), LIMITED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_prompt_after_a_turn_that_outlived_a_raise_takes_it_in_place() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, high) = (tree.room.clone(), tree.high.clone());
    let (local, claude_like) = (tree.local.clone(), tree.claude_like.clone());
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    crate::test_support::admit_room_test_turn(&mut *tree.app.lock().await, &room, &local);
    let running = tree.live_run(&local).unwrap();
    tree.set_settings(&high, Mode::Build, Level::Yolo).await;
    tree.app
        .lock()
        .await
        .complete_active_prompt(&room, &local, None)
        .unwrap();
    // Another agent's turn leaves the run of `local` where it is.
    tree.submit(&claude_like, "another-agent").await;
    assert_eq!(tree.next_turn(&local), LIMITED);
    let next = tree.submit(&local, "after-raise").await;
    assert_eq!(next.id(), running.id());
    assert_eq!(
        (next.execution_mode(), next.permission_level()),
        OPEN,
        "the turn after a raise must run at the raised limit"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_sent_during_a_turn_never_ends_it_for_a_changed_limit() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, high, claude_like) = (
        tree.room.clone(),
        tree.high.clone(),
        tree.claude_like.clone(),
    );
    crate::test_support::admit_room_test_turn(&mut *tree.app.lock().await, &room, &claude_like);
    let launched = tree.live_run(&claude_like).unwrap();
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    let queued = tree.submit_prompt(&claude_like, "during-turn").await;
    assert!(matches!(
        queued.outcome,
        crate::session::PromptSubmissionOutcome::Queued { .. }
    ));
    assert_eq!(
        tree.live_run(&claude_like).map(|run| run.id().to_owned()),
        Some(launched.id().to_owned()),
        "a prompt queued behind a running turn must never end that turn"
    );
}

/// Leaves the idle run of `claude_like` at OPEN under a parent lowered to LIMITED during its
/// last turn, and returns that run.
async fn idle_run_above_a_lowered_limit(
    tree: &mut LeasedTree,
) -> crate::provider::RuntimeProviderRun {
    let (room, high, claude_like) = (
        tree.room.clone(),
        tree.high.clone(),
        tree.claude_like.clone(),
    );
    crate::test_support::admit_room_test_turn(&mut *tree.app.lock().await, &room, &claude_like);
    let launched = tree.live_run(&claude_like).unwrap();
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    tree.app
        .lock()
        .await
        .complete_active_prompt(&room, &claude_like, None)
        .unwrap();
    assert_eq!(tree.next_turn(&claude_like), OPEN);
    launched
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_prompt_after_a_turn_that_outlived_a_lowered_limit_launches_at_it() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let claude_like = tree.claude_like.clone();
    let launched = idle_run_above_a_lowered_limit(&mut tree).await;
    tree.runtime
        .owned
        .provider_store
        .enable_workflow_tools(launched.id())
        .unwrap();
    let dispatches = tree
        .submit_workflow(&claude_like, "workflow-after-lowered-limit")
        .await;
    let bound = dispatches
        .local
        .first()
        .map(|dispatch| dispatch.provider_run_id.clone())
        .or_else(|| dispatches.starting_provider_runs.first().cloned())
        .expect("the workflow prompt is bound to a run");
    assert_ne!(
        bound,
        launched.id(),
        "an idle Yolo/Build process must not start a workflow turn under a Required/Plan parent"
    );
    let next = tree.runtime.owned.provider_store.get_run(&bound).unwrap();
    assert_eq!((next.execution_mode(), next.permission_level()), LIMITED);
    assert_eq!(
        dispatches.provider_run_retirements.get(&bound),
        Some(&vec![launched.id().to_string()]),
        "the ended process is retired before the workflow run launches"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_prompt_sent_during_a_turn_never_ends_it_for_a_changed_limit() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, high, claude_like) = (
        tree.room.clone(),
        tree.high.clone(),
        tree.claude_like.clone(),
    );
    crate::test_support::admit_room_test_turn(&mut *tree.app.lock().await, &room, &claude_like);
    let launched = tree.live_run(&claude_like).unwrap();
    tree.runtime
        .owned
        .provider_store
        .enable_workflow_tools(launched.id())
        .unwrap();
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    let dispatches = tree
        .submit_workflow(&claude_like, "workflow-during-turn")
        .await;
    assert!(
        dispatches.local.is_empty(),
        "the workflow prompt waits for the turn"
    );
    assert_eq!(
        tree.live_run(&claude_like).map(|run| run.id().to_owned()),
        Some(launched.id().to_owned()),
        "a workflow prompt queued behind a running turn must never end that turn"
    );
    assert_eq!(tree.next_turn(&claude_like), OPEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_metaagent_event_after_a_turn_that_outlived_a_lowered_limit_starts_at_it() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, claude_like) = (tree.room.clone(), tree.claude_like.clone());
    tree.app
        .lock()
        .await
        .agents_mut()
        .activate_agent_meta_mode(&claude_like, None)
        .unwrap();
    let launched = idle_run_above_a_lowered_limit(&mut tree).await;
    let dispatches = tree.deliver_event(&claude_like);
    assert!(
        dispatches
            .local
            .iter()
            .all(|dispatch| dispatch.provider_run_id != launched.id()),
        "an idle Yolo/Build process must not start an event turn under a Required/Plan parent"
    );
    assert_eq!(
        dispatches.project_queue_promotions,
        vec![(room.clone(), claude_like.clone())],
        "the event waits for the queue promotion that moves the run"
    );
    tree.runtime
        .advance_project_queued_prompt_after_settlement(&room, &claude_like)
        .await;
    let session = tree.runtime.owned.session_store.get_session(&room).unwrap();
    assert!(
        tree.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &claude_like)
            .is_some(),
        "the event is delivered"
    );
    let next = tree.live_run(&claude_like).unwrap();
    assert_ne!(next.id(), launched.id());
    assert_eq!((next.execution_mode(), next.permission_level()), LIMITED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_metaagent_event_during_a_turn_never_ends_it_for_a_changed_limit() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (room, high, claude_like) = (
        tree.room.clone(),
        tree.high.clone(),
        tree.claude_like.clone(),
    );
    tree.app
        .lock()
        .await
        .agents_mut()
        .activate_agent_meta_mode(&claude_like, None)
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut *tree.app.lock().await, &room, &claude_like);
    let launched = tree.live_run(&claude_like).unwrap();
    tree.set_settings(&high, Mode::Plan, Level::Required).await;
    let dispatches = tree.deliver_event(&claude_like);
    assert!(dispatches.project_queue_promotions.is_empty());
    assert_eq!(
        tree.live_run(&claude_like).map(|run| run.id().to_owned()),
        Some(launched.id().to_owned()),
        "an event delivered during a running turn must never end that turn"
    );
    assert_eq!(tree.next_turn(&claude_like), OPEN);
}

/// Row 363: the owner stopped `agent` and a message waits for it. Answers, as it stands then,
/// whether the agent is still stopped and whether the held message started.
fn stop_with_held_message(tree: &LeasedTree, agent: &str) -> impl Fn() -> (bool, bool) {
    use crate::durable_state::agent_lifecycle::{AgentTaskExecution, Operation, Outcome};
    let (store, room, agent) = (
        tree.runtime.owned.durable_state_store.clone(),
        tree.room.clone(),
        agent.to_owned(),
    );
    let Outcome::Task(stopped) = store
        .agent_lifecycle(Operation::Begin {
            owner: USER.into(),
            room: room.clone(),
            agent: agent.clone(),
            prompt: "stopped-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("begin returns the task");
    };
    store
        .agent_lifecycle(Operation::CancelTask {
            task: stopped.task_id.clone(),
            owner: USER.into(),
            revision: stopped.revision,
        })
        .unwrap();
    let mut message = crate::durable_state::agent_lifecycle::occurrence(
        &room,
        &agent,
        "old-parent",
        "held-urgent",
        "message",
        serde_json::json!({"message": "carry on"}),
    );
    message.urgent = true;
    let Outcome::Event(held) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!("event");
    };
    move || {
        let stopped = store
            .agent_tasks(Some(&room), Some(&agent))
            .unwrap()
            .last()
            .is_some_and(AgentTaskExecution::stopped_by_owner);
        let delivered = store
            .agent_inbox(&room, &agent, 0)
            .unwrap()
            .into_iter()
            .any(|e| e.sequence == held.sequence && e.prompt_id.is_some());
        (stopped, delivered)
    }
}

impl LeasedTree {
    /// Places `agent` under `parent` (`None`: a root), leaving the worker's requests unanswered.
    fn spawn_placement(
        &self,
        agent: &str,
        parent: Option<&str>,
    ) -> tokio::task::JoinHandle<Result<(), DaemonError>> {
        let runtime = self.runtime.clone();
        let request = crate::local::SetAgentParentRequest {
            session_id: self.room.clone(),
            agent_id: agent.to_owned(),
            parent_agent_id: parent.map(str::to_owned),
        };
        tokio::spawn(async move {
            runtime
                .set_agent_parent(USER, None, request)
                .await
                .map(drop)
        })
    }

    /// The worker is unreachable for `request_id`. The kernel forgets the worker's key then and
    /// finds it again once the worker is back, as `worker_back` has it.
    async fn worker_unreachable(&self, request_id: String) {
        crate::transport::relay_client::resolve_pending_peer_error_for_test(
            &self.relay_state,
            request_id,
            WORKER_ID.to_string(),
            chariox_relay::protocol::RelayError {
                code: "peer_unavailable".to_string(),
                message: "the worker is offline".to_string(),
                retryable: true,
            },
        )
        .await;
    }

    async fn worker_back(&self) {
        self.relay_state
            .write()
            .await
            .remember_peer_public_key(WORKER_ID, self.worker.relay_public_key.clone());
    }

    async fn no_active_prompt(&self, request_id: String) {
        crate::transport::relay_client::resolve_pending_peer_error_for_test(
            &self.relay_state,
            request_id,
            WORKER_ID.to_string(),
            chariox_relay::protocol::RelayError {
                code: "relay_request_failed".to_string(),
                message: "session `worker-session` has no active prompt".to_string(),
                retryable: false,
            },
        )
        .await;
    }

    /// The home asks about a turn it stopped until the worker says that it is over: this worker
    /// completed `home_prompt_id` before the stop and holds nothing more of it.
    async fn confirm_stopped_turn_is_over(&mut self, home_prompt_id: &str, worker_run_id: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.runtime.unstopped_worker_runs_for_test() > 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the home must take the worker's word that the stopped turn is over"
            );
            let envelope = tokio::select! {
                Some(envelope) = self.priority_rx.recv() => envelope,
                () = tokio::time::sleep(std::time::Duration::from_millis(20)) => continue,
            };
            let (request_id, request) = self.read_peer_request(envelope);
            match request {
                RelayPeerRequest::Ping { value } => self.answer_ping(request_id, value).await,
                RelayPeerRequest::CancelLeasedPrompt {
                    home_prompt_id: asked,
                    ..
                } => {
                    assert_eq!(asked, home_prompt_id);
                    self.no_active_prompt(request_id).await;
                }
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    home_prompt_id: asked,
                    execution_lease_id,
                    ..
                } => {
                    assert_eq!(asked, home_prompt_id);
                    let receipt = crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: asked,
                        worker_provider_run_id: worker_run_id.to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
                        target_home_prompt_id: None,
                        execution_lease_id: Some(execution_lease_id),
                    };
                    self.respond(
                        request_id,
                        RelayPeerResponse::LeasedPromptReceiptQueried {
                            receipt: Some(receipt),
                        },
                    )
                    .await;
                }
                RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                    self.respond(
                        request_id,
                        RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            event: None,
                            projection_sequence: None,
                        },
                    )
                    .await;
                }
                other => panic!("unexpected worker request about a stopped turn: {other:?}"),
            }
        }
    }

    fn parent_of(&self, agent: &str) -> Option<String> {
        let agent = self.runtime.owned.agent_store.get_agent(agent).unwrap();
        agent.parent_agent_id().map(str::to_owned)
    }
}

/// Row 363: the parent edge is saved before the worker hears the moved team's new limits, so a
/// move whose worker update fails is placed again. That retry finds the agent under the new
/// parent already, and still hands the owner-stopped agent over: its held message runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_move_of_a_stopped_agent_runs_its_held_message_once_the_worker_applies_it() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (high, low) = (tree.high.clone(), tree.low.clone());
    let state = stop_with_held_message(&tree, &high);

    // The worker is unreachable: the edge is saved, the limits are not applied.
    let placement = tree.spawn_placement(&high, Some(&low));
    let (request_id, ..) = tree.next_request().await;
    tree.worker_unreachable(request_id).await;
    assert!(
        placement.await.unwrap().is_err(),
        "the worker did not apply the limits"
    );
    assert_eq!(tree.parent_of(&high), Some(low.clone()));
    assert_eq!(
        state(),
        (true, false),
        "held until the new limits are applied"
    );

    tree.worker_back().await;
    tree.place(&high, &low).await;
    assert_eq!(
        state(),
        (false, true),
        "the retried move finishes the handover: the held message runs"
    );
}

/// Row 363: a stopped agent's move waits on the worker when the agent is detached to be a
/// root. Nobody takes it up any more, so when that first move ends the Stop stays and so does
/// the held message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detaching_an_agent_whose_move_waits_on_the_worker_keeps_the_owners_stop() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (high, low) = (tree.high.clone(), tree.low.clone());
    let state = stop_with_held_message(&tree, &high);
    let first = tree.spawn_placement(&high, Some(&low));
    let waiting = tree.next_request().await;

    let detach = tree.spawn_placement(&high, None);
    tree.answer_worker(detach).await;
    tree.answer(waiting).await;
    tree.answer_worker(first).await;

    assert_eq!(tree.parent_of(&high), None);
    assert_eq!(
        state(),
        (true, false),
        "the detached agent keeps the owner's Stop and its message stays held"
    );
}

/// Review P1 on #1855: the owner Stops the agent again while its move waits on the worker.
/// That Stop is accepted, so when the worker applies the move the agent stays stopped and its
/// message stays held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_owners_stop_during_a_pending_move_keeps_the_agent_stopped() {
    use crate::durable_state::agent_lifecycle::Operation;
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (high, low) = (tree.high.clone(), tree.low.clone());
    let state = stop_with_held_message(&tree, &high);
    let first = tree.spawn_placement(&high, Some(&low));
    let waiting = tree.next_request().await;

    let store = tree.runtime.owned.durable_state_store.clone();
    let handing_over = store
        .agent_tasks(Some(&tree.room), Some(&high))
        .unwrap()
        .last()
        .cloned()
        .expect("the stopped task");
    assert!(
        handing_over.handing_over(),
        "the move holds the Stop for the handover"
    );
    store
        .agent_lifecycle(Operation::CancelTask {
            task: handing_over.task_id.clone(),
            owner: USER.into(),
            revision: handing_over.revision,
        })
        .expect("the owner's Stop is accepted");

    tree.answer(waiting).await;
    tree.answer_worker(first).await;
    assert_eq!(tree.parent_of(&high), Some(low.clone()));
    assert_eq!(
        state(),
        (true, false),
        "the owner's later Stop stands: the agent stays stopped and its message held"
    );
}

/// Review P1 & P2 on #1855: the worker reports that the owner's first Stop already settled while
/// the move waits on the worker. Exercising the worker's real settled cancellation response clears
/// the old delivered leased prompt while keeping the handover, so once the worker applies the new
/// limits the held urgent message starts a fresh turn rather than steering the old prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settled_first_stop_during_a_pending_move_keeps_the_handover() {
    use crate::durable_state::agent_lifecycle::{AgentTaskExecution, Operation, Outcome};

    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (child, low) = (tree.child.clone(), tree.low.clone());
    let worker_run_id = "worker-run-settled-handover";
    let old_prompt_id = "delivered-leased-prompt";
    let leased_agent_id = format!("leased-{child}");

    // Start with a real delivered leased prompt on `child` and its corresponding task.
    {
        let mut app = tree.app.lock().await;
        let mut binding = app
            .agents()
            .get_agent(&child)
            .unwrap()
            .remote_execution()
            .unwrap()
            .clone();
        binding.active_worker_provider_run_id = Some(worker_run_id.to_string());
        app.agents().bind_remote_execution(&child, binding).unwrap();
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(
                &tree.room,
                crate::session::PromptQueueItem::new(
                    old_prompt_id,
                    &tree.attachment,
                    &child,
                    "running leased turn",
                    crate::session::PromptStatus::Queued,
                ),
                false,
            )
            .unwrap()
        else {
            panic!("delivered leased prompt should start active");
        };
        app.mark_active_prompt_delivery(
            &tree.room,
            &child,
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker_run_id.to_string()),
            None,
        )
        .unwrap();
    }
    let store = tree.runtime.owned.durable_state_store.clone();
    let Outcome::Task(running) = store
        .agent_lifecycle(Operation::Begin {
            owner: USER.into(),
            room: tree.room.clone(),
            agent: child.clone(),
            prompt: old_prompt_id.into(),
            run: Some(worker_run_id.into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap()
    else {
        panic!("begin returns the task");
    };

    // Owner issues the first Stop, sending CancelLeasedPrompt to the worker, and an urgent
    // message arrives while the agent is stopped.
    store
        .agent_lifecycle(Operation::CancelTask {
            task: running.task_id.clone(),
            owner: USER.into(),
            revision: running.revision,
        })
        .unwrap();
    let cancel = tokio::spawn({
        let runtime = tree.runtime.clone();
        let room = tree.room.clone();
        let agent = child.clone();
        let attachment = tree.attachment.clone();
        async move {
            runtime
                .cancel_remote_agent_prompt_if_remote(&room, &agent, &attachment, None, None)
                .await
        }
    });
    let (cancel_request_id, cancel_request) = tree.next_peer_request().await;
    assert!(
        matches!(
            cancel_request,
            RelayPeerRequest::CancelLeasedPrompt {
                leased_agent_id: ref req_agent,
                home_prompt_id: ref req_prompt,
                worker_provider_run_id: ref req_run,
            } if req_agent == &leased_agent_id
                && req_prompt == old_prompt_id
                && req_run == worker_run_id
        ),
        "expected CancelLeasedPrompt for the delivered leased prompt, got {cancel_request:?}"
    );

    let mut message = crate::durable_state::agent_lifecycle::occurrence(
        &tree.room,
        &child,
        "old-parent",
        "held-urgent",
        "message",
        serde_json::json!({"message": "carry on"}),
    );
    message.urgent = true;
    let Outcome::Event(held) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!("event");
    };

    // Move `child` under `low`; placement holds waiting for the worker to apply the new limits.
    let mut placement = tree.spawn_placement(&child, Some(&low));
    let waiting = match tree.next_peer_request().await {
        (
            request_id,
            RelayPeerRequest::UpdateLeasedAgentConfig {
                leased_agent_id,
                execution_mode,
                permission_level,
            },
        ) => (
            request_id,
            leased_agent_id,
            execution_mode,
            permission_level,
        ),
        (_, other) => panic!("expected UpdateLeasedAgentConfig during placement, got {other:?}"),
    };

    let handing_over = store
        .agent_tasks(Some(&tree.room), Some(&child))
        .unwrap()
        .last()
        .cloned()
        .expect("the stopped task");
    assert!(handing_over.handing_over());

    // While placement is waiting, the worker answers the first cancellation as already settled.
    tree.no_active_prompt(cancel_request_id).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), cancel)
        .await
        .expect("settled cancellation response should complete promptly")
        .unwrap()
        .expect("settled cancellation should succeed")
        .expect("remote cancellation should be handled");

    let active_prompt = |tree: &LeasedTree| {
        let session = tree
            .runtime
            .owned
            .session_store
            .get_session(&tree.room)
            .unwrap();
        tree.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &child)
    };
    assert!(
        active_prompt(&tree).is_none(),
        "the worker's settled response must clear the old delivered leased prompt"
    );
    assert!(
        store
            .agent_tasks(Some(&tree.room), Some(&child))
            .unwrap()
            .last()
            .is_some_and(AgentTaskExecution::handing_over),
        "the settled cancellation response must preserve the pending handover"
    );

    tree.confirm_stopped_turn_is_over(old_prompt_id, worker_run_id)
        .await;

    // Let the worker apply the new limits for the moved subtree.
    tree.answer(waiting).await;
    // The worker submission can race placement completion. Both can also race the last
    // projection drain: the lifecycle sweep and immediate settlement may both have asked
    // about the stopped run before either one discharged the stop.
    let mut placed = false;
    let mut submitted_fresh_turn = None;
    while !placed || submitted_fresh_turn.is_none() {
        let (request_id, request) = if placed {
            tree.next_peer_request().await
        } else {
            tokio::select! {
                result = &mut placement => {
                    result.unwrap().unwrap();
                    placed = true;
                    continue;
                }
                envelope = tree.priority_rx.recv() => tree.read_peer_request(envelope.unwrap()),
            }
        };
        match request {
            RelayPeerRequest::Ping { value } => tree.answer_ping(request_id, value).await,
            RelayPeerRequest::UpdateLeasedAgentConfig {
                leased_agent_id,
                execution_mode,
                permission_level,
            } if !placed => {
                tree.answer((
                    request_id,
                    leased_agent_id,
                    execution_mode,
                    permission_level,
                ))
                .await;
            }
            RelayPeerRequest::DrainLeasedRuntimeProjection {
                leased_agent_id: req_agent,
                provider_run_id,
                pump_output: true,
                acknowledged_projection_sequence: 0,
            } if req_agent == leased_agent_id && provider_run_id == worker_run_id => {
                tree.respond(
                    request_id,
                    RelayPeerResponse::LeasedRuntimeProjectionDrained {
                        event: None,
                        projection_sequence: None,
                    },
                )
                .await;
            }
            RelayPeerRequest::SubmitLeasedPrompt {
                leased_agent_id: req_agent,
                prompt,
                ..
            } if req_agent == leased_agent_id && submitted_fresh_turn.is_none() => {
                submitted_fresh_turn = Some(prompt);
            }
            other => panic!("unexpected worker request during handover: {other:?}"),
        }
    }

    assert_eq!(tree.parent_of(&child), Some(low.clone()));
    let stopped = store
        .agent_tasks(Some(&tree.room), Some(&child))
        .unwrap()
        .last()
        .is_some_and(AgentTaskExecution::stopped_by_owner);
    assert!(!stopped, "the applied move lifts the owner's Stop");

    let delivered_event = store
        .agent_inbox(&tree.room, &child, 0)
        .unwrap()
        .into_iter()
        .find(|e| e.sequence == held.sequence)
        .expect("the held urgent message remains in the inbox");
    let fresh_prompt_id = delivered_event
        .prompt_id
        .clone()
        .expect("the held urgent message must be delivered once the handover finishes");
    assert_ne!(
        fresh_prompt_id, old_prompt_id,
        "the held urgent message must start a new prompt, not reuse the cancelled one"
    );
    assert_eq!(
        delivered_event.target_prompt_id, None,
        "the held urgent message must start a fresh turn instead of steering the old prompt"
    );
    assert_eq!(
        active_prompt(&tree).as_ref().map(|p| p.id()),
        Some(fresh_prompt_id.as_str()),
        "the held urgent message becomes the active prompt of the fresh turn"
    );

    let submitted_prompt = submitted_fresh_turn
        .expect("the worker receives a fresh SubmitLeasedPrompt for the held urgent message");
    assert!(
        submitted_prompt.contains("carry on"),
        "expected the fresh SubmitLeasedPrompt to carry the held urgent message, got {submitted_prompt:?}"
    );
}

/// Row 363: the same move is placed again while the first request waits on the worker. The
/// retry's worker update fails, the first one's succeeds: that request finishes the handover
/// both share, and the held message runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_that_reaches_the_worker_finishes_the_handover_a_failed_concurrent_retry_shares() {
    let mut tree = leased_tree(Mode::Build, Level::Yolo).await;
    let (high, low) = (tree.high.clone(), tree.low.clone());
    let state = stop_with_held_message(&tree, &high);
    let first = tree.spawn_placement(&high, Some(&low));
    let waiting = tree.next_request().await;

    let retry = tree.spawn_placement(&high, Some(&low));
    let (retry_request, ..) = tree.next_request().await;
    tree.worker_unreachable(retry_request).await;
    assert!(retry.await.unwrap().is_err(), "the retry's update failed");
    tree.worker_back().await;
    tree.answer(waiting).await;
    tree.answer_worker(first).await;

    assert_eq!(
        state(),
        (false, true),
        "the move the worker applied takes the agent up: the held message runs"
    );
}
