use super::*;
use base64::Engine as _;

struct AgentRoom {
    session_id: String,
    owner_user_id: String,
    workspace: std::path::PathBuf,
    agent_id: String,
    run_id: String,
    attachment_id: String,
    credential: String,
}

struct AgentCliKernel {
    app: Arc<Mutex<DaemonApp>>,
    router: Arc<CommandRouter>,
    address: std::net::SocketAddr,
    shutdown: oneshot::Sender<()>,
    server: JoinHandle<Result<(), DaemonError>>,
    rooms: Vec<AgentRoom>,
    _worktree: crate::test_support::TestWorktree,
}

impl AgentCliKernel {
    fn start() -> Self {
        Self::start_with(true)
    }

    fn start_with(room_agent_tools: bool) -> Self {
        let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mcp_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = daemon_config_for_runtime_mcp_listener(&mcp_listener);
        config.kernel_websocket_port = address.port();
        config.room_agent_tools = room_agent_tools;
        let mut app = DaemonApp::bootstrap(config).unwrap();

        let worktree = crate::test_support::TestWorktree::new("agent-cli-rooms");
        let mut rooms = Vec::new();
        for model in ["terminal-echo-a", "terminal-echo-b"] {
            let (session, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(worktree.session_request())
                .unwrap();
            let attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    session.id(),
                    format!("agent-cli-{model}"),
                    crate::attachment::ClientCapabilityLevel::InteractiveStructured,
                ))
                .unwrap();
            let run = app
                .launch_provider(
                    crate::provider::LaunchProviderRequest::new(
                        session.id(),
                        "dev-stub",
                        "dev-stub",
                        "default",
                        model,
                    )
                    .with_agent_id(agent.id()),
                )
                .unwrap();
            let environment = run.process_environment();
            assert!(!environment.contains_key("CHARIOX_KERNEL_LOCAL_AUTH_TOKEN"));
            assert!(!environment.contains_key("CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE"));
            let credential = environment
                .get("CHARIOX_AGENT_CLI_TOKEN")
                .expect("agent provider launch must receive its own CLI credential")
                .clone();
            assert!(!serde_json::to_string(&run).unwrap().contains(&credential));
            rooms.push(AgentRoom {
                session_id: session.id().to_string(),
                owner_user_id: session.owner_user_id().to_string(),
                workspace: session.worktree_id().into(),
                agent_id: agent.id().to_string(),
                run_id: run.id().to_string(),
                attachment_id: attachment.id().to_string(),
                credential,
            });
        }
        assert_ne!(rooms[0].session_id, rooms[1].session_id);
        assert!(
            rooms[0].credential != rooms[1].credential,
            "each agent must get its own credential"
        );

        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
            app.clone(),
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ));
        let (shutdown, shutdown_rx) = oneshot::channel();
        let server = tokio::spawn(run_kernel_websocket_server_with_bound_listeners(
            router.clone(),
            adopt_std_listener(listener, "kernel websocket").unwrap(),
            adopt_std_listener(mcp_listener, "runtime mcp").unwrap(),
            KernelLocalAuth::HostToken(Arc::from("synthetic-controller-auth")),
            async {
                let _ = shutdown_rx.await;
            },
        ));
        Self {
            app,
            router,
            address,
            shutdown,
            server,
            rooms,
            _worktree: worktree,
        }
    }

    fn upgrade(
        &self,
        room: &AgentRoom,
    ) -> tokio_tungstenite::tungstenite::handshake::client::Request {
        self.upgrade_with(&room.credential)
    }

    fn upgrade_with(
        &self,
        credential: &str,
    ) -> tokio_tungstenite::tungstenite::handshake::client::Request {
        let mut request = format!("ws://{}", self.address)
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            AUTHORIZATION,
            format!("Bearer {credential}").parse().unwrap(),
        );
        request
    }

    /// A job running `script` in the Room, opened the way `chariox.jobs.run` opens
    /// an agent's job (`started_by`: the agent and the run that accepted the job) and
    /// a target kernel opens a job another kernel placed on it (no agent of this kernel).
    fn open_job(&self, room: &AgentRoom, started_by: Option<(&str, &str)>, script: &str) -> String {
        self.open_job_for(room, started_by, None, script)
    }

    /// `open_job` for a job that says whose words started it (`for_a_guest`).
    fn open_job_for(
        &self,
        room: &AgentRoom,
        started_by: Option<(&str, &str)>,
        for_a_guest: Option<bool>,
        script: &str,
    ) -> String {
        let state = self.router.runtime_state();
        let execs = state.room_execs();
        let argv = vec!["/bin/sh".to_string(), "-c".into(), script.into()];
        let input = serde_json::json!({"argv": argv, "env": {}, "job_id": "job-agent-cli"})
            .to_string()
            + "\n";
        execs
            .open_enveloped_job_as(
                &room.session_id,
                &room.owner_user_id,
                &room.workspace,
                &argv,
                &crate::local::JobNeeds::default(),
                Some(std::sync::Arc::new(state.clone())),
                started_by.map(|(agent, _)| agent.to_string()),
                started_by.map(|(_, run)| run.to_string()),
                for_a_guest,
                Some(input.into_bytes()),
            )
            .unwrap()
    }

    /// The Room's agent starts a turn on a message that `writer` wrote.
    fn works_on_words_of(&self, room: &AgentRoom, writer: crate::session::PromptWriter) {
        let state = self.router.runtime_state();
        let session = state
            .owned
            .session_store
            .get_session(&room.session_id)
            .unwrap();
        state
            .owned
            .prompt_state_owner
            .submit_prompt_of_stopped_start(
                &session,
                crate::session::PromptQueueItem::new(
                    "turn-beside-the-job",
                    "owner-terminal-attachment",
                    &room.agent_id,
                    "look at the job",
                    crate::session::PromptStatus::Running,
                ),
            )
            .unwrap();
        state
            .note_someone_writes(&room.session_id, &room.agent_id, Ok((writer, None)))
            .expect("the turn runs");
    }

    /// What the job printed before `JOB_ENV_END`, read as `env` output, and the
    /// output cursor to read on from.
    async fn job_environment(
        &self,
        room: &AgentRoom,
        exec_id: &str,
    ) -> (std::collections::BTreeMap<String, String>, u64) {
        let (printed, cursor) = self.job_printed(room, exec_id, 0).await;
        let environment = printed
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        (environment, cursor)
    }

    /// What the job printed from `cursor` on, up to its next `JOB_ENV_END` line, and the
    /// output cursor after that line's read.
    async fn job_printed(&self, room: &AgentRoom, exec_id: &str, cursor: u64) -> (String, u64) {
        let execs = self.router.runtime_state().room_execs().clone();
        let (mut cursor, mut stdout, mut stderr) = (cursor, Vec::new(), Vec::new());
        timeout(Duration::from_secs(30), async {
            loop {
                let page = execs
                    .read(&room.session_id, exec_id, cursor, Duration::from_secs(5))
                    .await
                    .unwrap();
                for chunk in page.chunks {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(chunk.data_base64)
                        .unwrap();
                    match chunk.stream {
                        crate::room_exec::ExecStream::Stdout => stdout.extend(bytes),
                        crate::room_exec::ExecStream::Stderr => stderr.extend(bytes),
                    }
                }
                cursor = page.next_cursor;
                let text = String::from_utf8_lossy(&stdout).into_owned();
                if let Some((printed, _)) = text.split_once("JOB_ENV_END\n") {
                    return (printed.to_string(), cursor);
                }
                if let Some(outcome) = page.outcome {
                    panic!(
                        "the job ended ({outcome:?}) before printing JOB_ENV_END: {}",
                        String::from_utf8_lossy(&stderr)
                    );
                }
            }
        })
        .await
        .expect("the job printed up to JOB_ENV_END")
    }

    async fn stop(self) {
        let _ = self.shutdown.send(());
        timeout(Duration::from_secs(5), self.server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn request(socket: &mut Socket, mut frame: Value) -> Value {
    let request_id = format!("agent-cli-{:016x}", rand::random::<u64>());
    frame["request_id"] = request_id.clone().into();
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["request_id"] == request_id.as_str() {
                    return frame;
                }
            }
        }
    })
    .await
    .expect("agent CLI request should receive a response")
}

/// Row 1162: an owner's agent acts as the owner's agent from its shell as from its
/// `chariox_kernel_request` tool, so its CLI credential reads the owner's other Rooms;
/// what only the person does stays refused.
#[tokio::test]
async fn agent_cli_credentials_act_as_the_owners_agent() {
    let kernel = AgentCliKernel::start();
    for (room, peer) in [
        (&kernel.rooms[0], &kernel.rooms[1]),
        (&kernel.rooms[1], &kernel.rooms[0]),
    ] {
        let (mut socket, _) = connect_async(kernel.upgrade(room))
            .await
            .expect("agent token is admitted");
        let own = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "GetSessionState": {"session_id": room.session_id},
            }}),
        )
        .await;
        assert!(
            own["error"].is_null(),
            "own Room request denied: {}",
            own["error"]
        );
        let peer_state = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "GetSessionState": {"session_id": peer.session_id},
            }}),
        )
        .await;
        assert!(
            peer_state["error"].is_null(),
            "an owner's agent reads its owner's other Room: {}",
            peer_state["error"]
        );
        let person_only = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "ListMcpServers": {"workspace_id": null},
            }}),
        )
        .await;
        assert_eq!(
            person_only["error"]["code"], "kernel_access_denied",
            "the MCP registry carries credentials, so it stays the person's: {person_only}"
        );
        let peer_deadline = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "GetAgentDeadline": {"session_id": peer.session_id, "agent_id": peer.agent_id},
            }}),
        )
        .await;
        assert!(
            peer_deadline["error"].is_null(),
            "authorized peer deadline denied: {}",
            peer_deadline["error"]
        );
        assert!(peer_deadline["response"].get("AgentDeadline").is_some());
        socket.close(None).await.unwrap();
    }
    kernel.stop().await;
}

#[tokio::test]
async fn agent_cli_credentials_expire_an_idle_subscription_when_the_run_ends() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let (mut socket, _) = connect_async(kernel.upgrade(room)).await.unwrap();
    let subscribed = request(
        &mut socket,
        serde_json::json!({
            "type": "subscribe", "session_id": room.session_id, "attachment_id": room.attachment_id,
        }),
    )
    .await;
    assert_eq!(subscribed["response"]["ok"], true);

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    assert_unauthorized(
        connect_async(kernel.upgrade(room))
            .await
            .expect_err("ended run must fail a fresh handshake"),
    );
    timeout(Duration::from_secs(3), async {
        while let Some(Ok(message)) = socket.next().await {
            if matches!(message, Message::Close(_)) {
                return;
            }
        }
    })
    .await
    .expect("an ended run must lose its idle subscription without another request");
    kernel.stop().await;
}

