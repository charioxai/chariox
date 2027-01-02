//! Peers across rooms of one owner on one kernel: message and reply, steer and cancel, never a
//! card answer. Sub-agent trees keep their own rules.
use super::*;
use crate::provider::AgentPermissionLevel;

mod batch;
mod control;
mod kernels;
mod kernels_sender;
mod messages;
mod queued;

/// Room `home` holds the sender; room `peer_room` holds an ordinary agent and its hidden
/// sub-agent; `foreign_room` belongs to another owner.
struct Rooms {
    app: Arc<Mutex<DaemonApp>>,
    router: CommandRouter,
    home: String,
    sender: crate::agent::AgentInstance,
    sender_token: String,
    sender_prompt: String,
    peer_room: String,
    peer: crate::agent::AgentInstance,
    hidden: crate::agent::AgentInstance,
    foreign_room: String,
    foreign: crate::agent::AgentInstance,
}

fn create_room(app: &mut DaemonApp, name: &str, owner: Option<&str>) -> String {
    let directory = std::env::temp_dir();
    let directory = directory.to_string_lossy();
    let mut request =
        CreateSessionRequest::new(directory.as_ref(), directory.as_ref()).with_alias(name);
    if let Some(owner) = owner {
        request = request.with_owner_user_id(owner);
    }
    let (room, _) = crate::app::KernelSessionService::new(app)
        .create_session(request)
        .expect("room should create");
    room.id().to_string()
}

fn spawn_with_level(
    app: &mut DaemonApp,
    room: &str,
    alias: &str,
    level: AgentPermissionLevel,
) -> crate::agent::AgentInstance {
    crate::app::KernelSessionService::new(app)
        .spawn_agent(
            CreateAgentRequest::new(room, "dev-stub")
                .with_alias(alias)
                .with_permission_level_override(level),
        )
        .expect("agent should spawn")
}

/// Starts a running turn for `agent` and returns its runtime MCP token and prompt id.
fn running_turn(app: &mut DaemonApp, room: &str, agent: &str) -> (String, String) {
    let run = launch_test_provider(app, room, agent, "dev-stub", "dev-stub", "model");
    let prompt = app
        .sessions()
        .get_session(room)
        .unwrap()
        .active_prompt_for_agent(agent)
        .expect("the agent turn is running")
        .id()
        .to_string();
    (
        run.runtime_mcp_auth_token()
            .expect("runtime MCP auth")
            .to_string(),
        prompt,
    )
}

