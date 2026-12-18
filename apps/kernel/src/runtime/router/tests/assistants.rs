//! Row 1134 (`docs/ASSISTANTS.md`): assistants through the real router. The first one is made the
//! default, a second can take over the default, its thread is a hidden Room that no Rooms list shows,
//! and that Room hosts nothing but the thread.
use super::*;
use crate::local::{AssistantView, AssistantsResult};

async fn owner(
    router: &CommandRouter,
    value: serde_json::Value,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
    let mut command = KernelCommand::from_local_request(
        format!("assistants-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "assistants")
        .await;
    router.dispatch(command, request).await
}

async fn assistants(router: &CommandRouter, value: serde_json::Value) -> AssistantsResult {
    match owner(router, serde_json::json!({ "Assistants": value }))
        .await
        .unwrap()
    {
        LocalDaemonResponse::Assistants { result } => result,
        other => panic!("unexpected response {other:?}"),
    }
}

async fn listed(router: &CommandRouter) -> Vec<AssistantView> {
    match assistants(router, serde_json::json!({ "action": "list" })).await {
        AssistantsResult::Listed { assistants } => assistants,
        other => panic!("unexpected {other:?}"),
    }
}

const CHOICES: (&str, &str) = ("managed-dev-stub", "default");

fn app_on(home: &crate::test_support::TestWorktree) -> Arc<Mutex<DaemonApp>> {
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()))
}