/// Row 614: a job the agent starts reaches its kernel exactly like the agent's
/// own shell: the run's endpoint and credential are in the job's environment,
/// the kernel admits them, and they stop working when the run ends.
#[tokio::test]
async fn a_job_the_agent_starts_reaches_the_kernel_with_its_runs_credential() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        "env; echo JOB_ENV_END",
    );
    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    assert_eq!(
        environment.get("CHARIOX_KERNEL_URL"),
        Some(&format!("ws://{}", kernel.address))
    );
    let credential = environment
        .get("CHARIOX_AGENT_CLI_TOKEN")
        .expect("the job must receive its agent's CLI credential");
    assert!(
        *credential == room.credential,
        "the job must speak with its agent run's own credential"
    );
    let (mut socket, _) = connect_async(kernel.upgrade_with(credential))
        .await
        .expect("the job's credential is admitted");
    let own = request(
        &mut socket,
        serde_json::json!({"type": "request", "request": {
            "GetSessionState": {"session_id": room.session_id},
        }}),
    )
    .await;
    assert!(
        own["error"].is_null(),
        "own Room request denied: {}",
        own["error"]
    );
    socket.close(None).await.unwrap();

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    assert_unauthorized(
        connect_async(kernel.upgrade_with(credential))
            .await
            .expect_err("the job's credential must end with its agent's run"),
    );
    kernel.stop().await;
}

/// Row 2775: a job acts on the words that started it, whoever writes to its agent meanwhile. Its
/// credential names the job, so the kernel knows which of the agent's processes speaks.
#[tokio::test]
async fn an_agents_job_keeps_acting_on_the_words_that_started_it() {
    use crate::runtime::state::owner_consent::OwnerConsent;
    use crate::session::PromptWriter;
    for (for_a_guest, writes_later, job, agent) in [
        (
            true,
            PromptWriter::Person,
            OwnerConsent::Guest,
            OwnerConsent::OwnerAgentInTurn,
        ),
        (
            false,
            PromptWriter::Guest,
            OwnerConsent::OwnerAgentAutonomous,
            OwnerConsent::Guest,
        ),
    ] {
        let kernel = AgentCliKernel::start();
        let room = &kernel.rooms[0];
        let state = kernel.router.runtime_state();
        let exec_id = kernel.open_job_for(
            room,
            Some((room.agent_id.as_str(), room.run_id.as_str())),
            Some(for_a_guest),
            "env; echo JOB_ENV_END; exec sleep 60",
        );
        let (environment, _) = kernel.job_environment(room, &exec_id).await;
        let credential = &environment["CHARIOX_AGENT_CLI_TOKEN"];
        assert!(
            credential.starts_with(&format!("chx_act_{}.{exec_id}.", room.run_id)),
            "the credential must name the run and the job"
        );
        kernel.works_on_words_of(room, writes_later);
        assert_eq!(state.owner_consent_of_agent(&room.agent_id), agent);

        let live = |credential: &str| {
            crate::runtime_transport::agent_cli::admit(
                &kernel.router,
                &format!("Bearer {credential}"),
            )
            .expect("the credential is admitted")
            .live(&kernel.router)
            .expect("the run is live")
        };
        let consent = |caller: crate::runtime::command::KernelCaller| {
            let mut command = crate::runtime::command::KernelCommand::from_local_request(
                "from-the-job",
                None,
                None,
                &crate::local::LocalDaemonRequest::GetDaemonHealth(
                    crate::local::GetDaemonHealthRequest,
                ),
            );
            command.caller = caller;
            // What a job that this caller opens in turn is stored with.
            (
                state.owner_consent(&command),
                state.job_acts_for_a_guest(&command),
            )
        };
        assert_eq!(
            consent(live(credential).caller()),
            (job, Some(for_a_guest)),
            "the job"
        );
        assert_eq!(
            consent(live(&room.credential).caller()).0,
            agent,
            "its agent's own shell"
        );
        // The way to another machine: a job started on a guest's words is refused at the
        // gateway (`owners_consent_required`), while a job started on the owner's words still
        // reaches other machines even if a guest later writes to the agent.
        let gateway_result = live(credential)
            .gateway_caller(
                &kernel.router,
                Some(&crate::local::LocalDaemonRequest::GetDaemonHealth(
                    crate::local::GetDaemonHealthRequest,
                )),
            )
            .await;
        if for_a_guest {
            let error =
                gateway_result.expect_err("a guest-started job cannot reach other machines");
            assert_eq!(error.code, "owners_consent_required", "{error:?}");
            assert!(
                !state.owners_consent_of(&crate::runtime::kernel_gateway::Origin {
                    grant_id: format!("reach:{}", room.run_id),
                    harness: "claude".into(),
                    background_work: Some(exec_id.clone()),
                })
            );
        } else {
            let forwarded = gateway_result.expect("an owner-started job reaches other machines");
            assert_eq!(consent(forwarded.clone()).0, job, "the job, passed on");
            assert!(
                state.owners_consent_of(&crate::runtime::kernel_gateway::Origin {
                    grant_id: forwarded.caller_id,
                    harness: "claude".into(),
                    background_work: forwarded.background_work,
                })
            );
        }

        // Nobody can take the name off or put another job's there.
        let signature = credential.rsplit_once('.').unwrap().1;
        for forged in [
            format!("chx_act_{}.{signature}", room.run_id),
            format!("chx_act_{}.exec-of-somebody-else.{signature}", room.run_id),
        ] {
            assert_unauthorized(
                connect_async(kernel.upgrade_with(&forged))
                    .await
                    .expect_err("a changed name must be refused"),
            );
        }
        kernel
            .app
            .lock()
            .await
            .end_agent_provider_run(&room.session_id, &room.agent_id)
            .unwrap();
        assert_unauthorized(
            connect_async(kernel.upgrade_with(credential))
                .await
                .expect_err("the job's credential must end with its agent's run"),
        );
        kernel.stop().await;
    }
}

/// Row 2775: a job from before the kernel stored whose words started it keeps today's behaviour:
/// it speaks as its agent, and the kernel counts it.
#[tokio::test]
async fn a_job_without_a_stored_start_speaks_as_its_agent_and_is_counted() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let started_by = Some((room.agent_id.as_str(), room.run_id.as_str()));
    let script = "env; echo JOB_ENV_END; exec sleep 60";
    let execs = kernel.router.runtime_state().room_execs().clone();
    let named = kernel.open_job_for(room, started_by, Some(true), script);
    kernel.job_environment(room, &named).await;
    assert_eq!(execs.running_jobs_of_unknown_start(), 0);
    let unnamed = kernel.open_job(room, started_by, script);
    let (environment, _) = kernel.job_environment(room, &unnamed).await;
    assert!(environment["CHARIOX_AGENT_CLI_TOKEN"] == room.credential);
    assert_eq!(execs.running_jobs_of_unknown_start(), 1);
    execs.close(&room.session_id, &unnamed).unwrap();
    assert_eq!(execs.running_jobs_of_unknown_start(), 0);
    kernel.stop().await;
}

/// Row 614: a job another kernel placed here names no agent of this kernel, so no
/// run credential stands behind it. This kernel signs a credential of the job's own
/// exec with its own key: it admits it while the exec runs, only for the job's
/// Room (with or without Room agent tools), and refuses it, closing its
/// connection, once the exec ended.
#[tokio::test]
async fn a_placed_job_gets_a_credential_of_its_own_exec_for_its_room_while_it_runs() {
    // Not only the Room fences of agents (Room agent tools) hold it to its Room.
    for room_agent_tools in [false, true] {
        let kernel = AgentCliKernel::start_with(room_agent_tools);
        let (room, other) = (&kernel.rooms[0], &kernel.rooms[1]);
        let exec_id = kernel.open_job(room, None, "env; echo JOB_ENV_END; exec sleep 60");
        let (environment, mut cursor) = kernel.job_environment(room, &exec_id).await;
        assert_eq!(
            environment.get("CHARIOX_KERNEL_URL"),
            Some(&format!("ws://{}", kernel.address))
        );
        let credential = environment
            .get("CHARIOX_AGENT_CLI_TOKEN")
            .expect("a placed job must receive a credential of this kernel");
        assert!(
            kernel
                .rooms
                .iter()
                .all(|room| *credential != room.credential),
            "a placed job must not speak with an agent run's credential"
        );
        let (mut socket, _) = connect_async(kernel.upgrade_with(credential))
            .await
            .expect("the placed job's credential is admitted while the job runs");
        let status = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {"RelayStatus": {}}}),
        )
        .await;
        assert!(
            status["error"].is_null(),
            "RelayStatus refused: {}",
            status["error"]
        );
        let own = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "GetSessionState": {"session_id": room.session_id},
            }}),
        )
        .await;
        assert!(
            own["error"].is_null(),
            "own Room request denied: {}",
            own["error"]
        );
        let elsewhere = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "GetSessionState": {"session_id": other.session_id},
            }}),
        )
        .await;
        assert_eq!(
            elsewhere["error"]["code"], "kernel_access_denied",
            "room agent tools {room_agent_tools}: another Room's state: {elsewhere}"
        );
        let by_reference = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "ResolveSession": {"session_ref": other.session_id, "workspace_id": null},
            }}),
        )
        .await;
        assert_eq!(
            by_reference["error"]["code"], "kernel_access_denied",
            "room agent tools {room_agent_tools}: another Room by reference: {by_reference}"
        );
        // Every form of the Room list would show the owner's other Rooms too.
        for listing in [
            serde_json::json!({"ListSessions": null}),
            serde_json::json!({"ListRoomListSessions": {"cursor": null, "limit": null}}),
            serde_json::json!({"GetRoomListSnapshot": null}),
        ] {
            let listed = request(
                &mut socket,
                serde_json::json!({"type": "request", "request": listing}),
            )
            .await;
            assert_eq!(
                listed["error"]["code"], "kernel_access_denied",
                "room agent tools {room_agent_tools}: the Room list as {listing}: {listed}"
            );
        }
        // A recall that names no Room searches every Room's history; one in its Room is its own.
        for recall in [
            serde_json::json!({"QueryRecall": {}}),
            serde_json::json!({"SearchRecall": {"query": "deploy"}}),
            serde_json::json!({"SemanticSearchRecall": {"query": "deploy"}}),
            // Agent mode's Room picks the agent that searches; its candidates span every Room.
            serde_json::json!({"SemanticSearchRecall": {
                "query": "deploy", "mode": "agent", "session_id": room.session_id,
            }}),
            // The same search run directly as an agent utility: its Room picks the agent,
            // its input scopes the candidates (every Room, or the one it names).
            semantic_recall_utility(room, None),
            semantic_recall_utility(room, Some(&other.session_id)),
        ] {
            let recalled = request(
                &mut socket,
                serde_json::json!({"type": "request", "request": recall}),
            )
            .await;
            assert_eq!(
                recalled["error"]["code"], "kernel_access_denied",
                "room agent tools {room_agent_tools}: recall across Rooms as {recall}: {recalled}"
            );
        }
        let own_recall = request(
            &mut socket,
            serde_json::json!({"type": "request", "request": {
                "QueryRecall": {"session_id": room.session_id},
            }}),
        )
        .await;
        assert!(
            own_recall["error"].is_null(),
            "room agent tools {room_agent_tools}: recall in its own Room: {own_recall}"
        );

        let mut forged = credential.clone();
        forged.push('x');
        assert_unauthorized(
            connect_async(kernel.upgrade_with(&forged))
                .await
                .expect_err("a forged job credential must be refused"),
        );

        let execs = kernel.router.runtime_state().room_execs().clone();
        execs.cancel(&room.session_id, &exec_id).unwrap();
        timeout(Duration::from_secs(10), async {
            loop {
                let page = execs
                    .read(&room.session_id, &exec_id, cursor, Duration::from_secs(5))
                    .await
                    .unwrap();
                cursor = page.next_cursor;
                if page.outcome.is_some() {
                    return;
                }
            }
        })
        .await
        .expect("the canceled job ends");
        assert_unauthorized(
            connect_async(kernel.upgrade_with(credential))
                .await
                .expect_err("an ended job's credential must be refused"),
        );
        timeout(Duration::from_secs(3), async {
            while let Some(Ok(message)) = socket.next().await {
                if matches!(message, Message::Close(_)) {
                    return;
                }
            }
        })
        .await
        .expect("an ended job must lose its open connection");
        kernel.stop().await;
    }
}