impl Rooms {
    fn new(sender_level: AgentPermissionLevel, peer_level: AgentPermissionLevel) -> Self {
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let home = create_room(&mut app, "peer-home", None);
        let peer_room = create_room(&mut app, "peer-other", None);
        let foreign_room = create_room(&mut app, "peer-foreign", Some("another-owner"));
        let sender = spawn_with_level(&mut app, &home, "sender", sender_level);
        let peer = spawn_with_level(&mut app, &peer_room, "peer", peer_level);
        running_turn(&mut app, &peer_room, peer.id());
        let hidden = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(&peer_room, "dev-stub")
                    .with_alias("hidden")
                    .with_parent_agent_id(peer.id()),
            )
            .expect("sub-agent should spawn");
        let foreign = spawn_with_level(
            &mut app,
            &foreign_room,
            "foreign",
            AgentPermissionLevel::Required,
        );
        let (sender_token, sender_prompt) = running_turn(&mut app, &home, sender.id());
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(app.clone(), 4);
        Self {
            app,
            router,
            home,
            sender,
            sender_token,
            sender_prompt,
            peer_room,
            peer,
            hidden,
            foreign_room,
            foreign,
        }
    }

    async fn use_receipt_provider(&self, provider: &str) {
        let app = self.app.lock().await;
        let old = app
            .providers()
            .get_run_for_agent(&self.peer_room, self.peer.id())
            .unwrap();
        let request = crate::provider::LaunchProviderRequest::new(
            &self.peer_room,
            "dev-stub",
            provider,
            "default",
            "model",
        )
        .with_agent_id(self.peer.id());
        let mut run = crate::provider::RuntimeProviderRun::new(
            old.id(),
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "receipt-held".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test".into()),
            },
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());
        app.update_provider_run_projection(run);
    }

    async fn inline_message_row(
        &self,
        sequence: u64,
    ) -> (crate::durable_state::agent_lifecycle::InboxEvent, bool) {
        self.app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox_event(sequence)
            .unwrap()
            .unwrap()
    }

    async fn wait_for_message_state(&self, sequence: u64, state: &str) {
        let settled = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                // Router fixtures have no daemon loop to reap the provider's real result.
                self.app.lock().await.reap_structured_prompt_jobs();
                if self.inline_message_row(sequence).await.0.state == state {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            settled.is_ok(),
            "message {sequence} expected {state}, actual {:?}",
            self.inline_message_row(sequence).await.0
        );
    }

    async fn send(&self, args: serde_json::Value) -> Result<serde_json::Value, DaemonError> {
        let mut args = args;
        args["origin_prompt_id"] = self.sender_prompt.clone().into();
        let result = self
            .router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &self.sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                args,
            )
            .await?;
        assert!(result.ok, "{}", result.payload);
        Ok(result.payload)
    }

    /// The sender promotes a message it queued.
    async fn promote(&self, message_id: &str) -> serde_json::Value {
        let result = self
            .router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &self.sender_token,
                crate::transport::runtime_tools::PROMOTE_AGENT_MESSAGE_TOOL,
                serde_json::json!({ "message_id": message_id }),
            )
            .await
            .expect("promotion answers");
        assert!(result.ok, "{}", result.payload);
        result.payload
    }

    async fn room_command(
        &self,
        token: &str,
        command: String,
    ) -> crate::transport::runtime_tools::RuntimeToolResult {
        self.router
            .dispatch_authenticated_runtime_tool_call(
                token,
                "chariox.room.run_command",
                serde_json::json!({ "command": command }),
            )
            .await
            .expect("room command answers")
    }

    async fn turn_running(&self, room: &str, agent: &str) -> bool {
        self.app
            .lock()
            .await
            .sessions()
            .get_session(room)
            .unwrap()
            .active_prompt_for_agent(agent)
            .is_some_and(|prompt| prompt.status() == PromptStatus::Running)
    }

    /// Whether the kernel started a turn for the agent's first inbox message, the way it does
    /// for an agent that is free to take it; a stopped agent keeps the message undelivered. The
    /// stub provider cannot finish that turn, so its task is the evidence.
    async fn message_was_delivered(&self, room: &str, agent: &str) -> bool {
        let message = self
            .inbox(room, agent)
            .await
            .pop()
            .expect("the message is in the inbox");
        let prompt = format!("agent-event-{agent}-{}", message.sequence);
        self.app
            .lock()
            .await
            .durable_state_store()
            .agent_tasks(Some(room), Some(agent))
            .unwrap()
            .iter()
            .any(|task| task.prompt_id == prompt)
    }

    async fn wait_for_message_delivery(&self, room: &str, agent: &str) -> bool {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !self.message_was_delivered(room, agent).await {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    }

    // The abort task may have settled the turn before the fixture gets here.
    async fn settle_cancelled_turn(&self) {
        match self
            .router
            .runtime_state
            .end_agent_turn_for_tests(&self.peer_room, self.peer.id(), true)
            .await
        {
            Ok(()) | Err(DaemonError::NoActivePrompt { .. }) => {}
            Err(error) => panic!("the cancelled turn settles: {error}"),
        }
    }

    /// The owner's Stop on `agent`'s running turn, left in flight: the provider abort is not
    /// dispatched, so the prompt stays cancelling until the turn is settled.
    async fn owner_stop(&self, room: &str, agent: &str) {
        let attach = LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
            session_id: room.to_string(),
            client_id: "owner-client".into(),
            capability_level: ClientCapabilityLevel::InteractiveStructured,
        });
        let command = KernelCommand::from_local_request("owner-attach", None, None, &attach);
        let LocalDaemonResponse::SessionAttached { attachment } =
            self.router.dispatch(command, attach).await.unwrap()
        else {
            panic!("expected an attachment")
        };
        self.router
            .runtime_state
            .cancel_agent_prompt_with_external_authority(room, agent, attachment.id(), None)
            .await
            .expect("the owner's Stop begins");
    }

    /// Parks the agent's task on a timer and ends its provider turn: the state a task is in after
    /// `events.yield`, with no active prompt.
    async fn park_task(&self, room: &str, agent: &str) {
        self.park_on_timer(room, agent).await;
        self.router
            .runtime_state
            .end_agent_turn_for_tests(room, agent, false)
            .await
            .expect("the parked turn ends");
    }

    /// Gives the agent's last task a timer to wait on, as `events.yield` does: the task is parked and
    /// something will wake the agent. The provider turn, if any, is left as it is.
    async fn park_on_timer(&self, room: &str, agent: &str) {
        let task = self.last_task(room, agent).await;
        let now = crate::session::unix_epoch_ms();
        let wake: crate::durable_state::agent_lifecycle::AgentWake =
            serde_json::from_value(serde_json::json!({
                "id": "timer-parked", "task_id": task.task_id, "room_id": room, "agent_id": agent,
                "registration_id": "completion-timer-parked", "kind": "timer",
                "label": "wait for review", "state": "scheduled", "created_at_ms": now,
                "verified_at_ms": null, "next_due_ms": now + 3_600_000, "interval_ms": null,
                "command": [], "match_text": null, "matched_at_ms": null, "pid": null,
                "exit_code": null, "fire_count": 0, "missed_fires": 0,
                "last_fired_at_ms": null, "last_sequence": null, "last_delivery": null,
                "last_delivered_at_ms": null, "last_acknowledged_at_ms": null,
                "alerted_sequence": null
            }))
            .unwrap();
        {
            use crate::durable_state::agent_lifecycle::Operation;
            let app = self.app.lock().await;
            let store = app.durable_state_store();
            store
                .agent_lifecycle(Operation::CreateWake {
                    task: task.task_id.clone(),
                    prompt: task.prompt_id.clone(),
                    wake,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.task_id.clone(),
                    prompt: task.prompt_id.clone(),
                    registrations: vec!["completion-timer-parked".into()],
                    cursor: 0,
                    deadline: Some(now + 3_600_000),
                    reason: "Waiting for review".into(),
                    now,
                })
                .unwrap_or_else(|error| panic!("{error:?}: {:?}", task.obligations));
        }
    }

    async fn last_task(
        &self,
        room: &str,
        agent: &str,
    ) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        self.app
            .lock()
            .await
            .durable_state_store()
            .agent_tasks(Some(room), Some(agent))
            .unwrap()
            .pop()
            .expect("the agent has a task")
    }

    async fn inbox(
        &self,
        room: &str,
        agent: &str,
    ) -> Vec<crate::durable_state::agent_lifecycle::InboxEvent> {
        self.app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(room, agent, 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "message")
            .collect()
    }
}