fn router_on(home: &crate::test_support::TestWorktree) -> CommandRouter {
    CommandRouter::with_interactive_capacity(app_on(home), 4)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_prompt_makes_a_default_assistant_and_a_second_can_take_the_default() {
    let home = crate::test_support::TestWorktree::new("assistants_default");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    let AssistantsResult::Ensured {
        assistant: first,
        created: true,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("the first prompt makes one")
    };
    assert!(first.is_default);
    assert_eq!(first.name, "Assistant");
    let LocalDaemonResponse::AgentsListed { agents } = owner(
        &router,
        serde_json::json!({
            "ListAgents": { "session_id": first.thread.session_id },
        }),
    )
    .await
    .unwrap() else {
        panic!("agents")
    };
    assert_eq!(
        agents.iter().map(|agent| agent.alias()).collect::<Vec<_>>(),
        [Some("Assistant")],
        "its agent goes by its name"
    );
    assert!(
        home.path()
            .join("assistants")
            .join(&first.assistant_id)
            .is_dir(),
        "its own folder"
    );
    let AssistantsResult::Ensured {
        assistant: again,
        created: false,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("a second prompt finds it")
    };
    assert_eq!(again.assistant_id, first.assistant_id);

    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("a second assistant")
    };
    assert_eq!(second.name, "Assistant 2");
    assert!(
        !second.is_default,
        "the default stays until the person moves it"
    );
    let AssistantsResult::Updated { assistant: moved } = assistants(
        &router,
        serde_json::json!({
            "action": "set_default", "assistant_id": second.assistant_id,
        }),
    )
    .await
    else {
        panic!("the default moves")
    };
    assert!(moved.is_default);
    let all = listed(&router).await;
    assert_eq!(
        all.iter()
            .filter(|a| a.is_default)
            .map(|a| &a.assistant_id)
            .collect::<Vec<_>>(),
        [&second.assistant_id]
    );
    assert_eq!(all.len(), 2);

    let AssistantsResult::Updated { assistant: renamed } = assistants(
        &router,
        serde_json::json!({
            "action": "rename", "assistant_id": first.assistant_id, "name": "Research",
        }),
    )
    .await
    else {
        panic!("rename")
    };
    assert_eq!(renamed.name, "Research");
    // Whatever names an agent names the assistant: its thread's agent goes by its name.
    let LocalDaemonResponse::AgentsListed { agents } = owner(
        &router,
        serde_json::json!({
            "ListAgents": { "session_id": first.thread.session_id },
        }),
    )
    .await
    .unwrap() else {
        panic!("agents")
    };
    assert_eq!(
        agents.iter().map(|agent| agent.alias()).collect::<Vec<_>>(),
        [Some("Research")]
    );

    let AssistantsResult::Deleted { assistant_id } = assistants(
        &router,
        serde_json::json!({
            "action": "delete", "assistant_id": first.assistant_id,
        }),
    )
    .await
    else {
        panic!("delete")
    };
    assert_eq!(assistant_id, first.assistant_id);
    assert_eq!(
        listed(&router)
            .await
            .iter()
            .map(|a| &a.assistant_id)
            .collect::<Vec<_>>(),
        [&second.assistant_id]
    );
    assert!(
        !home
            .path()
            .join("assistants")
            .join(&first.assistant_id)
            .exists(),
        "its folder goes with it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_assistants_thread_room_is_in_no_rooms_list_and_hosts_nothing_else() {
    let home = crate::test_support::TestWorktree::new("assistants_hidden");
    let router = router_on(&home);
    let (provider, model) = CHOICES;
    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("an assistant")
    };
    let thread = &assistant.thread.session_id;

    let LocalDaemonResponse::SessionsListed { sessions } =
        owner(&router, serde_json::json!({ "ListSessions": null }))
            .await
            .unwrap()
    else {
        panic!("sessions")
    };
    assert!(
        sessions.iter().all(|session| session.id() != thread),
        "not in ListSessions"
    );
    let LocalDaemonResponse::RoomListSnapshot { snapshot } =
        owner(&router, serde_json::json!({ "GetRoomListSnapshot": null }))
            .await
            .unwrap()
    else {
        panic!("room list")
    };
    assert!(
        snapshot.sessions.iter().all(|row| &row.id != thread),
        "not a Room list row"
    );
    assert_eq!(
        snapshot
            .assistants
            .iter()
            .map(|a| &a.assistant_id)
            .collect::<Vec<_>>(),
        [&assistant.assistant_id],
        "listed as an assistant instead"
    );

    // Hidden from Room lists, but agents and other assistants message it by its id (row 1162).
    assert_eq!(
        router
            .runtime_state()
            .room_for_messages(thread)
            .expect("an assistant's Room takes messages")
            .id(),
        thread
    );
    assert!(router
        .runtime_state()
        .room_for_messages("no-such-room")
        .is_err());

    let spawn = owner(
        &router,
        serde_json::json!({ "SpawnAgent": { "session_id": thread, "provider": provider } }),
    )
    .await
    .unwrap_err();
    assert!(
        spawn.to_string().contains("no sub-agent of its own"),
        "{spawn}"
    );
    let workflow = owner(
        &router,
        serde_json::json!({ "CreateWorkflow": { "session_id": thread } }),
    )
    .await
    .unwrap_err();
    assert!(
        workflow.to_string().contains("no workflow of its own"),
        "{workflow}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_machines_owner_keeps_assistants() {
    let home = crate::test_support::TestWorktree::new("assistants_owner");
    let router = router_on(&home);
    let request = LocalDaemonRequest::Assistants(crate::local::AssistantsRequest::List);
    let command = remote_command_for_request(&request, Some("stranger"));
    let refused = router.dispatch(command, request).await.unwrap_err();
    assert!(
        refused.to_string().contains("only this machine's owner"),
        "{refused}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_assistants_run_gets_the_assistants_instructions() {
    let home = crate::test_support::TestWorktree::new("assistants_instructions");
    let app = app_on(&home);
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (provider, model) = CHOICES;
    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("an assistant")
    };
    let app = app.lock().await;
    let request = app
        .prepare_app_provider_launch_request(
            crate::provider::LaunchProviderRequest::new(
                &assistant.thread.session_id,
                provider,
                provider,
                "default",
                model,
            )
            .with_agent_id(&assistant.thread.agent_id),
            "assistant launch",
        )
        .unwrap();
    assert_eq!(
        request.provider_config_overrides.get("chariox.assistant"),
        Some(&serde_json::json!(true))
    );
}

/// The assistant learns its requests from its instructions (it has no source to read on a person's
/// machine): every request written there is one this machine takes.
#[test]
fn the_requests_in_an_assistants_instructions_are_real_requests() {
    let instructions = include_str!("../../../provider/assistant_runtime_instructions.md");
    let requests: Vec<&str> = instructions
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|code| code.starts_with("{\""))
        .collect();
    assert!(requests.len() >= 8, "{requests:?}");
    for request in requests {
        let value: serde_json::Value = serde_json::from_str(request)
            .unwrap_or_else(|error| panic!("{request} is not JSON: {error}"));
        serde_json::from_value::<LocalDaemonRequest>(value)
            .unwrap_or_else(|error| panic!("{request} is not a request: {error}"));
    }
}