/// A direct semantic recall utility run by the Room's agent, its candidates scoped to
/// `candidates_room` (every Room when `None`).
fn semantic_recall_utility(room: &AgentRoom, candidates_room: Option<&str>) -> serde_json::Value {
    serde_json::json!({"RunAgentUtility": {
        "session_id": room.session_id,
        "agent_id": room.agent_id,
        "kind": "SemanticRecallSearch",
        "input": {"SemanticRecallSearch": {"query": "deploy", "session_id": candidates_room}},
    }})
}

/// Row 614: a job belongs to the run that accepted it. One that waited to start while
/// its agent's run ended and the agent ran again starts with no credential, never
/// the newer run's: the newer run did not start it.
#[tokio::test]
async fn a_job_that_starts_after_its_run_was_replaced_gets_no_credential() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let replacement = {
        let mut app = kernel.app.lock().await;
        app.end_agent_provider_run(&room.session_id, &room.agent_id)
            .unwrap();
        app.launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &room.session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "terminal-echo-a",
            )
            .with_agent_id(&room.agent_id),
        )
        .unwrap()
    };
    let replacement_credential = replacement
        .process_environment()
        .get("CHARIOX_AGENT_CLI_TOKEN")
        .expect("the replacement run has its own credential")
        .clone();

    // Accepted under the first run, started now that the replacement runs.
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        "env; echo JOB_ENV_END",
    );
    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    assert_eq!(
        environment.get("CHARIOX_KERNEL_JOB").map(String::as_str),
        Some("1")
    );
    assert!(
        environment.get("CHARIOX_AGENT_CLI_TOKEN") != Some(&replacement_credential),
        "a job must never get the credential of a run that did not start it"
    );
    assert!(!environment.contains_key("CHARIOX_AGENT_CLI_TOKEN"));
    assert!(!environment.contains_key("CHARIOX_KERNEL_URL"));

    // A job the replacement run accepts speaks with that run's credential.
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), replacement.id())),
        "env; echo JOB_ENV_END",
    );
    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    assert!(environment.get("CHARIOX_AGENT_CLI_TOKEN") == Some(&replacement_credential));
    kernel.stop().await;
}

/// Row 614: an agent's job has what the agent's shell has for `chariox`: besides the
/// endpoint and credential, the command (`CHARIOX_CLI`) and the local access socket
/// (`CHARIOX_DAEMON_SOCKET`) that `chariox access` uses, reachable inside the job.
#[tokio::test]
async fn an_agents_job_gets_the_command_and_access_socket_of_the_agents_shell() {
    let _environment = crate::env_lock::lock();
    let cli = InstalledCli::install();
    let command = cli.path().to_path_buf();

    let kernel = AgentCliKernel::start();
    let socket = kernel.router.kernel_local_socket_path();
    timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the kernel serves its local access socket");
    let room = &kernel.rooms[0];
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        "env; test -S \"$CHARIOX_DAEMON_SOCKET\" && echo SOCKET_REACHABLE=yes; echo JOB_ENV_END",
    );
    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    kernel.stop().await;
    drop(cli);
    assert!(environment.contains_key("CHARIOX_AGENT_CLI_TOKEN"));
    assert_eq!(
        environment.get("CHARIOX_CLI").map(PathBuf::from),
        Some(command),
        "the job names the agent's chariox command"
    );
    assert_eq!(
        environment.get("CHARIOX_DAEMON_SOCKET").map(String::as_str),
        Some(socket.display().to_string().as_str()),
        "the job names the agent's local access socket"
    );
    assert_eq!(
        environment.get("SOCKET_REACHABLE").map(String::as_str),
        Some("yes"),
        "the local access socket is reachable inside the job"
    );
}

/// What `chariox access status` sends, from inside a job: one `GetKernelAccessStatus`
/// on the local access socket the job names, printed as `<label>=<response frame>`. The job
/// asks once at start and once more after the test creates `run-ended` in its folder.
const ASK_ACCESS_STATUS: &str = r#"
import base64, json, os, socket, struct, time

def ask():
    s = socket.socket(socket.AF_UNIX)
    s.connect(os.environ["CHARIOX_DAEMON_SOCKET"])
    key = base64.b64encode(os.urandom(16))
    s.sendall(b"GET /kernel HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n"
              b"Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: " + key + b"\r\n\r\n")
    data = b""
    while b"\r\n\r\n" not in data:
        data += s.recv(4096)
    data = data.split(b"\r\n\r\n", 1)[1]
    body = json.dumps({"type": "request", "request_id": "status",
                       "request": {"GetKernelAccessStatus": {}}}).encode()
    mask = os.urandom(4)
    length = bytes([0x80 | len(body)]) if len(body) < 126 else bytes([0x80 | 126]) + struct.pack(">H", len(body))
    s.sendall(bytes([0x81]) + length + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(body)))
    while True:
        while len(data) < 2:
            data += s.recv(4096)
        size, start = data[1] & 0x7F, 2
        if size == 126:
            while len(data) < 4:
                data += s.recv(4096)
            size, start = struct.unpack(">H", data[2:4])[0], 4
        elif size == 127:
            while len(data) < 10:
                data += s.recv(4096)
            size, start = struct.unpack(">Q", data[2:10])[0], 10
        while len(data) < start + size:
            data += s.recv(4096)
        opcode, payload, data = data[0] & 0x0F, data[start:start + size], data[start + size:]
        if opcode == 1:
            frame = json.loads(payload)
            if frame.get("request_id") == "status":
                s.close()
                return frame

print("LIVE=" + json.dumps(ask()), flush=True)
print("JOB_ENV_END", flush=True)
while not os.path.exists("run-ended"):
    time.sleep(0.05)
print("ENDED=" + json.dumps(ask()), flush=True)
print("JOB_ENV_END", flush=True)
"#;

/// Row 614: an agent's job asks `chariox access status` as the run that started it. The
/// kernel starts the job as its own child, outside the run's process tree, so only the
/// kernel's record of the job ties the asking process to that run. Once the run ends,
/// the job speaks for no agent run and is refused like any other kernel child.
#[tokio::test]
async fn an_agents_job_asks_for_its_kernel_access_as_the_run_that_started_it() {
    // The job names the access socket only beside an installed `chariox`, as the shell does.
    let _environment = crate::env_lock::lock();
    let _cli = InstalledCli::install();

    let kernel = AgentCliKernel::start();
    let socket = kernel.router.kernel_local_socket_path();
    timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the kernel serves its local access socket");
    let room = &kernel.rooms[0];
    std::fs::write(room.workspace.join("ask-access.py"), ASK_ACCESS_STATUS).unwrap();
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        "python3 ask-access.py",
    );

    let (printed, cursor) = kernel.job_printed(room, &exec_id, 0).await;
    let live: Value = serde_json::from_str(printed.trim().strip_prefix("LIVE=").unwrap()).unwrap();
    assert!(
        live["error"].is_null(),
        "a job of a live run is that run's process: {live}"
    );
    let status = &live["response"]["KernelAccessStatus"]["status"];
    assert_eq!(status["state"], "not_requested", "{live}");
    // The holder the kernel names is the job's own process.
    let holder = status["holder_pid"].as_u64().unwrap() as u32;
    let (holder, _) = crate::runtime::kernel_access::process::inspect(holder).unwrap();
    assert_eq!(
        kernel
            .router
            .runtime_state()
            .room_execs()
            .running_job_rooted_at(&holder)
            .map(|job| job.exec_id),
        Some(exec_id.clone())
    );

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    std::fs::write(room.workspace.join("run-ended"), "").unwrap();
    let (printed, _) = kernel.job_printed(room, &exec_id, cursor).await;
    let ended: Value =
        serde_json::from_str(printed.trim().strip_prefix("ENDED=").unwrap()).unwrap();
    assert_eq!(
        ended["error"]["code"], "kernel_access_agent_unavailable",
        "a job whose run ended speaks for no agent: {ended}"
    );
    kernel.stop().await;
}

/// Row 614: a job's local access grant serves its open connections only while the run
/// that started the job is live. The job outlives that run, so the connection's delivery
/// check asks about the run, as a fresh request's admission does, not only whether the
/// grant's holder is still there.
#[tokio::test]
async fn a_jobs_bound_delivery_ends_with_the_run_that_started_it() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        // `true` keeps the shell from replacing itself with `sleep`, so the job's process
        // keeps one executable once its wrapper has started the command.
        "echo JOB_ENV_END; sleep 60; true",
    );
    kernel.job_printed(room, &exec_id, 0).await;
    let state = kernel.router.runtime_state();
    let root = state
        .room_execs()
        .job_root(&exec_id)
        .expect("the kernel knows the job's own process");
    // The root was recorded before the wrapper replaced itself with the job's shell; a
    // connection's peer is the process as it is now, so the test reads it after the marker.
    let (job, _) = crate::runtime::kernel_access::process::inspect(root.pid)
        .expect("the job's shell is running");
    assert_eq!(
        (job.pid, job.uid, job.start),
        (root.pid, root.uid, root.start),
        "the same process the kernel recorded as the job's root"
    );
    let grant = state.insert_access_grant_held_by_for_test(job.clone(), "owner");
    let bound = std::sync::Mutex::new(Some(grant));
    assert!(
        crate::runtime_transport::unix_access::delivery_live(&state, Some(&job), None, &bound),
        "a job of a live run keeps its grant's deliveries"
    );

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    assert!(
        !crate::runtime_transport::unix_access::delivery_live(&state, Some(&job), None, &bound),
        "a job whose run ended gets no more deliveries on its grant"
    );
    kernel.stop().await;
}