fn run_peer_test<F, Fut>(name: &'static str, test: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .expect("peer test runtime should build")
                .block_on(test());
        })
        .expect("peer test thread should spawn")
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

#[test]
fn owner_runtime_requests_keep_cross_room_management_and_spawn_parentage() {
    run_peer_test("owner-runtime-cross-room-management", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let target = {
            let mut app = rooms.app.lock().await;
            spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "managed",
                AgentPermissionLevel::Yolo,
            )
        };
        let mut failures = Vec::new();
        for request in [
            serde_json::json!({"AliasAgent":{"session_id":rooms.peer_room,"agent_id":target.id(),"alias":"renamed"}}),
            serde_json::json!({"UpdateAgentProfile":{"session_id":rooms.peer_room,"agent_id":target.id(),"model":"managed-model"}}),
            serde_json::json!({"UpdateAgentSubstitutes":{"session_id":rooms.peer_room,"agent_id":target.id(),"action":{"SetTimeout":{"timeout_ms":12000}}}}),
        ] {
            let result = rooms
                .router
                .dispatch_authenticated_runtime_tool_call(
                    &rooms.sender_token,
                    "chariox_kernel_request",
                    serde_json::json!({"request":request}),
                )
                .await;
            if !result.as_ref().is_ok_and(|result| result.ok) {
                failures.push(format!("{request}: {result:?}"));
            }
        }
        for request in [
            serde_json::json!({"AliasAgent":{"session_id":rooms.foreign_room,"agent_id":rooms.foreign.id(),"alias":"foreign-renamed"}}),
            serde_json::json!({"UpdateAgentProfile":{"session_id":rooms.foreign_room,"agent_id":rooms.foreign.id(),"model":"managed-model"}}),
            serde_json::json!({"UpdateAgentSubstitutes":{"session_id":rooms.foreign_room,"agent_id":rooms.foreign.id(),"action":{"SetTimeout":{"timeout_ms":12000}}}}),
        ] {
            let result = rooms
                .router
                .dispatch_authenticated_runtime_tool_call(
                    &rooms.sender_token,
                    "chariox_kernel_request",
                    serde_json::json!({"request":request}),
                )
                .await;
            assert!(
                !result.as_ref().is_ok_and(|result| result.ok),
                "another owner's Room was changed: {result:?}"
            );
        }
        assert!(
            failures.is_empty(),
            "admitted cross-Room operations failed: {failures:#?}"
        );
        for request in [
            serde_json::json!({"SpawnAgent":{"session_id":rooms.home,"provider":"dev-stub","alias":"single-child"}}),
            serde_json::json!({"SpawnAgents":{"session_id":rooms.home,"agents":[{"provider":"dev-stub","alias":"batch-child"}]}}),
        ] {
            let result = rooms
                .router
                .dispatch_authenticated_runtime_tool_call(
                    &rooms.sender_token,
                    "chariox_kernel_request",
                    serde_json::json!({"request":request}),
                )
                .await
                .expect("owner spawn answers");
            assert!(result.ok, "{result:?}");
            let spawned = serde_json::from_value::<LocalDaemonResponse>(result.payload)
                .expect("typed spawn response");
            let children = match spawned {
                LocalDaemonResponse::AgentSpawned { agent, .. } => vec![agent],
                LocalDaemonResponse::AgentsSpawned { agents, .. } => agents,
                other => panic!("expected spawned children: {other:?}"),
            };
            assert_eq!(children.len(), 1);
            assert_eq!(children[0].parent_agent_id(), Some(rooms.sender.id()));
        }
        let peer_agents = rooms.router.runtime_state.session_agents(&rooms.peer_room);
        let managed = peer_agents
            .iter()
            .find(|agent| agent.id() == target.id())
            .unwrap();
        assert_eq!(managed.alias(), Some("renamed"));
        assert_eq!(managed.model(), Some("managed-model"));
        assert_eq!(managed.substitution_timeout_ms(), Some(12000));
        assert_eq!(managed.parent_agent_id(), None);
    });
}