/// Natural-words App and device prompts ("open the camera", "take a picture", "show me my photos")
/// must route through Chariox UI/room/device tools rather than OS desktop binaries or shell hacks,
/// and those tools must exist and be discoverable in a fresh assistant's MCP catalog.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_instructions_route_chariox_apps_through_ui_and_app_tools() {
    let instructions = include_str!("../../../provider/assistant_runtime_instructions.md");
    for required in [
        "ToolSearch",
        "chariox.tools.find",
        "chariox.ui_catalog",
        "chariox.ui_invoke",
        "app.open",
        "app.open_installed",
        "chariox.list_extensions",
        "chariox.request_extension",
        "chariox.commands.docs",
        "chariox.room.run_command",
        "camera",
        "chariox.notify_person",
        "chariox.messages.",
        "chariox.load_kernel_browser",
        "chariox.kernel_browser",
        "OS desktop binaries",
    ] {
        assert!(
            instructions.contains(required),
            "assistant instructions must include `{required}` for UI/App/device tool discovery"
        );
    }
    assert!(
        !instructions.contains("Apps of your own"),
        "assistant instructions must not say the assistant has no Apps of its own"
    );
    for required in [
        "chariox.request_popup",
        "view.browser_region",
        "wait:false",
        "done_text",
        "\"phone\"",
        "\"messages\"",
        "\"contacts\"",
        "\"store\"",
        "ToDo",
    ] {
        assert!(
            instructions.contains(required),
            "assistant instructions must include `{required}` for phone surfaces, ToDo, and browser handoff"
        );
    }
    assert!(
        !instructions.contains("call `request_popup`"),
        "assistant instructions must use canonical `chariox.request_popup`, not stripped bare alias"
    );
    assert!(
        !instructions.contains("Store, Messages, Phone"),
        "assistant instructions must not route built-in Store/Messages/Phone through app.open_installed"
    );

    let home = crate::test_support::TestWorktree::new("assistants_tool_catalog");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::clone(&app),
        4,
    ));
    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({ "action": "ensure_default", "provider": "dev-stub", "model": "model" }),
    )
    .await
    else {
        panic!("an assistant")
    };
    let assistant_token = {
        let mut app = app.lock().await;
        launch_test_provider(
            &mut app,
            &assistant.thread.session_id,
            &assistant.thread.agent_id,
            "dev-stub",
            "dev-stub",
            "model",
        )
        .runtime_mcp_auth_token()
        .unwrap()
        .to_string()
    };
    let response = crate::transport::mcp_server::handle_json_rpc_value(
        Arc::clone(&router),
        &assistant_token,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
    )
    .await
    .expect("tools/list should answer");
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("tools/list body should collect")
        .to_bytes();
    let payload: serde_json::Value =
        serde_json::from_slice(&body).expect("tools/list body should be JSON");
    let tools = payload["result"]["tools"]
        .as_array()
        .expect("tools/list should return tools");
    for tool_name in [
        "chariox.ui_catalog",
        "chariox.ui_invoke",
        "chariox.list_extensions",
        "chariox.request_extension",
        "chariox.commands.docs",
        "chariox.room.run_command",
        "chariox.notify_person",
        "chariox.load_kernel_browser",
    ] {
        assert!(
            tools
                .iter()
                .any(|tool| tool["name"].as_str() == Some(tool_name)),
            "assistant MCP catalog must expose `{tool_name}`"
        );
    }
    for ui_tool in ["chariox.ui_catalog", "chariox.ui_invoke"] {
        let description = tools
            .iter()
            .find(|tool| tool["name"].as_str() == Some(ui_tool))
            .and_then(|tool| tool["description"].as_str())
            .expect("ui tool should have description")
            .to_ascii_lowercase();
        for keyword in ["app", "camera", "open"] {
            assert!(
                description.contains(keyword),
                "`{ui_tool}` description must match `{keyword}` for ToolSearch discovery: {description}"
            );
        }
    }
}