/// A `chariox` installed in a folder of its own and named by `CHARIOX_CLI_BIN`: a job names
/// the access socket only beside an installed CLI, as the shell does. Dropping the guard
/// removes the folder and restores the variable, also when the test fails. The caller holds
/// the environment lock for the guard's whole life.
struct InstalledCli {
    _folder: crate::test_temp_dir::TestTempDir,
    path: PathBuf,
    previous: Option<std::ffi::OsString>,
}

impl InstalledCli {
    fn install() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let folder = crate::test_temp_dir::TestTempDir::new("job-cli");
        let cli = folder.join("chariox");
        std::fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = cli.canonicalize().unwrap();
        let previous = std::env::var_os("CHARIOX_CLI_BIN");
        std::env::set_var("CHARIOX_CLI_BIN", &cli);
        Self {
            _folder: folder,
            path,
            previous,
        }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for InstalledCli {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("CHARIOX_CLI_BIN", value),
            None => std::env::remove_var("CHARIOX_CLI_BIN"),
        }
    }
}

/// A job's outside-events client on the access socket the job names: once the test creates
/// `granted` it follows the session named by its first argument and prints that answer.
/// Then it starts a wait and prints the wait's answer, or with `no-wait` it waits for
/// nothing, and finally prints whether the kernel closed the connection.
const WAIT_PAST_THE_RUN: &str = r#"
import base64, json, os, socket, struct, sys, time

def frame(s, data):
    while True:
        while len(data) < 2:
            more = s.recv(4096)
            if not more:
                raise EOFError
            data += more
        size, start = data[1] & 0x7F, 2
        if size == 126:
            start = 4
        elif size == 127:
            start = 10
        while len(data) < start:
            more = s.recv(4096)
            if not more:
                raise EOFError
            data += more
        if size == 126:
            size = struct.unpack(">H", data[2:4])[0]
        elif size == 127:
            size = struct.unpack(">Q", data[2:10])[0]
        while len(data) < start + size:
            more = s.recv(4096)
            if not more:
                raise EOFError
            data += more
        opcode, payload, data = data[0] & 0x0F, data[start:start + size], data[start + size:]
        if opcode == 8:
            raise EOFError
        if opcode == 1:
            return json.loads(payload), data

def answer(s, data, request_id):
    while True:
        message, data = frame(s, data)
        if message.get("request_id") == request_id:
            return message, data

def send(s, request_id, request):
    body = json.dumps({"type": "request", "request_id": request_id, "request": request}).encode()
    mask = os.urandom(4)
    length = bytes([0x80 | len(body)]) if len(body) < 126 else bytes([0x80 | 126]) + struct.pack(">H", len(body))
    s.sendall(bytes([0x81]) + length + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(body)))

print("READY", flush=True)
print("JOB_ENV_END", flush=True)
while not os.path.exists("granted"):
    time.sleep(0.05)
s = socket.socket(socket.AF_UNIX)
s.settimeout(8)
s.connect(os.environ["CHARIOX_DAEMON_SOCKET"])
key = base64.b64encode(os.urandom(16))
s.sendall(b"GET /kernel HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n"
          b"Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: " + key + b"\r\n\r\n")
data = b""
while b"\r\n\r\n" not in data:
    data += s.recv(4096)
data = data.split(b"\r\n\r\n", 1)[1]
send(s, "follow", {"SubscribeEvents": {"targets": [{"kernel": "local", "session_id": sys.argv[1]}]}})
followed, data = answer(s, data, "follow")
print("FOLLOWED=" + json.dumps(followed), flush=True)
if sys.argv[2:] == ["no-wait"]:
    print("JOB_ENV_END", flush=True)
else:
    send(s, "wait", {"WaitEvents": {"timeout_ms": 3000}})
    print("JOB_ENV_END", flush=True)
    try:
        waited, data = answer(s, data, "wait")
        print("WAITED=" + json.dumps(waited), flush=True)
    except socket.timeout:
        print("WAITED=null", flush=True)
    except EOFError:
        print("WAITED=\"closed\"", flush=True)
try:
    frame(s, data)
    print("AFTER=open", flush=True)
except EOFError:
    print("AFTER=closed", flush=True)
except socket.timeout:
    print("AFTER=open", flush=True)
print("JOB_ENV_END", flush=True)
"#;

/// Row 614 review: a job follows events and waits on its grant's socket when the run that
/// started it ends. The wait is told its subscription ended, as on revoke, and the
/// connection then closes: the subscription delivers nothing more and no wait is left
/// holding the connection open.
#[tokio::test]
async fn a_jobs_pending_wait_is_told_its_subscription_ended_with_the_run() {
    let _environment = crate::env_lock::lock();
    let _cli = InstalledCli::install();
    let kernel = AgentCliKernel::start();
    let socket = kernel.router.kernel_local_socket_path();
    timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the kernel serves its local access socket");
    let room = &kernel.rooms[0];
    // It follows the other Room, so ending this Room's run adds no event to its inbox.
    let followed_room = &kernel.rooms[1];
    std::fs::write(room.workspace.join("wait-past-run.py"), WAIT_PAST_THE_RUN).unwrap();
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        // `true` keeps the shell as the job's own process, the grant's holder.
        &format!(
            "python3 wait-past-run.py {}; true",
            followed_room.session_id
        ),
    );
    let (_, cursor) = kernel.job_printed(room, &exec_id, 0).await;
    let state = kernel.router.runtime_state();
    let root = state
        .room_execs()
        .job_root(&exec_id)
        .expect("the kernel knows the job's own process");
    let (job, _) = crate::runtime::kernel_access::process::inspect(root.pid)
        .expect("the job's shell is running");
    let grant = state.insert_access_grant_held_by_for_test(job, &room.owner_user_id);
    std::fs::write(room.workspace.join("granted"), "").unwrap();
    let (printed, cursor) = kernel.job_printed(room, &exec_id, cursor).await;
    let followed: Value =
        serde_json::from_str(printed.trim().strip_prefix("FOLLOWED=").unwrap()).unwrap();
    assert!(
        followed["error"].is_null(),
        "a job of a live run follows events on its grant: {followed}"
    );

    // The wait is pending in the kernel when the run ends.
    tokio::time::sleep(Duration::from_millis(300)).await;
    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    let (printed, _) = kernel.job_printed(room, &exec_id, cursor).await;
    let mut lines = printed.lines();
    let waited: Value =
        serde_json::from_str(lines.next().unwrap().strip_prefix("WAITED=").unwrap()).unwrap();
    assert_eq!(
        waited["response"]["EventsListed"]["events"][0]["type"], "subscription_ended",
        "the pending wait is told its subscription ended with the run: {waited}"
    );
    assert_eq!(
        lines.next(),
        Some("AFTER=closed"),
        "the connection closes once the wait has its answer"
    );
    assert!(
        state.outside_ended_response(&grant).unwrap().is_some(),
        "the job's subscription ended with the run"
    );
    kernel.stop().await;
}

/// Row 614 review: a job follows events on its grant's socket with no wait pending when the
/// run that started it ends. The grant ends with the run, so the subscription's inbox ends
/// too and follows nothing more, instead of filling up while the job's process lives on.
#[tokio::test]
async fn a_jobs_subscription_ends_with_the_run_between_waits() {
    let _environment = crate::env_lock::lock();
    let _cli = InstalledCli::install();
    let kernel = AgentCliKernel::start();
    let socket = kernel.router.kernel_local_socket_path();
    timeout(Duration::from_secs(10), async {
        while !socket.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the kernel serves its local access socket");
    let room = &kernel.rooms[0];
    let followed_room = &kernel.rooms[1];
    std::fs::write(room.workspace.join("wait-past-run.py"), WAIT_PAST_THE_RUN).unwrap();
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        &format!(
            "python3 wait-past-run.py {} no-wait; sleep 60",
            followed_room.session_id
        ),
    );
    let (_, cursor) = kernel.job_printed(room, &exec_id, 0).await;
    let state = kernel.router.runtime_state();
    let root = state
        .room_execs()
        .job_root(&exec_id)
        .expect("the kernel knows the job's own process");
    let (job, _) = crate::runtime::kernel_access::process::inspect(root.pid)
        .expect("the job's shell is running");
    let grant = state.insert_access_grant_held_by_for_test(job.clone(), &room.owner_user_id);
    std::fs::write(room.workspace.join("granted"), "").unwrap();
    let (printed, cursor) = kernel.job_printed(room, &exec_id, cursor).await;
    let followed: Value =
        serde_json::from_str(printed.trim().strip_prefix("FOLLOWED=").unwrap()).unwrap();
    assert!(
        followed["error"].is_null(),
        "a job of a live run follows events on its grant: {followed}"
    );

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    let (printed, _) = kernel.job_printed(room, &exec_id, cursor).await;
    assert_eq!(
        printed.trim(),
        "AFTER=closed",
        "the job's connection closes with the run"
    );
    let ended = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ended) = state.outside_ended_response(&grant).unwrap() {
                return ended;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "the job's subscription ends with the run although no wait was pending"
    );
    assert!(
        job.alive(),
        "the subscription ended with the run, not with the job's process"
    );
    kernel.stop().await;
}

/// Row 614 review: a wait's reply is ready but not yet written when the run that started the
/// job ends. The writer sends the subscription's ending receipt in its place and forgets
/// the wait, so the reader, which keeps the connection only for pending waits, closes it.
#[tokio::test]
async fn a_wait_reply_queued_when_the_run_ends_is_sent_as_the_ending_receipt() {
    use futures_util::SinkExt as _;

    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        // `true` keeps the shell from replacing itself with `sleep`, so the job's process
        // keeps one executable once its wrapper has started the command.
        "echo JOB_ENV_END; sleep 60; true",
    );
    kernel.job_printed(room, &exec_id, 0).await;
    let state = kernel.router.runtime_state();
    let root = state
        .room_execs()
        .job_root(&exec_id)
        .expect("the kernel knows the job's own process");
    let (job, _) = crate::runtime::kernel_access::process::inspect(root.pid)
        .expect("the job's shell is running");
    assert_eq!(
        (job.pid, job.uid, job.start),
        (root.pid, root.uid, root.start),
        "the same process the kernel recorded as the job's root"
    );
    let grant = state.insert_access_grant_held_by_for_test(job.clone(), &room.owner_user_id);
    state
        .outside_store()
        .outside_mutate(
            crate::durable_state::agent_lifecycle::outside::Mutation::Subscribe {
                open_decisions: vec![],
                baseline: vec![],
                id: grant.clone(),
                home: true,
                targets: vec![],
            },
        )
        .unwrap();
    let connection = Arc::new(Mutex::new(ConnectionState {
        same_computer: true,
        local_terminal_id: "job-connection".into(),
        terminal_lifetime: Default::default(),
        browser_terminal_contexts: Default::default(),
        subscription: None,
        watch_task: None,
        resource_watch: None,
        outside_wait_requests: [("wait".to_string(), state.track_outside_wait())].into(),
        local_owner_cloud_bootstrap_requests: Default::default(),
    }));
    let outbound = crate::runtime_transport::outbound::OutboundBoundary::new(
        state.clone(),
        Some(job),
        None,
        Arc::new(std::sync::Mutex::new(Some(grant.clone()))),
        connection.clone(),
    );
    // The wait listed no event while the run was live; its reply waits for the writer.
    let reply = KernelOutgoingFrame::Response {
        request_id: "wait".into(),
        kernel: None,
        response: Box::new(Some(serde_json::json!({
            "EventsListed": {"events": [], "next_cursor": 0, "oldest_cursor": 0, "timed_out": true}
        }))),
        error: None,
    };

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    let mut written = Vec::new();
    let mut writer = (&mut written).sink_map_err(|never: std::convert::Infallible| match never {});
    let sent = outbound
        .send(
            &mut writer,
            crate::runtime_transport::outbound::Payload::Frame(reply),
        )
        .await;
    let text = match written.as_slice() {
        [Message::Text(text)] => text.to_string(),
        other => panic!("the writer sends the wait one answer: {other:?}"),
    };
    assert!(sent, "the ending receipt reaches the job");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        answer["response"]["EventsListed"]["events"][0]["type"], "subscription_ended",
        "the queued reply becomes the subscription's ending receipt: {answer}"
    );
    assert_eq!(
        answer["response"]["EventsListed"]["events"][0]["value"]["reason"], "run_ended",
        "the ending receipt reports that the job's run ended: {answer}"
    );
    assert!(
        connection.lock().await.outside_wait_requests.is_empty(),
        "no wait is left to hold the connection open"
    );
    kernel.stop().await;
}