/// Row 2823: beyond its Room an owner's agent does what the owner can, up to its own authority. One
/// with a limit neither moves a stronger agent nor starts agents without one through a workflow, and
/// another owner's Room stays closed to every one of them.
#[test]
fn row_2823_an_owners_agent_works_in_another_room_up_to_its_own_authority() {
    run_peer_test("row-2823-other-room-authority", || async {
        for level in [AgentPermissionLevel::Yolo, AgentPermissionLevel::Required] {
            let rooms = Rooms::new(level, AgentPermissionLevel::Yolo);
            let rooms = &rooms;
            let call = |request: serde_json::Value| async move {
                rooms
                    .router
                    .dispatch_authenticated_runtime_tool_call(
                        &rooms.sender_token,
                        "chariox_kernel_request",
                        serde_json::json!({ "request": request }),
                    )
                    .await
                    .is_ok_and(|result| result.ok)
            };
            let hide = |room: &str, agent: &str| serde_json::json!({ "HideAgent": { "session_id": room, "agent_id": agent, "hidden": true } });
            let flow = |room: &str| serde_json::json!({ "CreateWorkflow": { "session_id": room } });
            let focus = |room: &str, agent: &str| serde_json::json!({ "FocusAgent": { "session_id": room, "agent_id": agent } });
            assert!(
                call(focus(&rooms.peer_room, rooms.peer.id())).await,
                "{level:?}: the focus of the owner's other Room"
            );
            let unlimited = level == AgentPermissionLevel::Yolo;
            assert_eq!(
                call(hide(&rooms.peer_room, rooms.peer.id())).await,
                unlimited,
                "{level:?}: hiding an agent without a limit"
            );
            assert!(
                call(flow(&rooms.peer_room)).await,
                "{level:?}: a workflow of the owner's other Room"
            );
            let app: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
                "GrantAgentExtension": {
                    "workspace_id": null, "agent_ref": rooms.peer.id(), "kind": "app", "name": "an-app"
                }
            }))
            .unwrap();
            assert_eq!(
                rooms
                    .router
                    .runtime_state
                    .reaches_beyond_its_room(rooms.sender.id(), &app),
                unlimited,
                "{level:?}: an App for an agent without a limit"
            );
            for (request, room) in [
                (
                    focus(&rooms.foreign_room, rooms.foreign.id()),
                    &rooms.foreign_room,
                ),
                (flow(&rooms.foreign_room), &rooms.foreign_room),
                (
                    hide(&rooms.foreign_room, rooms.foreign.id()),
                    &rooms.foreign_room,
                ),
            ] {
                assert!(
                    !call(request).await,
                    "{level:?}: another owner's Room {room}"
                );
            }
            let code: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
                "RunWorkflowRegistryEntry": { "session_id": rooms.peer_room, "name": "any", "prompt": "go" }
            }))
            .unwrap();
            assert_eq!(
                rooms
                    .router
                    .runtime_state
                    .reaches_beyond_its_room(rooms.sender.id(), &code),
                unlimited,
                "{level:?}: a workflow that starts agents"
            );
        }
    });
}