/// Row 1162: an assistant has the owner's reach. Through its own run it does what Room agents are
/// fenced from (another Room's workflows, deleting a Room it did not make), and
/// changes its own standing as the person would; what the person's own client is refused stays
/// refused to it, and an ordinary agent keeps the Room fence.
#[test]
fn an_assistant_acts_with_the_owners_reach_and_keeps_the_owners_refusals() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(assistant_reach())
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

async fn assistant_reach() {
    let home = crate::test_support::TestWorktree::new("assistants_reach");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({ "action": "ensure_default", "provider": "dev-stub", "model": "model" }),
    )
    .await
    else {
        panic!("an assistant")
    };
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({ "action": "create", "provider": "dev-stub", "model": "model" }),
    )
    .await
    else {
        panic!("a second assistant")
    };
    let room = |app: &mut DaemonApp, name: &str| {
        let folder = home.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        crate::app::KernelSessionService::new(app)
            .create_session(CreateSessionRequest::new(folder.clone(), folder).with_alias(name))
            .unwrap()
    };
    let (other, worker, doomed, sitter_token, assistant_token) = {
        let mut app = app.lock().await;
        let (other, worker) = room(&mut app, "other");
        let (doomed, _) = room(&mut app, "doomed");
        let (sitter_room, sitter) = room(&mut app, "sitter");
        let token = |app: &mut DaemonApp, room: &str, agent: &str| {
            launch_test_provider(app, room, agent, "dev-stub", "dev-stub", "model")
                .runtime_mcp_auth_token()
                .unwrap()
                .to_string()
        };
        let sitter_token = token(&mut app, sitter_room.id(), sitter.id());
        let assistant_token = token(
            &mut app,
            &assistant.thread.session_id,
            &assistant.thread.agent_id,
        );
        (
            other.id().to_owned(),
            worker.id().to_owned(),
            doomed.id().to_owned(),
            sitter_token,
            assistant_token,
        )
    };
    let call = |token: String, request: serde_json::Value| {
        let router = router.clone();
        async move {
            router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox_kernel_request",
                    serde_json::json!({ "request": request }),
                )
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| {
                    if result.ok {
                        Ok(result.payload)
                    } else {
                        Err(result.payload.to_string())
                    }
                })
        }
    };
    let fenced = [
        serde_json::json!({ "ListWorkflowRegistry": { "session_id": other } }),
        serde_json::json!({ "CreateWorkflow": { "session_id": other } }),
    ];
    for request in &fenced {
        let refused = call(sitter_token.clone(), request.clone())
            .await
            .unwrap_err();
        assert!(
            refused.contains("outside the caller room") || refused.contains("unavailable"),
            "{request}: {refused}"
        );
        call(assistant_token.clone(), request.clone())
            .await
            .unwrap_or_else(|error| panic!("an assistant may {request}: {error}"));
    }
    call(
        assistant_token.clone(),
        serde_json::json!({ "DeleteSession": { "session_ref": doomed } }),
    )
    .await
    .expect("an assistant deletes a Room it did not make");
    // What the person does with the agents of a Room the assistant did not make (the live drill
    // found these refused while the assistant's commands carried an agent of their own).
    let hide = serde_json::json!({ "HideAgent": { "session_id": other, "agent_id": worker, "hidden": true } });
    let refused = call(sitter_token.clone(), hide.clone()).await.unwrap_err();
    assert!(!refused.is_empty());
    call(assistant_token.clone(), hide)
        .await
        .expect("an assistant hides an agent in a Room it did not make");
    call(
        assistant_token.clone(),
        serde_json::json!({ "SpawnAgent": { "session_id": other, "provider": "dev-stub", "alias": "added" } }),
    )
    .await
    .expect("an assistant adds an agent to a Room it did not make");
    let workflow = call(
        assistant_token.clone(),
        serde_json::json!({ "CreateWorkflow": { "session_id": other, "alias": "flow" } }),
    )
    .await
    .expect("an assistant makes a workflow there");
    let workflow_id = workflow["WorkflowCreated"]["workflow"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{workflow}"))
        .to_owned();
    call(
        assistant_token.clone(),
        serde_json::json!({ "AddWorkflowNode": { "session_id": other, "workflow_ref": workflow_id, "agent_id": worker } }),
    )
    .await
    .expect("an assistant binds that Room's agent as a workflow node");
    let person_only = call(
        assistant_token.clone(),
        serde_json::json!({ "UnlockCredentialVault": {
            "passphrase": "not-a-real-passphrase",
            "duration": { "kind": "until_kernel_stops" },
            "surface": "terminal",
        } }),
    )
    .await
    .unwrap_err();
    assert!(!person_only.is_empty());

    // Its own standing, as the person would change it.
    call(
        assistant_token.clone(),
        serde_json::json!({ "Assistants": { "action": "set_default", "assistant_id": second.assistant_id } }),
    )
    .await
    .expect("an assistant moves the default off itself");
    call(
        assistant_token.clone(),
        serde_json::json!({ "Assistants": { "action": "delete", "assistant_id": assistant.assistant_id } }),
    )
    .await
    .expect("an assistant deletes itself");
    let left = listed(&router).await;
    assert_eq!(
        left.iter()
            .map(|a| (&a.assistant_id, a.is_default))
            .collect::<Vec<_>>(),
        [(&second.assistant_id, true)]
    );
}