/// Row 614 review: a teardown has taken the job's grant away but is still writing its end
/// when the writer holds a wait's reply. The writer waits for that end and sends its ending
/// receipt; a writer that stops forgets every wait it admitted, so none holds the connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wait_reply_written_during_the_grants_teardown_is_sent_as_the_ending_receipt() {
    use futures_util::SinkExt as _;

    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        // `true` keeps the shell from replacing itself with `sleep`, so the job's process
        // keeps one executable once its wrapper has started the command.
        "echo JOB_ENV_END; sleep 60; true",
    );
    kernel.job_printed(room, &exec_id, 0).await;
    let state = kernel.router.runtime_state();
    let root = state
        .room_execs()
        .job_root(&exec_id)
        .expect("the kernel knows the job's own process");
    let (job, _) = crate::runtime::kernel_access::process::inspect(root.pid)
        .expect("the job's shell is running");
    assert_eq!(
        (job.pid, job.uid, job.start),
        (root.pid, root.uid, root.start),
        "the same process the kernel recorded as the job's root"
    );
    let grant = state.insert_access_grant_held_by_for_test(job.clone(), &room.owner_user_id);
    state
        .outside_store()
        .outside_mutate(
            crate::durable_state::agent_lifecycle::outside::Mutation::Subscribe {
                open_decisions: vec![],
                baseline: vec![],
                id: grant.clone(),
                home: true,
                targets: vec![],
            },
        )
        .unwrap();
    let connection = Arc::new(Mutex::new(ConnectionState {
        same_computer: true,
        local_terminal_id: "job-connection".into(),
        terminal_lifetime: Default::default(),
        browser_terminal_contexts: Default::default(),
        subscription: None,
        watch_task: None,
        resource_watch: None,
        outside_wait_requests: [
            ("wait-1".to_string(), state.track_outside_wait()),
            ("wait-2".into(), state.track_outside_wait()),
            ("wait-3".into(), state.track_outside_wait()),
        ]
        .into(),
        local_owner_cloud_bootstrap_requests: Default::default(),
    }));
    let outbound = crate::runtime_transport::outbound::OutboundBoundary::new(
        state.clone(),
        Some(job.clone()),
        None,
        Arc::new(std::sync::Mutex::new(Some(grant.clone()))),
        connection.clone(),
    );
    let reply = |request_id: &str| {
        crate::runtime_transport::outbound::Payload::Frame(KernelOutgoingFrame::Response {
            request_id: request_id.into(),
            kernel: None,
            response: Box::new(Some(serde_json::json!({
                "EventsListed": {"events": [], "next_cursor": 0, "oldest_cursor": 0, "timed_out": true}
            }))),
            error: None,
        })
    };

    // The revocation takes the grant away and stops before it writes the grant's end.
    let (reached, release) = state.pause_grant_teardown_for_test(&grant);
    let revoking = {
        let state = state.clone();
        let grant = grant.clone();
        tokio::task::spawn_blocking(move || {
            state.revoke_kernel_access(None, Some(&grant), "revoked")
        })
    };
    tokio::task::spawn_blocking(move || reached.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .expect("the revocation took the grant away before timeout");
    let mut written = Vec::new();
    let mut writer = (&mut written).sink_map_err(|never: std::convert::Infallible| match never {});
    let (sent, ()) = tokio::join!(outbound.send(&mut writer, reply("wait-1")), async {
        // The writer meets the teardown in progress first; then the revocation goes on.
        tokio::task::yield_now().await;
        release.send(()).unwrap();
    });
    timeout(Duration::from_secs(5), revoking)
        .await
        .expect("revocation finished writing the grant's end before timeout")
        .unwrap()
        .expect("the revocation writes the grant's end");
    let text = match written.as_slice() {
        [Message::Text(text)] => text.to_string(),
        other => panic!("the writer sends the wait one answer: {other:?}"),
    };
    assert!(sent, "the ending receipt reaches the job");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        answer["response"]["EventsListed"]["events"][0]["type"], "subscription_ended",
        "the reply becomes the subscription's ending receipt: {answer}"
    );
    assert_eq!(
        answer["response"]["EventsListed"]["events"][0]["value"]["reason"], "revoked",
        "the ending receipt reports that the grant was revoked: {answer}"
    );
    assert_eq!(
        connection
            .lock()
            .await
            .outside_wait_requests
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        std::collections::BTreeSet::from(["wait-2".to_string(), "wait-3".to_string()]),
        "the other waits still wait for their answers"
    );

    // A writer whose grant ended without a receipt (its end could not be written) stops.
    let without_receipt = crate::runtime_transport::outbound::OutboundBoundary::new(
        state.clone(),
        Some(job),
        None,
        Arc::new(std::sync::Mutex::new(Some(
            "held-access-without-receipt".into(),
        ))),
        connection.clone(),
    );
    let mut unwritten = Vec::new();
    let mut writer =
        (&mut unwritten).sink_map_err(|never: std::convert::Infallible| match never {});
    assert!(
        !without_receipt.send(&mut writer, reply("wait-2")).await,
        "a wait without an answer stops the writer"
    );
    assert!(
        connection.lock().await.outside_wait_requests.is_empty(),
        "a stopped writer leaves no wait to hold the connection open"
    );
    kernel.stop().await;
}

/// Row 74: shutdown still waits for an admitted wait's final socket write to flush,
/// then finishes immediately instead of sleeping the full 500 ms grace period.
#[tokio::test]
async fn shutdown_waits_for_admitted_outside_wait_write_then_drains_promptly() {
    use futures_util::SinkExt as _;

    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let state = kernel.router.runtime_state();
    let (holder, _) =
        crate::runtime::kernel_access::process::inspect(std::process::id()).expect("current pid");
    let grant = state.insert_access_grant_held_by_for_test(holder.clone(), &room.owner_user_id);
    state
        .outside_store()
        .outside_mutate(
            crate::durable_state::agent_lifecycle::outside::Mutation::Subscribe {
                open_decisions: vec![],
                baseline: vec![],
                id: grant.clone(),
                home: true,
                targets: vec![],
            },
        )
        .unwrap();
    let connection = Arc::new(Mutex::new(ConnectionState {
        same_computer: true,
        local_terminal_id: "job-shutdown-connection".into(),
        terminal_lifetime: Default::default(),
        browser_terminal_contexts: Default::default(),
        subscription: None,
        watch_task: None,
        resource_watch: None,
        outside_wait_requests: [("wait-shutdown".to_string(), state.track_outside_wait())].into(),
        local_owner_cloud_bootstrap_requests: Default::default(),
    }));
    let outbound = crate::runtime_transport::outbound::OutboundBoundary::new(
        state.clone(),
        Some(holder),
        None,
        Arc::new(std::sync::Mutex::new(Some(grant))),
        connection.clone(),
    );
    let reply = KernelOutgoingFrame::Response {
        request_id: "wait-shutdown".into(),
        kernel: None,
        response: Box::new(Some(serde_json::json!({
            "EventsListed": {"events": [], "next_cursor": 0, "oldest_cursor": 0, "timed_out": true}
        }))),
        error: None,
    };

    let shutdown_state = state.clone();
    let started = std::time::Instant::now();
    let shutdown = tokio::spawn(async move {
        shutdown_state.finish_outside_waits_on_shutdown().await;
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !shutdown.is_finished(),
        "shutdown must keep waiting until the admitted wait writes its final reply"
    );

    let mut written = Vec::new();
    let mut writer = (&mut written).sink_map_err(|never: std::convert::Infallible| match never {});
    let sent = outbound
        .send(
            &mut writer,
            crate::runtime_transport::outbound::Payload::Frame(reply),
        )
        .await;
    assert!(sent, "final shutdown receipt is written to the socket");
    shutdown.await.unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(250),
        "shutdown must finish promptly once the admitted wait flushes (took {elapsed:?})"
    );
    kernel.stop().await;
}

/// Row 614: every job is marked as one, so its CLI can say the job has no kernel
/// credential instead of "start the kernel"; a job whose agent has no live run
/// gets the mark and no credential.
#[tokio::test]
async fn a_job_is_marked_and_one_without_a_live_run_has_no_credential() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        "env; echo JOB_ENV_END",
    );
    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    assert_eq!(
        environment.get("CHARIOX_KERNEL_JOB").map(String::as_str),
        Some("1")
    );

    kernel
        .app
        .lock()
        .await
        .end_agent_provider_run(&room.session_id, &room.agent_id)
        .unwrap();
    let exec_id = kernel.open_job(
        room,
        Some((room.agent_id.as_str(), room.run_id.as_str())),
        "env; echo JOB_ENV_END",
    );
    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    assert_eq!(
        environment.get("CHARIOX_KERNEL_JOB").map(String::as_str),
        Some("1")
    );
    assert!(!environment.contains_key("CHARIOX_AGENT_CLI_TOKEN"));
    assert!(!environment.contains_key("CHARIOX_KERNEL_URL"));
    kernel.stop().await;
}