/// Row 2823: a new parent can take the limit off an agent, so an agent with a limit places none in
/// another Room, not even one that has the same limit now because of its parent.
#[test]
fn row_2823_an_agent_with_a_limit_lifts_no_limit_in_another_room() {
    run_peer_test("row-2823-other-room-parent", || async {
        for level in [AgentPermissionLevel::Yolo, AgentPermissionLevel::Required] {
            let rooms = Rooms::new(level, AgentPermissionLevel::Required);
            let hidden = rooms.hidden.id();
            let free = {
                let mut app = rooms.app.lock().await;
                app.agents()
                    .update_agent_config(
                        hidden,
                        None,
                        Some(Some(AgentPermissionLevel::Yolo)),
                        None,
                        None,
                    )
                    .unwrap();
                spawn_with_level(
                    &mut app,
                    &rooms.peer_room,
                    "free",
                    AgentPermissionLevel::Yolo,
                )
            };
            let hide: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
                "HideAgent": { "session_id": rooms.peer_room, "agent_id": hidden, "hidden": true }
            }))
            .unwrap();
            assert!(
                rooms
                    .router
                    .runtime_state
                    .reaches_beyond_its_room(rooms.sender.id(), &hide),
                "{level:?}: its parent limits the agent, so the sender's authority covers it now"
            );
            for parent in [Some(free.id()), None] {
                let placed = rooms
                    .router
                    .dispatch_authenticated_runtime_tool_call(
                        &rooms.sender_token,
                        "chariox_kernel_request",
                        serde_json::json!({ "request": { "SetAgentParent": {
                            "session_id": rooms.peer_room,
                            "agent_id": hidden,
                            "parent_agent_id": parent,
                        }}}),
                    )
                    .await
                    .is_ok_and(|result| result.ok);
                let app = rooms.app.lock().await;
                let now = app.agents().get_agent(hidden).unwrap();
                if level == AgentPermissionLevel::Yolo {
                    assert!(placed, "an agent without a limit, under {parent:?}");
                    assert_eq!(now.parent_agent_id(), parent);
                    let moves = app
                        .durable_state_store()
                        .load_events_by_kind("agent.updated")
                        .unwrap();
                    let last = moves
                        .iter()
                        .rev()
                        .find(|event| event.payload["agent"]["id"] == hidden)
                        .unwrap();
                    assert_eq!(
                        last.payload["moved_by"],
                        rooms.sender.id(),
                        "the history names the agent that moved it"
                    );
                } else {
                    assert!(!placed, "an agent with a limit, under {parent:?}");
                    assert_eq!(now.parent_agent_id(), Some(rooms.peer.id()));
                }
            }
        }
    });
}

/// Row 1189: an owner's agent reads what another of the owner's agents did in another Room,
/// through its kernel request entry, so a coordinator can read a stuck lane's last output
/// before it cancels the turn. Another owner's Room stays closed.
#[test]
fn an_owners_agent_reads_another_rooms_agent_transcript_and_not_another_owners() {
    run_peer_test("owner-agent-cross-room-transcript", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let call = |request: serde_json::Value| {
            let rooms = &rooms;
            async move {
                rooms
                    .router
                    .dispatch_authenticated_runtime_tool_call(
                        &rooms.sender_token,
                        "chariox_kernel_request",
                        serde_json::json!({ "request": request }),
                    )
                    .await
            }
        };
        let peek = call(serde_json::json!({"PeekAgentTranscript":{"session_id":rooms.peer_room,"agent_id":rooms.peer.id()}})).await;
        assert!(
            peek.as_ref().is_ok_and(|result| result.ok),
            "the owner's agent could not peek another Room's agent: {peek:?}"
        );
        let peeked = serde_json::from_value::<LocalDaemonResponse>(peek.unwrap().payload)
            .expect("typed peek response");
        assert!(
            matches!(peeked, LocalDaemonResponse::AgentTranscriptPeek { .. }),
            "{peeked:?}"
        );
        // An entry that does not exist is answered by the reader, not refused at the Room.
        let read = call(serde_json::json!({"ReadAgentTranscriptEntry":{"session_id":rooms.peer_room,"agent_id":rooms.peer.id(),"entry_id":"no-such-entry"}})).await;
        assert!(
            !format!("{read:?}").contains("outside the caller room"),
            "the read was refused at the Room: {read:?}"
        );
        for request in [
            serde_json::json!({"PeekAgentTranscript":{"session_id":rooms.foreign_room,"agent_id":rooms.foreign.id()}}),
            serde_json::json!({"ReadAgentTranscriptEntry":{"session_id":rooms.foreign_room,"agent_id":rooms.foreign.id(),"entry_id":"no-such-entry"}}),
        ] {
            let result = call(request.clone()).await;
            assert!(
                !result.as_ref().is_ok_and(|result| result.ok),
                "another owner's agent was read: {request} -> {result:?}"
            );
        }
    });
}