/// Row 1162: an owner's agent sends a request the same way from its tool and from its shell, so
/// it lists the person's cards, follows other Rooms' events and reads the person's machines (orch21
/// found all three refused from its shell).
#[test]
fn an_owners_agent_lists_cards_and_follows_other_rooms_as_its_run() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let home = crate::test_support::TestWorktree::new("assistants_cards");
                    let mut config = DaemonConfig::for_tests();
                    config.user_config_path = home.path().join("config.toml");
                    config.room_agent_tools = true;
                    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
                    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
                    let run = {
                        let mut app = app.lock().await;
                        let folder = home.path().to_string_lossy().into_owned();
                        let (room, agent) = crate::app::KernelSessionService::new(&mut app)
                            .create_session(CreateSessionRequest::new(folder.clone(), folder))
                            .unwrap();
                        launch_test_provider(
                            &mut app,
                            room.id(),
                            agent.id(),
                            "dev-stub",
                            "dev-stub",
                            "model",
                        )
                        .id()
                        .to_owned()
                    };
                    let reach = router.runtime_state().reach_caller_for_run(&run).unwrap();
                    let request = LocalDaemonRequest::ListOwnerInteractions(
                        crate::local::ListOwnerInteractionsRequest {},
                    );
                    let mut command =
                        KernelCommand::from_local_request("cards", None, None, &request);
                    router
                        .runtime_state()
                        .act_as_owner_agent(&reach, &mut command, &request);
                    let listed = router.dispatch(command, request).await.unwrap();
                    assert!(
                        matches!(listed, LocalDaemonResponse::OwnerInteractionsListed { .. }),
                        "{listed:?}"
                    );
                    // It follows another Room's agents from its shell as an external agent does
                    // (orch21: `events subscribe` was refused to an owner's agent).
                    let other = {
                        let mut app = app.lock().await;
                        let folder = home.path().join("other");
                        std::fs::create_dir_all(&folder).unwrap();
                        let folder = folder.to_string_lossy().into_owned();
                        crate::app::KernelSessionService::new(&mut app)
                            .create_session(CreateSessionRequest::new(folder.clone(), folder))
                            .unwrap()
                            .0
                            .id()
                            .to_owned()
                    };
                    let request =
                        LocalDaemonRequest::SubscribeEvents(crate::local::SubscribeEventsRequest {
                            targets: vec![crate::local::EventTarget {
                                kernel: "local".into(),
                                session_id: other,
                                agent_id: None,
                            }],
                            sources: vec![],
                            like: None,
                        });
                    let mut command =
                        KernelCommand::from_local_request("follow", None, None, &request);
                    router
                        .runtime_state()
                        .act_as_owner_agent(&reach, &mut command, &request);
                    let followed = router.dispatch(command, request).await.unwrap();
                    assert!(
                        matches!(followed, LocalDaemonResponse::EventSubscription { .. }),
                        "{followed:?}"
                    );
                    // And it reads the person's machines as its run (orch21: `chariox machine status`
                    // was refused control_plane_grant_required from its shell).
                    let request = LocalDaemonRequest::ControlPlane(
                        crate::local::ControlPlaneRequest::Capabilities {},
                    );
                    let mut command =
                        KernelCommand::from_local_request("machines", None, None, &request);
                    router
                        .runtime_state()
                        .act_as_owner_agent(&reach, &mut command, &request);
                    // A time-limit card is its to answer, but never its own (row 1162).
                    let own = LocalDaemonRequest::RespondToInteraction(
                        crate::local::RespondToInteractionRequest {
                            session_id: "room".into(),
                            interaction_id: format!("agent-deadline-ended-{}-1000", reach.agent_id),
                            choice_id: "extend".into(),
                            custom_reply: None,
                            passkey: None,
                            passkey_remember_minutes: None,
                        },
                    );
                    let refused = router
                        .runtime_state()
                        .authorize_reach_request(&reach.id, &own)
                        .unwrap_err();
                    assert!(
                        refused.to_string().contains("its own time limit"),
                        "{refused}"
                    );
                    let helper = LocalDaemonRequest::RespondToInteraction(
                        crate::local::RespondToInteractionRequest {
                            session_id: "room".into(),
                            interaction_id: "agent-deadline-ended-agent-helper-1000".into(),
                            choice_id: "dismiss".into(),
                            custom_reply: None,
                            passkey: None,
                            passkey_remember_minutes: None,
                        },
                    );
                    router
                        .runtime_state()
                        .authorize_reach_request(&reach.id, &helper)
                        .expect("another agent's time-limit card is the owner's agent's to answer");
                    let machines = router.dispatch(command, request).await.unwrap();
                    assert!(
                        matches!(machines, LocalDaemonResponse::ControlPlane { .. }),
                        "{machines:?}"
                    );
                })
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