/// Row 614: every agent run, on every provider, gets the credential of its own
/// kernel in its process environment, which the tools of its shell read.
#[test]
fn a_claude_run_launched_for_an_agent_gets_its_agent_cli_credential() {
    crate::test_support::isolated_env_test!();
    let _environment = crate::env_lock::lock();
    let fixture = std::env::temp_dir().join(format!("agent-cli-claude-{}", std::process::id()));
    std::fs::write(&fixture, "#!/bin/sh\nsleep 60\n").unwrap();
    std::fs::set_permissions(
        &fixture,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::env::set_var("CHARIOX_CLAUDE_BIN", &fixture);
    let mcp_listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = daemon_config_for_runtime_mcp_listener(&mcp_listener);
    config.kernel_websocket_port = 43_651;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let worktree = crate::test_support::TestWorktree::new("agent-cli-claude");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    // The fixture's own Claude account is verified; no ambient login is read.
    let registry = app.provider_account_profile_registry();
    for profile in registry.list_all().unwrap() {
        crate::test_support::authenticate_provider_account(
            &registry,
            &profile.owner_user_id,
            &profile.provider,
            &profile.profile_id,
        )
        .unwrap();
    }
    let launched = app.launch_provider(
        crate::provider::LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude",
            "default",
            "claude/claude-sonnet-4-6",
        )
        .with_client_interface(crate::provider::ProviderClientInterface::NativeTui)
        .with_agent_id(agent.id()),
    );
    std::env::remove_var("CHARIOX_CLAUDE_BIN");
    let run = launched.expect("the Claude run launches");
    let environment = run.process_environment();
    assert_eq!(
        environment.get("CHARIOX_KERNEL_URL").map(String::as_str),
        Some("ws://127.0.0.1:43651")
    );
    assert!(
        environment.contains_key("CHARIOX_AGENT_CLI_TOKEN"),
        "a Claude run for an agent must receive its own CLI credential"
    );
    let _ = std::fs::remove_file(&fixture);
}

fn run_for_agent(
    provider: &str,
    mode: crate::provider::AgentEndpointMode,
) -> crate::provider::RuntimeProviderRun {
    let mut request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        provider,
        provider,
        "default",
        "model",
    )
    .with_agent_id("agent-1")
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:43652/mcp".to_string(),
        "run-key".to_string(),
    ));
    request.agent_cli_endpoint = Some("ws://127.0.0.1:43651".to_string());
    crate::provider::RuntimeProviderRun::new(
        "run-1",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: mode,
            process_label: provider.to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    )
}

/// Row 614: the credential is the agent's own way into its kernel, whatever the
/// provider and however the kernel talks to the provider. The default Claude,
/// Codex and OpenCode launches are `External` endpoints (structured protocol); the
/// kernel's credential must reach their shells exactly like a managed run's.
#[test]
fn every_provider_launch_mode_gets_the_agent_cli_credential() {
    for provider in ["claude", "codex", "opencode"] {
        for mode in [
            crate::provider::AgentEndpointMode::Managed,
            crate::provider::AgentEndpointMode::External,
        ] {
            let environment = run_for_agent(provider, mode).process_environment();
            assert_eq!(
                environment.get("CHARIOX_KERNEL_URL").map(String::as_str),
                Some("ws://127.0.0.1:43651"),
                "{provider} {mode}"
            );
            assert!(
                environment.contains_key("CHARIOX_AGENT_CLI_TOKEN"),
                "a {provider} run with a {mode} endpoint must receive its CLI credential"
            );
        }
    }
}

/// The credential stays the run's own: different runs have different credentials,
/// and a run that is not an agent's, or has ended, has none.
#[test]
fn the_agent_cli_credential_is_the_runs_own_and_ends_with_it() {
    let external = crate::provider::AgentEndpointMode::External;
    let first = run_for_agent("claude", external).process_environment();
    let mut other = run_for_agent("claude", external);
    other.adopt_handed_over_identity("run-2".to_string(), None, None);
    let second = other.process_environment();
    assert_ne!(
        first.get("CHARIOX_AGENT_CLI_TOKEN"),
        second.get("CHARIOX_AGENT_CLI_TOKEN")
    );

    let mut ended = run_for_agent("claude", external);
    ended.mark_ended();
    assert!(!ended
        .process_environment()
        .contains_key("CHARIOX_AGENT_CLI_TOKEN"));

    let request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "claude",
        "claude",
        "default",
        "model",
    );
    let session_run = crate::provider::RuntimeProviderRun::new(
        "run-3",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: external,
            process_label: "claude".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    assert!(!session_run
        .process_environment()
        .contains_key("CHARIOX_AGENT_CLI_TOKEN"));
}

/// Row 614: the agent's shell finds `chariox` on its PATH next to the credential,
/// for an External run as for a managed one. With no `chariox` installed beside
/// the kernel, nothing changes.
#[test]
fn an_agent_run_finds_the_chariox_command_on_its_path() {
    use std::os::unix::fs::PermissionsExt;

    let _environment = crate::env_lock::lock();
    let folder = std::env::temp_dir().join(format!("agent-cli-path-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let cli = folder.join("chariox");
    std::fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let previous = std::env::var_os("CHARIOX_CLI_BIN");
    std::env::set_var("CHARIOX_CLI_BIN", &cli);
    let folder = folder.canonicalize().unwrap();
    let cli = cli.canonicalize().unwrap();

    for mode in [
        crate::provider::AgentEndpointMode::Managed,
        crate::provider::AgentEndpointMode::External,
    ] {
        let environment = run_for_agent("claude", mode).process_environment();
        assert_eq!(
            environment.get("CHARIOX_CLI").map(PathBuf::from),
            Some(cli.clone()),
            "{mode}"
        );
        let path = environment.get("PATH").expect("the run names its PATH");
        assert_eq!(
            std::env::split_paths(path).next(),
            Some(folder.clone()),
            "{mode}: the folder of chariox leads the PATH"
        );
    }
    // A run that is not an agent's gets neither the credential nor the command.
    let request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "claude",
        "claude",
        "default",
        "model",
    );
    let session_run = crate::provider::RuntimeProviderRun::new(
        "run-3",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "claude".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    assert!(!session_run
        .process_environment()
        .contains_key("CHARIOX_CLI"));

    match previous {
        Some(value) => std::env::set_var("CHARIOX_CLI_BIN", value),
        None => std::env::remove_var("CHARIOX_CLI_BIN"),
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// Row 614 cells (a), (d): the credential of an agent run lists the reachable
/// kernels (`chariox kernels`) with no other step; a process outside any run, or
/// with another run's forged credential, is refused at the handshake.
#[tokio::test]
async fn an_agent_credential_lists_kernels_and_a_process_outside_any_run_is_refused() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let (mut socket, _) = connect_async(kernel.upgrade(room))
        .await
        .expect("the agent credential is admitted");
    let listed = request(
        &mut socket,
        serde_json::json!({"type": "request", "request": {"ListGatewayKernels": {}}}),
    )
    .await;
    assert!(
        listed["error"].is_null(),
        "chariox kernels was refused for the agent: {}",
        listed["error"]
    );
    socket.close(None).await.unwrap();

    let no_credential = format!("ws://{}", kernel.address)
        .into_client_request()
        .unwrap();
    let Err(tokio_tungstenite::tungstenite::Error::Http(response)) =
        connect_async(no_credential).await
    else {
        panic!("a process with no credential must be refused");
    };
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let mut forged = format!("ws://{}", kernel.address)
        .into_client_request()
        .unwrap();
    forged.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {}x", room.credential).parse().unwrap(),
    );
    let Err(tokio_tungstenite::tungstenite::Error::Http(response)) = connect_async(forged).await
    else {
        panic!("a forged credential must be refused");
    };
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    kernel.stop().await;
}

/// An install's `chariox` may be a link to the real program elsewhere (a release
/// bundle's bin/ names it `chariox`): the agent's PATH leads with the folder that
/// names the command, not the folder the link points to, or `chariox` would not
/// be found by that name.
#[test]
fn the_agents_path_leads_with_the_folder_that_names_chariox_even_when_it_is_a_link() {
    use std::os::unix::fs::PermissionsExt;

    let _environment = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!("agent-cli-link-{}", std::process::id()));
    let bin = root.join("bin");
    let elsewhere = root.join("elsewhere");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let real = elsewhere.join("chariox-launcher");
    std::fs::write(&real, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&real, bin.join("chariox")).unwrap();
    let previous = std::env::var_os("CHARIOX_CLI_BIN");
    std::env::set_var("CHARIOX_CLI_BIN", bin.join("chariox"));

    let environment =
        run_for_agent("claude", crate::provider::AgentEndpointMode::External).process_environment();
    let bin = bin.canonicalize().unwrap();
    assert_eq!(
        environment.get("CHARIOX_CLI").map(PathBuf::from),
        Some(bin.join("chariox"))
    );
    let path = environment.get("PATH").expect("the run names its PATH");
    assert_eq!(std::env::split_paths(path).next(), Some(bin));

    match previous {
        Some(value) => std::env::set_var("CHARIOX_CLI_BIN", value),
        None => std::env::remove_var("CHARIOX_CLI_BIN"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The release bundle's layout: `bin/chariox` beside `bin/chariox-kernel`. The
/// kernel finds it from its own install folder, with no setting.
#[test]
fn the_kernel_finds_chariox_beside_itself_in_the_release_bundle_layout() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("agent-cli-bundle-{}", std::process::id()));
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = |name: &str| {
        let path = bin.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let kernel = program("chariox-kernel");
    for sibling in [
        "chariox-relay",
        "chariox-app-package",
        "chariox-app-wasm-worker",
    ] {
        program(sibling);
    }
    assert_eq!(crate::provider::chariox_cli_beside(&kernel), None);
    let launcher = program("chariox-cli");
    assert_eq!(crate::provider::chariox_cli_beside(&kernel), Some(launcher));
    let chariox = program("chariox");
    assert_eq!(crate::provider::chariox_cli_beside(&kernel), Some(chariox));
    // A file that cannot run is not the command.
    std::fs::set_permissions(bin.join("chariox"), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        crate::provider::chariox_cli_beside(&kernel),
        Some(bin.join("chariox-cli"))
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Review P2 on #1772: on a real launch the launch preparation has already put
/// `CHARIOX_CLI` into the run's environment (with the local access socket). The
/// agent's PATH must still lead with that command's folder, or `chariox` is "not
/// found" although `CHARIOX_CLI` names it.
#[test]
fn the_path_leads_with_the_chariox_folder_when_launch_preparation_already_named_it() {
    use std::os::unix::fs::PermissionsExt;

    let _environment = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!("agent-cli-prepared-{}", std::process::id()));
    let bin = root.join("opt-chariox-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cli = bin.join("chariox");
    std::fs::write(&cli, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bin = bin.canonicalize().unwrap();
    let cli = bin.join("chariox");

    let mut request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "claude",
        "claude",
        "default",
        "model",
    )
    .with_agent_id("agent-1")
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:43652/mcp".to_string(),
        "run-key".to_string(),
    ));
    request.agent_cli_endpoint = Some("ws://127.0.0.1:43651".to_string());
    for mode in [
        crate::provider::AgentEndpointMode::Managed,
        crate::provider::AgentEndpointMode::External,
    ] {
        let run = crate::provider::RuntimeProviderRun::new(
            "run-1",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: mode,
                process_label: "claude".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                // what apply_managed_provider_isolation leaves for a launch with a live access socket
                pty_env: std::collections::BTreeMap::from([
                    ("CHARIOX_CLI".to_string(), cli.display().to_string()),
                    ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ]),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        let environment = run.process_environment();
        assert_eq!(
            environment.get("CHARIOX_CLI").map(PathBuf::from),
            Some(cli.clone()),
            "{mode}: the command launch preparation selected is kept"
        );
        let path = environment.get("PATH").expect("the run names its PATH");
        assert_eq!(
            std::env::split_paths(path).next(),
            Some(bin.clone()),
            "{mode}: the folder of the prepared chariox leads the PATH"
        );
        assert!(std::env::split_paths(path).any(|folder| folder == Path::new("/usr/bin")));
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Row 994: an owner's agent authenticated by `CHARIOX_AGENT_CLI_TOKEN` reaches
/// other owner kernels through `--kernel <remote>` (requests and subscriptions)
/// and runs kernel-scoped `exec` locally under its live `reach:<run_id>`
/// identity — matching MCP `chariox_kernel_request`. Human-only/excluded
/// requests and revoked reach runs are refused with the same policy.
#[tokio::test]
async fn row994_agent_cli_routes_remote_kernel_requests_and_subscriptions_with_reach_parity() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];
    let (mut socket, _) = connect_async(kernel.upgrade(room))
        .await
        .expect("agent CLI token is admitted");

    // 1. Remote exec request (`--kernel remote-b3`) passes authority and enters the gateway
    //    (never refused with KERNEL_ROUTING_ACCESS_REQUIRED or kernel_access_not_covered).
    let remote_exec = request(
        &mut socket,
        serde_json::json!({
            "type": "request",
            "kernel": "remote-b3",
            "request": {
                "RunCommand": {
                    "target": {"kind": "kernel"},
                    "operation": {
                        "operation": "exec_open",
                        "command": ["/bin/echo", "row994-ok"]
                    }
                }
            }
        }),
    )
    .await;
    assert_eq!(
        remote_exec["kernel"], "remote-b3",
        "request must enter serve_gateway and echo target kernel: {remote_exec}"
    );
    let remote_code = remote_exec["error"]["code"].as_str().unwrap_or("");
    let remote_message = remote_exec["error"]["message"].as_str().unwrap_or("");
    assert!(
        !remote_code.starts_with("kernel_access_")
            && !remote_message.contains("chariox access request"),
        "owner's agent CLI must not be blocked at local gateway admission: {remote_exec}"
    );

    // 2. Remote subscription (`watch --kernel remote-b3`) also enters the gateway.
    let remote_sub = request(
        &mut socket,
        serde_json::json!({
            "type": "subscribe",
            "kernel": "remote-b3",
            "session_id": room.session_id,
            "attachment_id": room.attachment_id
        }),
    )
    .await;
    assert_eq!(
        remote_sub["kernel"], "remote-b3",
        "subscription must enter serve_gateway_subscription and echo target kernel: {remote_sub}"
    );
    let sub_code = remote_sub["error"]["code"].as_str().unwrap_or("");
    let sub_message = remote_sub["error"]["message"].as_str().unwrap_or("");
    assert!(
        !sub_code.starts_with("kernel_access_") && !sub_message.contains("chariox access request"),
        "owner's agent CLI subscription must not be blocked at local gateway admission: {remote_sub}"
    );

    // 3. Local kernel-scoped `exec` (both without --kernel and naming this kernel's daemon id)
    //    succeeds for a live owner's agent run, matching MCP chariox_kernel_request.
    let local_id = kernel.router.local_daemon_id();
    for target_kernel in [None, Some(local_id.as_str())] {
        let mut open_frame = serde_json::json!({
            "type": "request",
            "request": {
                "RunCommand": {
                    "target": {"kind": "kernel"},
                    "operation": {
                        "operation": "exec_open",
                        "command": ["/bin/echo", "row994-local-ok"]
                    }
                }
            }
        });
        if let Some(id) = target_kernel {
            open_frame["kernel"] = id.into();
        }
        let opened = request(&mut socket, open_frame).await;
        assert!(
            opened["error"].is_null(),
            "local kernel exec for {target_kernel:?} was refused: {opened}"
        );
        let exec_id = opened["response"]["RunCommand"]["result"]["exec_id"]
            .as_str()
            .expect("exec_id")
            .to_string();
        let mut cursor = 0u64;
        let mut stdout = Vec::new();
        loop {
            let read = request(
                &mut socket,
                serde_json::json!({
                    "type": "request",
                    "request": {
                        "RunCommand": {
                            "target": {"kind": "kernel"},
                            "operation": {
                                "operation": "exec_read",
                                "exec_id": exec_id,
                                "after_cursor": cursor,
                                "wait_ms": 2000
                            }
                        }
                    }
                }),
            )
            .await;
            assert!(read["error"].is_null(), "exec_read failed: {read}");
            let output = &read["response"]["RunCommand"]["result"]["output"];
            for chunk in output["chunks"].as_array().unwrap() {
                if chunk["stream"] == "stdout" {
                    stdout.extend(
                        base64::engine::general_purpose::STANDARD
                            .decode(chunk["data_base64"].as_str().unwrap())
                            .unwrap(),
                    );
                }
            }
            cursor = output["next_cursor"].as_u64().unwrap();
            if !output["outcome"].is_null() {
                assert_eq!(output["outcome"]["kind"], "exited");
                assert_eq!(output["outcome"]["code"], 0);
                break;
            }
        }
        assert_eq!(String::from_utf8_lossy(&stdout), "row994-local-ok\n");
    }

    // 4. Human-only and excluded requests stay refused on remote kernels (parity with reach).
    for forbidden in [
        serde_json::json!({"OwnerVault": {"action": "reveal", "id": "entry-1"}}),
        serde_json::json!({"SetUserConfigValue": {"path": "agents.offload_without_asking", "value": "true"}}),
        serde_json::json!({"RequestKernelAccess": {"holder_pid": 0}}),
    ] {
        let refused = request(
            &mut socket,
            serde_json::json!({
                "type": "request",
                "kernel": "remote-b3",
                "request": forbidden
            }),
        )
        .await;
        assert_eq!(
            refused["error"]["code"], "kernel_access_human_only",
            "human-only remote request must be refused: {refused}"
        );
    }

    // 5. Revoking reach ends remote gateway access and local kernel exec immediately.
    kernel
        .router
        .runtime_state()
        .revoke_kernel_access(None, Some(&format!("reach:{}", room.run_id)), "test_revoke")
        .unwrap();
    let after_revoke_req = request(
        &mut socket,
        serde_json::json!({
            "type": "request",
            "kernel": "remote-b3",
            "request": {"GetDaemonHealth": null}
        }),
    )
    .await;
    assert_eq!(
        after_revoke_req["error"]["code"], "kernel_access_ended",
        "revoked reach run must be refused remote requests: {after_revoke_req}"
    );
    let after_revoke_sub = request(
        &mut socket,
        serde_json::json!({
            "type": "subscribe",
            "kernel": "remote-b3",
            "session_id": room.session_id,
            "attachment_id": room.attachment_id
        }),
    )
    .await;
    assert_eq!(
        after_revoke_sub["error"]["code"], "kernel_access_ended",
        "revoked reach run must be refused remote subscriptions: {after_revoke_sub}"
    );
    let after_revoke_local_exec = request(
        &mut socket,
        serde_json::json!({
            "type": "request",
            "request": {
                "RunCommand": {
                    "target": {"kind": "kernel"},
                    "operation": {
                        "operation": "exec_open",
                        "command": ["/bin/echo", "nope"]
                    }
                }
            }
        }),
    )
    .await;
    assert_eq!(
        after_revoke_local_exec["error"]["code"], "exec_access_denied",
        "revoked reach run must be refused local kernel exec: {after_revoke_local_exec}"
    );

    socket.close(None).await.unwrap();
    kernel.stop().await;
}

/// Row 994 security boundaries: a placed job (`chx_job_...`) and a non-owner's
/// agent run must never route to remote kernels or run kernel-scoped exec.
#[tokio::test]
async fn row994_placed_job_and_non_owner_agent_cli_cannot_route_to_remote_kernels() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];

    // 1. Placed job (no agent run of this kernel behind it) stays confined to its own Room:
    //    never admitted to gateway requests/subscriptions or local kernel-scoped exec.
    let job_live = crate::runtime_transport::agent_cli::Live::Job {
        job: Box::new(crate::room_exec::LaunchIntent {
            exec_id: "exec-placed-994".into(),
            session_id: room.session_id.clone(),
            owner_user_id: room.owner_user_id.clone(),
            acting_agent: None,
            agent_run_id: None,
            owner_gateway_reach: false,
            cwd: room.workspace.clone(),
            command: vec!["/bin/true".into()],
            timeout_ms: Some(5_000),
            for_a_guest: None,
        }),
        agent: room.agent_id.clone(),
    };
    let job_req_err = job_live
        .gateway_caller(
            &kernel.router,
            Some(&crate::local::LocalDaemonRequest::GetDaemonHealth(
                crate::local::GetDaemonHealthRequest,
            )),
        )
        .await
        .expect_err("placed job must not forward to remote kernels");
    assert_eq!(job_req_err.code, "kernel_access_denied");
    let job_sub_err = job_live
        .gateway_caller(&kernel.router, None)
        .await
        .expect_err("placed job must not subscribe to remote kernels");
    assert_eq!(job_sub_err.code, "kernel_access_denied");
    let job_local_exec = kernel
        .router
        .runtime_state()
        .run_command_for_client(
            &job_live.caller(),
            None,
            crate::local::RunCommandRequest {
                target: crate::local::CommandTarget::Kernel,
                operation: crate::local::RunCommandOperation::ExecOpen {
                    command: vec!["/bin/echo".into(), "nope".into()],
                    directory: None,
                    timeout_ms: Some(5_000),
                    deadline_unix_ms: None,
                    stdin_file: None,
                },
                acting_agent: None,
            },
        )
        .await
        .expect_err("placed job must not run kernel-scoped exec");
    assert!(
        matches!(job_local_exec, DaemonError::MachineRequest { ref code, .. } if code == "exec_access_denied"),
        "expected exec_access_denied for placed job, got: {job_local_exec:?}"
    );

    // 2. Non-owner agent (another user's Room on this kernel) gets no gateway reach.
    let (stranger_session, stranger_credential) = {
        let mut app = kernel.app.lock().await;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                kernel
                    ._worktree
                    .session_request()
                    .with_owner_user_id("stranger-user"),
            )
            .unwrap();
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "terminal-echo-stranger",
                )
                .with_agent_id(agent.id()),
            )
            .unwrap();
        let cred = run
            .process_environment()
            .get("CHARIOX_AGENT_CLI_TOKEN")
            .expect("stranger agent gets CLI token")
            .clone();
        (session.id().to_string(), cred)
    };
    let (mut stranger_socket, _) = connect_async(kernel.upgrade_with(&stranger_credential))
        .await
        .expect("stranger agent CLI token admitted");
    let stranger_remote = request(
        &mut stranger_socket,
        serde_json::json!({
            "type": "request",
            "kernel": "remote-b3",
            "request": {"GetDaemonHealth": null}
        }),
    )
    .await;
    assert_eq!(
        stranger_remote["error"]["code"], "kernel_access_denied",
        "non-owner agent must not forward to remote kernels: {stranger_remote}"
    );
    let stranger_sub = request(
        &mut stranger_socket,
        serde_json::json!({
            "type": "subscribe",
            "kernel": "remote-b3",
            "session_id": stranger_session,
            "attachment_id": "att-stranger"
        }),
    )
    .await;
    assert_eq!(
        stranger_sub["error"]["code"], "kernel_access_denied",
        "non-owner agent must not subscribe to remote kernels: {stranger_sub}"
    );
    let stranger_local_exec = request(
        &mut stranger_socket,
        serde_json::json!({
            "type": "request",
            "request": {
                "RunCommand": {
                    "target": {"kind": "kernel"},
                    "operation": {
                        "operation": "exec_open",
                        "command": ["/bin/echo", "nope"]
                    }
                }
            }
        }),
    )
    .await;
    assert_eq!(
        stranger_local_exec["error"]["code"], "exec_access_denied",
        "non-owner agent must not run kernel-scoped exec: {stranger_local_exec}"
    );
    stranger_socket.close(None).await.unwrap();
    kernel.stop().await;
}