/// Row 1176: an assistant reaches the person's App views (open, list, close, call) through its
/// run's reach; its call goes through the agent gates (approval and confirmation cards), never as
/// the person. An ordinary owner's agent is still refused the person's App views.
#[test]
fn an_assistant_reaches_the_persons_app_views_and_an_ordinary_agent_does_not() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .unwrap()
                .block_on(assistant_app_views())
        })
        .unwrap()
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

async fn assistant_app_views() {
    let home = crate::test_support::TestWorktree::new("assistants_app_views");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({ "action": "ensure_default", "provider": "dev-stub", "model": "model" }),
    )
    .await
    else {
        panic!("an assistant")
    };
    let (assistant_token, sitter_token) = {
        let mut app = app.lock().await;
        let folder = home.path().join("sitter");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let (room, sitter) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(folder.clone(), folder))
            .unwrap();
        let token = |app: &mut DaemonApp, room: &str, agent: &str| {
            launch_test_provider(app, room, agent, "dev-stub", "dev-stub", "model")
                .runtime_mcp_auth_token()
                .unwrap()
                .to_string()
        };
        (
            token(
                &mut app,
                &assistant.thread.session_id,
                &assistant.thread.agent_id,
            ),
            token(&mut app, room.id(), sitter.id()),
        )
    };
    let call = |token: String, request: serde_json::Value| {
        let router = router.clone();
        async move {
            router
                .dispatch_authenticated_runtime_tool_call(
                    &token,
                    "chariox_kernel_request",
                    serde_json::json!({ "request": request }),
                )
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| {
                    if result.ok {
                        Ok(result.payload)
                    } else {
                        Err(result.payload.to_string())
                    }
                })
        }
    };
    let list = serde_json::json!({ "ListUserAppViews": {} });
    let listed = call(assistant_token.clone(), list.clone())
        .await
        .expect("an assistant lists the person's App views");
    assert!(listed.get("UserAppViewsListed").is_some(), "{listed}");
    let refused = call(sitter_token, list).await.unwrap_err();
    assert!(refused.contains("User-domain"), "{refused}");
    // Its call goes to the gated assistant path: a view the person has not opened is unknown,
    // and nothing runs as the person.
    let called = call(
        assistant_token,
        serde_json::json!({ "CallUserAppView": { "view_id": "no-such-view", "method": "read", "input": {} } }),
    )
    .await
    .expect("the call is answered");
    assert_eq!(
        called["UserAppViewCallResult"]["error"]["code"], "unknown_view",
        "{called}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hidden_assistants_are_excluded_from_assistants_list_and_room_list_until_unhidden() {
    let home = crate::test_support::TestWorktree::new("assistants_hide_filter");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    let AssistantsResult::Ensured {
        assistant: first, ..
    } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("default assistant")
    };
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("second assistant")
    };

    assert_eq!(
        listed(&router)
            .await
            .iter()
            .map(|a| a.assistant_id.as_str())
            .collect::<Vec<_>>(),
        vec![first.assistant_id.as_str(), second.assistant_id.as_str()]
    );

    // Hide the second assistant's agent via HideAgent (reversible, never deletes).
    let hide_resp = owner(
        &router,
        serde_json::json!({
            "HideAgent": {
                "session_id": second.thread.session_id,
                "agent_id": second.thread.agent_id,
                "hidden": true,
            }
        }),
    )
    .await
    .unwrap();
    assert!(matches!(hide_resp, LocalDaemonResponse::AgentHidden { .. }));

    // Both Assistants(List) and GetRoomListSnapshot exclude the hidden assistant,
    // while its backing folder remains intact on disk.
    assert_eq!(
        listed(&router)
            .await
            .iter()
            .map(|a| a.assistant_id.as_str())
            .collect::<Vec<_>>(),
        vec![first.assistant_id.as_str()],
        "hidden assistant must not appear in Assistants(List)"
    );
    let LocalDaemonResponse::RoomListSnapshot { snapshot } =
        owner(&router, serde_json::json!({ "GetRoomListSnapshot": null }))
            .await
            .unwrap()
    else {
        panic!("room list")
    };
    assert_eq!(
        snapshot
            .assistants
            .iter()
            .map(|a| a.assistant_id.as_str())
            .collect::<Vec<_>>(),
        vec![first.assistant_id.as_str()],
        "hidden assistant must not appear in GetRoomListSnapshot"
    );
    assert!(
        home.path()
            .join("assistants")
            .join(&second.assistant_id)
            .exists(),
        "hiding an assistant must never delete its folder"
    );

    // Unhiding restores it cleanly to both Assistants(List) and GetRoomListSnapshot.
    owner(
        &router,
        serde_json::json!({
            "HideAgent": {
                "session_id": second.thread.session_id,
                "agent_id": second.thread.agent_id,
                "hidden": false,
            }
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        listed(&router)
            .await
            .iter()
            .map(|a| a.assistant_id.as_str())
            .collect::<Vec<_>>(),
        vec![first.assistant_id.as_str(), second.assistant_id.as_str()],
        "unhiding must restore the assistant to Assistants(List)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hiding_default_assistant_preserves_default_across_ensure_default_create_and_unhide() {
    let home = crate::test_support::TestWorktree::new("assistants_hide_default");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    let AssistantsResult::Ensured {
        assistant: first,
        created,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("default assistant")
    };
    assert!(created);
    assert!(first.is_default);

    // Hide the default assistant: it disappears from visible lists, but remains the stored default.
    owner(
        &router,
        serde_json::json!({
            "HideAgent": {
                "session_id": first.thread.session_id,
                "agent_id": first.thread.agent_id,
                "hidden": true,
            }
        }),
    )
    .await
    .unwrap();
    assert!(
        listed(&router).await.is_empty(),
        "hidden default assistant must not appear in Assistants(List)"
    );

    // ensure_default must return the existing hidden default instead of creating a replacement.
    let AssistantsResult::Ensured {
        assistant: ensured,
        created: ensured_created,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("ensure_default")
    };
    assert!(!ensured_created, "must reuse existing hidden default");
    assert_eq!(ensured.assistant_id, first.assistant_id);
    assert!(ensured.is_default);

    // Creating a second assistant with make_default=false must not steal default from the hidden one.
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "provider": provider, "model": model, "make_default": false,
        }),
    )
    .await
    else {
        panic!("second assistant")
    };
    assert!(
        !second.is_default,
        "creating a non-default assistant must not clobber a hidden default"
    );

    // Unhiding restores the original assistant as the sole default.
    owner(
        &router,
        serde_json::json!({
            "HideAgent": {
                "session_id": first.thread.session_id,
                "agent_id": first.thread.agent_id,
                "hidden": false,
            }
        }),
    )
    .await
    .unwrap();
    let after = listed(&router).await;
    assert_eq!(
        after
            .iter()
            .map(|a| (a.assistant_id.as_str(), a.is_default))
            .collect::<Vec<_>>(),
        vec![
            (first.assistant_id.as_str(), true),
            (second.assistant_id.as_str(), false),
        ]
    );
}