/// Row 994 (coordinator 17:22Z phone2 evidence): an owner Room background job opened
/// locally via `RunCommand(RoomWorkspace, ExecOpenJob)` with `acting_agent: None` inherits
/// a `chx_job_...` credential that reaches peer kernels (`--kernel <peer>`) and local
/// kernel-scoped exec while the job is running, while keeping human-only refusals,
/// job-exit expiry, and remote placed-job Room confinement intact.
#[tokio::test]
async fn row994_owner_room_background_job_with_inherited_identity_reaches_remote_kernels() {
    let kernel = AgentCliKernel::start();
    let room = &kernel.rooms[0];

    let owner_caller = kernel
        .router
        .local_command_caller(
            crate::runtime::command::KernelCommandSource::LocalCli,
            crate::local::KernelConnectionClass::Terminal,
        )
        .await;

    // 1. Owner opens a Room background job directly on this kernel (`acting_agent: None`).
    let crate::local::LocalDaemonResponse::RunCommand {
        result: crate::local::RunCommandResult::ExecOpened { exec_id },
    } = kernel
        .router
        .runtime_state()
        .run_command_for_client(
            &owner_caller,
            Some(false),
            crate::local::RunCommandRequest {
                target: crate::local::CommandTarget::RoomWorkspace {
                    session_id: room.session_id.clone(),
                },
                operation: crate::local::RunCommandOperation::ExecOpenJob {
                    command: vec![
                        "/bin/sh".into(),
                        "-c".into(),
                        "env; echo JOB_ENV_END; exec sleep 60".into(),
                    ],
                    needs: crate::local::JobNeeds::default(),
                },
                acting_agent: None,
            },
        )
        .await
        .expect("owner Room background job must open")
    else {
        panic!("expected ExecOpened");
    };

    let (environment, _) = kernel.job_environment(room, &exec_id).await;
    let job_token = environment
        .get("CHARIOX_AGENT_CLI_TOKEN")
        .expect("owner Room background job must inherit CHARIOX_AGENT_CLI_TOKEN")
        .clone();
    assert!(
        job_token.starts_with("chx_job_"),
        "expected chx_job_ token, got {job_token}"
    );
    assert_eq!(
        environment.get("CHARIOX_KERNEL_JOB").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        environment.get("CHARIOX_KERNEL_URL"),
        Some(&format!("ws://{}", kernel.address))
    );

    let holder =
        crate::runtime_transport::agent_cli::admit(&kernel.router, &format!("Bearer {job_token}"))
            .expect("live owner job token must be admitted");
    let live = holder
        .live(&kernel.router)
        .expect("running owner job must resolve to Live::Job");

    // 2. Gateway forwarding (request, exec, subscription) is admitted under `reach:job:<exec_id>`.
    let health_caller = live
        .gateway_caller(
            &kernel.router,
            Some(&crate::local::LocalDaemonRequest::GetDaemonHealth(
                crate::local::GetDaemonHealthRequest,
            )),
        )
        .await
        .expect("owner Room job must be admitted to forward GetDaemonHealth to peer kernel");
    assert_eq!(health_caller.caller_id, format!("reach:job:{exec_id}"));
    assert!(
        kernel
            .router
            .runtime_state()
            .gateway_origin(&health_caller.caller_id)
            .is_some(),
        "reach:job:<exec_id> must resolve a gateway origin"
    );
    let exec_caller = live
        .gateway_caller(
            &kernel.router,
            Some(&crate::local::LocalDaemonRequest::RunCommand(
                crate::local::RunCommandRequest {
                    target: crate::local::CommandTarget::Kernel,
                    operation: crate::local::RunCommandOperation::ExecOpen {
                        command: vec!["/usr/bin/sha256sum".into(), "/dev/null".into()],
                        directory: None,
                        timeout_ms: Some(5_000),
                        deadline_unix_ms: None,
                        stdin_file: None,
                    },
                    acting_agent: None,
                },
            )),
        )
        .await
        .expect("owner Room job must be admitted to forward exec --kernel to peer kernel");
    assert_eq!(exec_caller.caller_id, format!("reach:job:{exec_id}"));
    let sub_caller = live
        .gateway_caller(&kernel.router, None)
        .await
        .expect("owner Room job must be admitted to subscribe to peer kernel");
    assert_eq!(sub_caller.caller_id, format!("reach:job:{exec_id}"));

    // Row 2775: the job stays the owner's while a guest writes to the Room's agent. The agent
    // itself then works on the guest's words.
    let state = kernel.router.runtime_state();
    kernel.works_on_words_of(room, crate::session::PromptWriter::Guest);
    use crate::runtime::state::owner_consent::OwnerConsent;
    assert_eq!(
        state.owner_consent_of_agent(&room.agent_id),
        OwnerConsent::Guest
    );
    for caller in [live.caller(), health_caller.clone()] {
        let mut command = crate::runtime::command::KernelCommand::from_local_request(
            "from-the-job",
            None,
            None,
            &crate::local::LocalDaemonRequest::GetDaemonHealth(
                crate::local::GetDaemonHealthRequest,
            ),
        );
        command.caller = caller;
        assert_eq!(
            state.owner_consent(&command),
            OwnerConsent::OwnerAgentAutonomous,
            "{}",
            command.caller.caller_id
        );
    }
    assert!(
        state.owners_consent_of(&crate::runtime::kernel_gateway::Origin {
            grant_id: health_caller.caller_id.clone(),
            harness: "job".into(),
            background_work: health_caller.background_work.clone(),
        })
    );

    // 3. Human-only requests remain refused for the job identity.
    let human_only_request: crate::local::LocalDaemonRequest =
        serde_json::from_value(serde_json::json!({
            "OwnerVault": {"action": "reveal", "id": "entry-1"}
        }))
        .expect("OwnerVault request deserializes");
    let human_only = live
        .gateway_caller(&kernel.router, Some(&human_only_request))
        .await
        .expect_err("human-only gateway request must stay refused for owner Room job");
    assert_eq!(human_only.code, "kernel_access_human_only");

    // 4. Local kernel-scoped exec works with the inherited job identity too.
    let (mut job_socket, _) = connect_async(kernel.upgrade_with(&job_token))
        .await
        .expect("owner Room job token connects to local kernel WS");
    let local_exec = request(
        &mut job_socket,
        serde_json::json!({
            "type": "request",
            "request": {
                "RunCommand": {
                    "target": {"kind": "kernel"},
                    "operation": {
                        "operation": "exec_open",
                        "command": ["/bin/sh", "-c", "echo JOB_LOCAL_OK"]
                    }
                }
            }
        }),
    )
    .await;
    assert!(
        local_exec["error"].is_null(),
        "owner Room job local kernel exec should succeed: {local_exec}"
    );
    job_socket.close(None).await.unwrap();

    // 5. Enveloped placed jobs (wrapped for wire) never receive owner gateway reach,
    //    even if dispatched locally.
    let crate::local::LocalDaemonResponse::RunCommand {
        result: crate::local::RunCommandResult::ExecOpened { exec_id: placed_id },
    } = kernel
        .router
        .runtime_state()
        .run_command_for_client(
            &owner_caller,
            None,
            crate::local::RunCommandRequest {
                target: crate::local::CommandTarget::RoomWorkspace {
                    session_id: room.session_id.clone(),
                },
                operation: crate::local::RunCommandOperation::ExecOpenJob {
                    command: crate::jobs::wrap_command_for_wire(vec![
                        "/bin/sh".into(),
                        "-c".into(),
                        "sleep 60".into(),
                    ]),
                    needs: crate::local::JobNeeds::default(),
                },
                acting_agent: None,
            },
        )
        .await
        .expect("enveloped placed job opens")
    else {
        panic!("expected ExecOpened");
    };
    let placed_intent = kernel
        .router
        .runtime_state()
        .running_job(&placed_id)
        .expect("placed job running");
    assert!(
        !placed_intent.owner_gateway_reach,
        "enveloped placed job must never get owner gateway reach"
    );

    // 6. Once the owner Room job is cancelled/ended, gateway reach ends too.
    let _ = kernel
        .router
        .runtime_state()
        .run_command_for_client(
            &owner_caller,
            None,
            crate::local::RunCommandRequest {
                target: crate::local::CommandTarget::RoomWorkspace {
                    session_id: room.session_id.clone(),
                },
                operation: crate::local::RunCommandOperation::ExecCancel {
                    exec_id: exec_id.clone(),
                },
                acting_agent: None,
            },
        )
        .await;
    let _ = kernel
        .router
        .runtime_state()
        .run_command_for_client(
            &owner_caller,
            None,
            crate::local::RunCommandRequest {
                target: crate::local::CommandTarget::RoomWorkspace {
                    session_id: room.session_id.clone(),
                },
                operation: crate::local::RunCommandOperation::ExecCancel { exec_id: placed_id },
                acting_agent: None,
            },
        )
        .await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while kernel
        .router
        .runtime_state()
        .running_job(&exec_id)
        .is_some()
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let ended_err = live
        .gateway_caller(
            &kernel.router,
            Some(&crate::local::LocalDaemonRequest::GetDaemonHealth(
                crate::local::GetDaemonHealthRequest,
            )),
        )
        .await
        .expect_err("ended owner Room job must lose gateway reach");
    assert_eq!(ended_err.code, "kernel_access_ended");

    kernel.stop().await;
}
