// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1134 (`docs/ASSISTANTS.md`): assistants through the real router. The first one is made the
//! default, a second can take over the default, its thread is a hidden Room that no Rooms list shows,
//! and the thread has only one root.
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
        AssistantsResult::Listed { assistants, .. } => assistants,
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
async fn an_assistants_thread_room_is_in_no_rooms_list_and_has_one_root() {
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
        spawn
            .to_string()
            .contains("an assistant thread has one root"),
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

/// The machine's account changes from one person to the next, as signing out and in does.
async fn sign_in(app: &Arc<Mutex<DaemonApp>>, person: &str) {
    let mut app = app.lock().await;
    app.persist_cloud_relay_profile(None).unwrap();
    let kernel_id = Some(app.config().daemon_id.clone());
    app.persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
        user_id: person.into(),
        realm_id: "realm".into(),
        kernel_id,
        ..Default::default()
    }))
    .unwrap();
}

async fn ensured(router: &CommandRouter) -> (AssistantView, bool) {
    let (provider, model) = CHOICES;
    let request = serde_json::json!({
        "action": "ensure_default", "provider": provider, "model": model,
    });
    match assistants(router, request).await {
        AssistantsResult::Ensured { assistant, created } => (assistant, created),
        other => panic!("unexpected {other:?}"),
    }
}

/// The default the caller's client reads from the list, which names every assistant here.
async fn listed_default(router: &CommandRouter, of: usize) -> Option<String> {
    let all = listed(router).await;
    assert_eq!(all.len(), of, "every assistant stays listed");
    let mut defaults = all.into_iter().filter(|a| a.is_default);
    let default = defaults.next().map(|a| a.assistant_id);
    assert!(defaults.next().is_none(), "one default at most");
    default
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_person_on_the_machine_has_a_default_assistant_they_can_prompt() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("assistants_two_people");
    let app = app_on(&home);
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let opens = |assistant: &AssistantView| {
        owner(
            &router,
            serde_json::json!({ "GetSessionState": { "session_id": assistant.thread.session_id } }),
        )
    };
    // Made before the first sign-in, it goes with the first person.
    let (first, created) = ensured(&router).await;
    assert!(created);
    sign_in(&app, "first-person").await;
    assert_eq!(
        listed_default(&router, 1).await.as_ref(),
        Some(&first.assistant_id)
    );

    sign_in(&app, "second-person").await;
    assert_eq!(listed_default(&router, 1).await, None);
    let (second, created) = ensured(&router).await;
    assert!(created, "the second person gets one of their own");
    assert_ne!(second.assistant_id, first.assistant_id);
    assert!(second.is_default);
    opens(&second).await.expect("and can use its thread");
    assert_eq!(
        listed_default(&router, 2).await.as_ref(),
        Some(&second.assistant_id)
    );
    let refused = owner(
        &router,
        serde_json::json!({ "Assistants": {
            "action": "set_default", "assistant_id": first.assistant_id,
        } }),
    )
    .await
    .unwrap_err();
    assert!(refused.to_string().contains("one of your own"), "{refused}");
    let (again, created) = ensured(&router).await;
    assert!(!created);
    assert_eq!(again.assistant_id, second.assistant_id);

    sign_in(&app, "first-person").await;
    let (back, created) = ensured(&router).await;
    assert!(!created, "the first person's default stayed theirs");
    assert_eq!(back.assistant_id, first.assistant_id);
    opens(&back).await.expect("and is still usable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_person_whose_default_is_gone_gets_their_first_assistant_back_as_default() {
    let home = crate::test_support::TestWorktree::new("assistants_default_gone");
    let router = router_on(&home);
    let (provider, model) = CHOICES;
    let (first, _) = ensured(&router).await;
    let create = serde_json::json!({ "action": "create", "provider": provider, "model": model });
    let AssistantsResult::Created { assistant: second } = assistants(&router, create.clone()).await
    else {
        panic!("a second assistant")
    };
    let AssistantsResult::Created { assistant: third } = assistants(&router, create).await else {
        panic!("a third assistant")
    };
    assert_ne!(third.assistant_id, second.assistant_id);
    let delete = serde_json::json!({ "action": "delete", "assistant_id": first.assistant_id });
    assistants(&router, delete).await;
    assert_eq!(
        listed_default(&router, 2).await.as_deref(),
        Some(second.assistant_id.as_str())
    );
    assert_eq!(listed(&router).await[0].default_since_ms, Some(0));
    let (next, created) = ensured(&router).await;
    assert!(!created);
    assert!(next.is_default);
    assert_eq!(next.assistant_id, second.assistant_id);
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
    let instructions =
        include_str!("../../../../base/src/provider/assistant_runtime_instructions.md");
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

/// An Assistant starts its provider in the background; a message sent before that has finished is
/// queued and does not start its turn at once.
async fn wait_for_early_start(app: &Arc<Mutex<DaemonApp>>, assistant: &AssistantView) {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !session_runs(app, &assistant.thread.session_id)
            .await
            .iter()
            .any(|run| run.state() == crate::provider::ProviderRunState::Running)
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the Assistant's early provider start should finish");
}

/// Natural-words App and device prompts ("open the camera", "take a picture", "show me my photos")
/// must route through Chariox UI/room/device tools rather than OS desktop binaries or shell hacks,
/// and those tools must exist and be discoverable in a fresh assistant's MCP catalog.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_instructions_route_chariox_apps_through_ui_and_app_tools() {
    let instructions =
        include_str!("../../../../base/src/provider/assistant_runtime_instructions.md");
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
        "chariox.call.request",
        "chariox.call.place",
        "regular phone call",
        "never to place a call",
    ] {
        assert!(
            instructions.contains(required),
            "assistant instructions must include `{required}` for phone surfaces, calling, ToDo, and browser handoff"
        );
    }
    let live_voice_rules = crate::voice::conversation::conversation_instructions("Test Assistant");
    assert!(
        live_voice_rules.contains("placing a phone call")
            && live_voice_rules.contains("without asking to confirm first"),
        "live voice conversation instructions must pass phone call requests straight through without confirming: {live_voice_rules}"
    );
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
    wait_for_early_start(&app, &assistant).await;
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
    wait_for_early_start(&app, &assistant).await;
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
        serde_json::json!({ "HideAgent": { "session_id": other, "agent_id": worker, "hidden": false } }),
    ];
    // Row 2823: an agent in another Room reaches them too, for the owner.
    for request in &fenced {
        for token in [&sitter_token, &assistant_token] {
            call(token.clone(), request.clone())
                .await
                .unwrap_or_else(|error| panic!("an agent of the owner may {request}: {error}"));
        }
    }
    // On a guest's words the Room is its limit again.
    let (sitter_room, sitter) = {
        let mut app = app.lock().await;
        let run = app
            .providers()
            .list_runs()
            .into_iter()
            .find(|run| run.runtime_mcp_auth_token() == Some(sitter_token.as_str()))
            .unwrap();
        let ids = (
            run.session_id().to_owned(),
            run.agent_instance_id().unwrap().to_owned(),
        );
        crate::test_support::admit_room_test_turn(&mut app, &ids.0, &ids.1);
        ids
    };
    router
        .runtime_state()
        .note_someone_writes(
            &sitter_room,
            &sitter,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .expect("the agent has a turn to write into");
    for request in &fenced {
        let refused = call(sitter_token.clone(), request.clone())
            .await
            .unwrap_err();
        assert!(
            refused.contains("outside the caller room")
                || refused.contains("unavailable")
                || refused.contains("A guest asked for this."),
            "{request}: {refused}"
        );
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
                            username: None,
                            passkey: None,
                            passkey_remember_minutes: None,
                            files: None,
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
                            username: None,
                            passkey: None,
                            passkey_remember_minutes: None,
                            files: None,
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
    wait_for_early_start(&app, &assistant).await;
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
    // So does any agent of the owner (row 2823).
    let listed = call(sitter_token, list)
        .await
        .expect("a Room agent of the owner lists the person's App views");
    assert!(listed.get("UserAppViewsListed").is_some(), "{listed}");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hiding_default_assistant_routes_to_first_visible_and_unhide_restores_it() {
    let home = crate::test_support::TestWorktree::new("assistants_hide_default_visible_fallback");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    let (first, _) = ensured(&router).await;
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
    assert!(!second.is_default);

    let AssistantsResult::Created { assistant: third } = assistants(
        &router,
        serde_json::json!({"action":"create","provider":provider,"model":model}),
    )
    .await
    else {
        panic!("third assistant")
    };
    // Hide the default assistant while two others are visible.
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

    // The list marks the first visible assistant as default so the page routes home prompts to it
    // instead of offering a new assistant.
    let visible = listed(&router).await;
    assert_eq!(visible.len(), 2);
    assert_eq!(visible[0].assistant_id, second.assistant_id);
    assert!(visible[0].is_default);
    assert_eq!(visible[0].default_since_ms, Some(0));

    // ensure_default also returns the first visible assistant rather than the hidden one.
    let (ensured_while_hidden, created) = ensured(&router).await;
    assert!(!created);
    assert_eq!(ensured_while_hidden.assistant_id, second.assistant_id);
    assert!(ensured_while_hidden.is_default);

    // Unhiding restores the original stored default.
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
            (third.assistant_id.as_str(), false),
        ]
    );
}

async fn session_runs(
    app: &Arc<Mutex<DaemonApp>>,
    session_id: &str,
) -> Vec<crate::provider::RuntimeProviderRun> {
    app.lock()
        .await
        .providers()
        .list_runs()
        .into_iter()
        .filter(|run| run.session_id() == session_id)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_prewarm_starts_provider_once_is_idempotent_and_reused_by_first_turn() {
    let home = crate::test_support::TestWorktree::new("assistant_prewarm_idempotent");
    let app = app_on(&home);
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (provider, model) = CHOICES;

    let AssistantsResult::Ensured {
        assistant,
        created: true,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("expected ensured default assistant")
    };

    // Repeated ensure_default and multiple attaches must remain idempotent and never spawn duplicates.
    let _ = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await;
    let LocalDaemonResponse::SessionAttached { attachment } = owner(
        &router,
        serde_json::json!({
            "AttachToSession": {
                "session_id": assistant.thread.session_id,
                "client_id": "prewarm-client-1",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .unwrap() else {
        panic!("expected SessionAttached")
    };
    let _ = owner(
        &router,
        serde_json::json!({
            "AttachToSession": {
                "session_id": assistant.thread.session_id,
                "client_id": "prewarm-client-2",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .unwrap();

    // Pre-warm must start a live Running provider run BEFORE any prompt is submitted.
    let warmed_run_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let runs = session_runs(&app, &assistant.thread.session_id).await;
            if let Some(run) = runs
                .iter()
                .find(|r| r.state() == crate::provider::ProviderRunState::Running)
            {
                break run.id().to_string();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("assistant provider run should pre-warm to Running before Turn 1");

    let runs_before_turn = session_runs(&app, &assistant.thread.session_id).await;
    assert_eq!(
        runs_before_turn.len(),
        1,
        "repeated ensure_default and attach must not spawn duplicate provider runs"
    );
    assert!(
        runs_before_turn[0].is_assistant(),
        "pre-warmed Assistant run must carry assistant identity for prompt instructions and UI tools"
    );

    // Cold Turn 1 must reuse the exact pre-warmed provider run without spawning a second one.
    owner(
        &router,
        serde_json::json!({
            "SubmitPrompt": {
                "session_id": assistant.thread.session_id,
                "attachment_id": attachment.id(),
                "target_agent_id": assistant.thread.agent_id,
                "prompt": "hello from prewarmed turn 1",
            }
        }),
    )
    .await
    .unwrap();

    let runs_after_turn = session_runs(&app, &assistant.thread.session_id).await;
    assert_eq!(
        runs_after_turn.len(),
        1,
        "Turn 1 must reuse the pre-warmed provider run"
    );
    assert_eq!(runs_after_turn[0].id(), warmed_run_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_prewarm_retires_unused_run_after_idle_ttl_and_relaunches_on_next_prompt() {
    let home = crate::test_support::TestWorktree::new("assistant_prewarm_idle_ttl");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.provider_process_idle_ttl_ms = 50;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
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
        panic!("expected ensured default assistant")
    };
    let LocalDaemonResponse::SessionAttached { attachment } = owner(
        &router,
        serde_json::json!({
            "AttachToSession": {
                "session_id": assistant.thread.session_id,
                "client_id": "prewarm-idle-client",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .unwrap() else {
        panic!("expected SessionAttached")
    };

    let warmed_run_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let runs = session_runs(&app, &assistant.thread.session_id).await;
            if let Some(run) = runs
                .iter()
                .find(|r| r.state() == crate::provider::ProviderRunState::Running)
            {
                break run.id().to_string();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("assistant run should pre-warm before idle TTL check");

    // Even with an attached client, an unused pre-warmed run must terminate its OS process once idle TTL elapses.
    let future_now = crate::session::unix_epoch_ms().saturating_add(500);
    router
        .runtime_state()
        .reap_idle_provider_processes(future_now)
        .await
        .unwrap();

    let runs_after_ttl = session_runs(&app, &assistant.thread.session_id).await;
    let retired = runs_after_ttl
        .iter()
        .find(|r| r.id() == warmed_run_id)
        .expect("pre-warmed run record should remain");
    assert_eq!(
        retired.state(),
        crate::provider::ProviderRunState::Ended,
        "unused pre-warmed run must terminate after provider_process_idle_ttl_ms"
    );

    // Submitting a prompt after idle retirement transparently launches a fresh run without error.
    owner(
        &router,
        serde_json::json!({
            "SubmitPrompt": {
                "session_id": assistant.thread.session_id,
                "attachment_id": attachment.id(),
                "target_agent_id": assistant.thread.agent_id,
                "prompt": "wake after idle retire",
            }
        }),
    )
    .await
    .unwrap();
    let runs_after_wake = session_runs(&app, &assistant.thread.session_id).await;
    assert!(
        runs_after_wake
            .iter()
            .any(|r| r.state() == crate::provider::ProviderRunState::Running),
        "submitting after idle retirement must launch a live provider run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_prewarm_noop_when_provider_unavailable_and_coalesces_mid_prewarm_submit() {
    // 1. Unavailable provider (no Claude account configured) must silently no-op on create/attach.
    let home = crate::test_support::TestWorktree::new("assistant_prewarm_unavailable");
    let app = app_on(&home);
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let AssistantsResult::Created { assistant } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "provider": "claude", "model": "default",
        }),
    )
    .await
    else {
        panic!("creating assistant with unconfigured provider must still succeed")
    };
    let LocalDaemonResponse::SessionAttached {
        attachment: unavail_attachment,
    } = owner(
        &router,
        serde_json::json!({
            "AttachToSession": {
                "session_id": assistant.thread.session_id,
                "client_id": "unavail-client",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .expect("attaching to assistant with unavailable provider must succeed")
    else {
        panic!("expected SessionAttached")
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let runs = session_runs(&app, &assistant.thread.session_id).await;
    assert!(
        runs.iter()
            .all(|r| r.state() != crate::provider::ProviderRunState::Starting),
        "failed background pre-warm must not leave a stuck Starting run"
    );
    let LocalDaemonResponse::RuntimeNotices { notices } = owner(
        &router,
        serde_json::json!({
            "PollRuntimeNotices": {
                "session_id": assistant.thread.session_id,
                "attachment_id": unavail_attachment.id(),
            }
        }),
    )
    .await
    .unwrap() else {
        panic!("expected RuntimeNotices")
    };
    assert!(
        notices.is_empty(),
        "silent background pre-warm no-op must not emit error notices: {notices:?}"
    );

    // 2. SubmitPrompt arriving immediately mid-prewarm must await/coalesce cleanly without duplicates.
    let home2 = crate::test_support::TestWorktree::new("assistant_prewarm_midflight");
    let mut config2 = DaemonConfig::for_tests();
    config2.user_config_path = home2.path().join("config.toml");
    config2.provider_runtime_init_delay_ms = 200;
    let app2 = Arc::new(Mutex::new(DaemonApp::bootstrap(config2).unwrap()));
    let router2 = CommandRouter::with_interactive_capacity(Arc::clone(&app2), 4);
    let (provider, model) = CHOICES;
    let AssistantsResult::Ensured {
        assistant: assistant2,
        ..
    } = assistants(
        &router2,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("expected ensured default assistant")
    };
    let LocalDaemonResponse::SessionAttached { attachment } = owner(
        &router2,
        serde_json::json!({
            "AttachToSession": {
                "session_id": assistant2.thread.session_id,
                "client_id": "midflight-client",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .unwrap() else {
        panic!("expected SessionAttached")
    };
    // Wait until background pre-warm has entered Starting so SubmitPrompt exercises mid-prewarm coalescing.
    let prewarming_run_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let runs = session_runs(&app2, &assistant2.thread.session_id).await;
            if let Some(run) = runs
                .iter()
                .find(|r| r.state() == crate::provider::ProviderRunState::Starting)
            {
                break run.id().to_string();
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("assistant pre-warm should enter Starting before mid-flight SubmitPrompt");
    owner(
        &router2,
        serde_json::json!({
            "SubmitPrompt": {
                "session_id": assistant2.thread.session_id,
                "attachment_id": attachment.id(),
                "target_agent_id": assistant2.thread.agent_id,
                "prompt": "immediate turn 1 during prewarm",
            }
        }),
    )
    .await
    .expect("SubmitPrompt arriving mid-prewarm must coalesce cleanly");

    // Wait for pre-warm to finish and promote the queued Turn 1 onto the single coalesced run.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let runs = session_runs(&app2, &assistant2.thread.session_id).await;
            let running = runs
                .iter()
                .any(|r| r.state() == crate::provider::ProviderRunState::Running);
            let promoted = match owner(
                &router2,
                serde_json::json!({
                    "GetSessionState": { "session_id": assistant2.thread.session_id }
                }),
            )
            .await
            {
                Ok(LocalDaemonResponse::SessionState { session, .. }) => session
                    .queued_prompts_for_agent(&assistant2.thread.agent_id)
                    .is_none_or(|queued| queued.is_empty()),
                _ => false,
            };
            if running && promoted {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("mid-prewarm queued Turn 1 must promote onto the pre-warmed run once Running");

    let runs2 = session_runs(&app2, &assistant2.thread.session_id).await;
    assert_eq!(
        runs2.len(),
        1,
        "mid-prewarm SubmitPrompt must reuse the single coalesced provider run"
    );
    assert_eq!(
        runs2[0].id(),
        prewarming_run_id,
        "Turn 1 must coalesce onto the exact pre-warming run ID"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_room_attach_does_not_prewarm_provider() {
    let home = crate::test_support::TestWorktree::new("ordinary_room_no_prewarm");
    let app = app_on(&home);
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let LocalDaemonResponse::SessionCreated { session, .. } = owner(
        &router,
        serde_json::json!({
            "CreateSession": {
                "workspace_id": home.path().display().to_string(),
                "worktree_id": home.path().display().to_string(),
            }
        }),
    )
    .await
    .unwrap() else {
        panic!("expected SessionCreated")
    };
    owner(
        &router,
        serde_json::json!({
            "AttachToSession": {
                "session_id": session.id(),
                "client_id": "room-client",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .unwrap();

    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let runs = session_runs(&app, session.id()).await;
    assert!(
        runs.is_empty(),
        "attaching to an ordinary Room must not pre-warm a provider run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_prewarm_revalidates_profile_after_credential_prep_and_does_not_revert_model() {
    let home = crate::test_support::TestWorktree::new("assistant_prewarm_profile_revalidate");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.provider_process_idle_ttl_ms = 50;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (provider, initial_model) = CHOICES;

    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": initial_model,
        }),
    )
    .await
    else {
        panic!("expected ensured default assistant")
    };

    // Wait for the initial pre-warm run, then retire it via idle TTL so the next attach starts a
    // fresh background pre-warm with no live run yet.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let runs = session_runs(&app, &assistant.thread.session_id).await;
            if runs
                .iter()
                .any(|r| r.state() == crate::provider::ProviderRunState::Running)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("initial pre-warm should reach Running");

    let future_now = crate::session::unix_epoch_ms().saturating_add(500);
    router
        .runtime_state()
        .reap_idle_provider_processes(future_now)
        .await
        .unwrap();

    // Arm the pause right after background credential preparation so we can simulate a model
    // change arriving while credential prep is blocked and before any new run is created.
    let (entered_rx, release_tx) = crate::runtime::state::arm_assistant_prewarm_prep_pause_for_test(
        &assistant.thread.session_id,
        &assistant.thread.agent_id,
    );

    owner(
        &router,
        serde_json::json!({
            "AttachToSession": {
                "session_id": assistant.thread.session_id,
                "client_id": "revalidate-client",
                "capability_level": "FullTerminal",
            }
        }),
    )
    .await
    .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(5), entered_rx)
        .await
        .expect("background pre-warm should pause right after credential prep")
        .expect("pause sender should signal");

    // Change the Assistant's model while pre-warm is blocked after prep and no live run exists.
    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "model": "updated-model",
            }
        }),
    )
    .await
    .expect("updating Assistant model during blocked pre-warm prep must succeed");

    let _ = release_tx.send(());

    // Pre-warm must discard the stale preparation, rebuild on `updated-model`, and never revert
    // the durable agent profile back to `default`.
    let updated_run = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let runs = session_runs(&app, &assistant.thread.session_id).await;
            if let Some(run) = runs
                .into_iter()
                .find(|r| r.state() == crate::provider::ProviderRunState::Running)
            {
                break run;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("rebuilt pre-warm run should reach Running");

    assert!(
        updated_run.is_assistant(),
        "rebuilt pre-warmed run must retain assistant identity"
    );
    assert_eq!(
        updated_run.model(),
        "updated-model",
        "pre-warm must launch the updated model instead of the stale pre-prep profile"
    );
    let current_agent = app
        .lock()
        .await
        .agents()
        .get_agent(&assistant.thread.agent_id)
        .expect("assistant agent should exist");
    assert_eq!(
        current_agent.model(),
        Some("updated-model"),
        "pre-warm completion must not revert the durable agent model"
    );
}

/// Gives every account of `provider` a model list with `models`, as a live read would, so a switch
/// does not depend on what is installed or signed in on this machine.
async fn offer_models(app: &Arc<Mutex<DaemonApp>>, provider: &str, models: &[&str]) {
    let app = app.lock().await;
    let family = crate::provider::canonical_provider_family(provider).unwrap();
    let models: std::collections::BTreeMap<_, _> = models
        .iter()
        .map(|id| {
            let model = crate::provider::OpenCodeProviderModel {
                id: id.to_string(),
                name: id.to_string(),
                status: "active".to_string(),
                aliases: Vec::new(),
                limit: None,
                variants: Default::default(),
                service_tiers: Vec::new(),
                default_service_tier: None,
            };
            (id.to_string(), model)
        })
        .collect();
    let first = models.keys().next().unwrap().clone();
    let catalog = crate::provider::OpenCodeProviderCatalog {
        all: vec![crate::provider::OpenCodeProviderInfo {
            id: provider.to_string(),
            name: provider.to_string(),
            remote_machine_aliases: Vec::new(),
            models,
        }],
        default: std::collections::BTreeMap::from([(provider.to_string(), first)]),
        connected: vec![provider.to_string()],
    };
    let accounts = app.provider_account_profile_registry().list_all().unwrap();
    for account in accounts.iter().filter(|account| account.provider == family) {
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some(provider.to_string()),
            account_profiles: std::collections::BTreeMap::from([(
                family.to_string(),
                account.profile_id.clone(),
            )]),
            ..Default::default()
        };
        app.provider_catalog_projection_store().update_scoped(
            &crate::runtime::provider_catalog_control::provider_catalog_cache_key(
                &account.owner_user_id,
                &request,
            ),
            catalog.clone(),
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_463_switching_assistant_provider_away_and_back_restores_conversation_link() {
    let home = crate::test_support::TestWorktree::new("row_463_assistant_provider_roundtrip");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (provider, initial_model) = CHOICES;

    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": initial_model,
        }),
    )
    .await
    else {
        panic!("expected ensured default assistant")
    };

    offer_models(&app, "claude", &["opus", "sonnet"]).await;
    offer_models(&app, "codex", &["gpt-5.5"]).await;

    // Put the assistant on Claude with an established conversation link.
    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "claude",
                "model": "sonnet",
            }
        }),
    )
    .await
    .expect("switching assistant to claude should succeed");
    {
        let guard = app.lock().await;
        let durable = guard.durable_state_store();
        let claude_account = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap()
            .provider_account_profile()
            .to_string();
        guard
            .agents()
            .set_agent_provider_resume_state_durably(
                &durable,
                &assistant.thread.agent_id,
                crate::provider::ProviderResumeState::from_claude_session_id("claude-conv-463"),
                "claude-run-463",
                ("claude", claude_account.as_str()),
            )
            .unwrap();
    }

    // Switch away to Codex (for example an accidental tap or temporary switch).
    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "codex",
                "model": "gpt-5.5",
            }
        }),
    )
    .await
    .expect("switching assistant to codex should succeed");

    // Simulate a Codex turn establishing its own conversation link while Claude's is remembered.
    {
        let guard = app.lock().await;
        let switched = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap();
        assert!(
            switched.provider_resume_state().is_empty(),
            "codex must not inherit claude's active session"
        );
        let durable = guard.durable_state_store();
        let codex_account = switched.provider_account_profile().to_string();
        guard
            .agents()
            .set_agent_provider_resume_state_durably(
                &durable,
                &assistant.thread.agent_id,
                crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-463"),
                "codex-run-463",
                ("codex", codex_account.as_str()),
            )
            .unwrap();
    }

    // Restart the kernel from durable state before switching back.
    drop(router);
    drop(app);
    let restarted = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let restarted_router = CommandRouter::with_interactive_capacity(Arc::clone(&restarted), 4);
    offer_models(&restarted, "claude", &["opus", "sonnet"]).await;
    offer_models(&restarted, "codex", &["gpt-5.5"]).await;

    owner(
        &restarted_router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "claude",
                "model": "opus",
            }
        }),
    )
    .await
    .expect("switching assistant back to claude should succeed");
    {
        let guard = restarted.lock().await;
        let agent = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap();
        assert_eq!(
            agent.provider_resume_state().claude_session_id(),
            Some("claude-conv-463"),
            "switching back to claude must restore its earlier conversation link even after restart"
        );
        assert_eq!(agent.provider_resume_state().codex_thread_id(), None);
    }

    // Switching back to Codex restores Codex's earlier link too.
    owner(
        &restarted_router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "codex",
                "model": "gpt-5.5",
            }
        }),
    )
    .await
    .expect("switching assistant back to codex should succeed");
    {
        let guard = restarted.lock().await;
        let agent = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap();
        assert_eq!(
            agent.provider_resume_state().codex_thread_id(),
            Some("codex-thread-463"),
            "switching back to codex must restore its earlier conversation link"
        );
        assert_eq!(agent.provider_resume_state().claude_session_id(), None);
    }
}

/// Row 2552: emails written in the owner's name must end with the owner's own name (from profile
/// or mail sender name) without asking, or end cleanly without a dangling greeting when unknown;
/// SMS tools must not add a signature unless asked.
#[test]
fn row_2552_assistant_and_sms_instructions_cover_email_sign_off_and_sms_no_signature() {
    let instructions =
        include_str!("../../../../base/src/provider/assistant_runtime_instructions.md");
    assert!(
        instructions.contains("end it with their own name")
            && instructions.contains("dangling closing greeting"),
        "assistant instructions must cover email sign-off and unknown-name fallback"
    );
    assert!(
        instructions.contains("do not add a signature to an SMS unless asked"),
        "assistant instructions must forbid unrequested SMS signatures"
    );

    let sms_specs = crate::transport::runtime_tools::messages_tool_specs();
    for tool in [
        crate::transport::runtime_tools::MESSAGES_SEND,
        crate::transport::runtime_tools::MESSAGES_PROPOSE_REPLY,
    ] {
        let spec = sms_specs
            .iter()
            .find(|spec| spec.name == tool)
            .unwrap_or_else(|| panic!("missing SMS tool spec `{tool}`"));
        assert!(
            spec.description.contains("Do not add a closing signature"),
            "SMS tool `{tool}` must state not to add a closing signature unless asked"
        );
    }
}

/// Row 2552: an Assistant turn receives `<chariox-owner-profile>` from Contacts My Card first,
/// falling back to the Chariox profile slug, while Room agents and CompletionCheck turns do not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2552_assistant_hidden_context_carries_owner_name_from_my_card_or_profile() {
    let home = crate::test_support::TestWorktree::new("assistants_owner_profile_2552");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url: "https://cloud.example.test".to_string(),
        email: "elena@example.test".to_string(),
        account_id: "account-2552".to_string(),
        user_id: "user-2552".to_string(),
        account_slug: "elena-vance".to_string(),
        realm_id: "realm-2552".to_string(),
        relay_url: "wss://relay.example.test".to_string(),
        issuer_id: "issuer-2552".to_string(),
        ..Default::default()
    });
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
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

    // Normal Room agent for comparison (must NOT receive assistant owner profile context).
    let (room_session, room_agent) = {
        let mut app = app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                home.path().to_string_lossy(),
                home.path().to_string_lossy(),
            ))
            .expect("room session")
    };
    let _ = room_session;

    let runtime = router.runtime_state().clone();

    // 1. Without My Card, Assistant falls back to sanitized cloud_relay.account_slug ("Elena Vance").
    let from_profile = runtime.owned.with_assistant_owner_profile_context(
        &assistant.thread.agent_id,
        crate::session::PromptOrigin::Chariox,
        "base".to_string(),
        None,
    );
    assert!(
        from_profile.contains(
            "<chariox-owner-profile>The owner's name is Elena Vance.</chariox-owner-profile>"
        ),
        "expected profile fallback owner name, got: {from_profile}"
    );

    // 2. Idempotent when already present, omitted on CompletionCheck, and omitted for Room agents.
    let deduped = runtime.owned.with_assistant_owner_profile_context(
        &assistant.thread.agent_id,
        crate::session::PromptOrigin::Chariox,
        from_profile.clone(),
        Some("Other Name".to_string()),
    );
    assert_eq!(deduped, from_profile);

    let assessment = runtime.owned.with_assistant_owner_profile_context(
        &assistant.thread.agent_id,
        crate::session::PromptOrigin::CompletionCheck,
        "base".to_string(),
        Some("Elena Vance".to_string()),
    );
    assert_eq!(assessment, "base");

    let room_ctx = runtime.owned.with_assistant_owner_profile_context(
        room_agent.id(),
        crate::session::PromptOrigin::Chariox,
        "base".to_string(),
        Some("Elena Vance".to_string()),
    );
    assert_eq!(room_ctx, "base");

    // 3. Contacts My Card (is_me: true) takes priority over cloud_relay.account_slug.
    let details = crate::person_contacts::Details {
        name: "Sofía Navarro".to_string(),
        is_me: true,
        ..Default::default()
    };
    runtime
        .change_person_contacts(|_| {
            Ok(vec![
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "my-card-2552".to_string(),
                    details: details.clone(),
                },
            ])
        })
        .expect("save My Card");

    let resolved = runtime.resolve_assistant_owner_display_name().await;
    assert_eq!(resolved.as_deref(), Some("Sofía Navarro"));
    let from_my_card = runtime.owned.with_assistant_owner_profile_context(
        &assistant.thread.agent_id,
        crate::session::PromptOrigin::Chariox,
        String::new(),
        resolved,
    );
    assert_eq!(
        from_my_card,
        "<chariox-owner-profile>The owner's name is Sofía Navarro.</chariox-owner-profile>"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2942_create_delete_and_undo_hide_on_another_machine_keep_the_persons_choice() {
    let phone_home = crate::test_support::TestWorktree::new("row2942_phone");
    let desk_home = crate::test_support::TestWorktree::new("row2942_desk");
    let phone = router_on(&phone_home);
    let desk = router_on(&desk_home);
    let (provider, model) = CHOICES;
    let create = serde_json::json!({"action":"create","provider":provider,"model":model});
    let (old, _) = ensured(&desk).await;
    let (chosen, _) = ensured(&phone).await;
    let AssistantsResult::Created { assistant: other } = assistants(&desk, create.clone()).await
    else {
        panic!("second on desk")
    };
    assistants(&desk, create).await;
    let check = || async {
        let local = listed(&desk).await;
        assert!(local
            .iter()
            .all(|row| row.default_since_ms.unwrap_or(0) == 0));
        let personal = listed(&phone).await;
        let newest = local
            .iter()
            .chain(&personal)
            .filter(|row| row.is_default)
            .max_by_key(|row| row.default_since_ms)
            .unwrap();
        assert_eq!(newest.assistant_id, chosen.assistant_id);
        assert_eq!(newest.default_since_ms, chosen.default_since_ms);
    };
    assistants(
        &desk,
        serde_json::json!({"action":"delete","assistant_id":old.assistant_id}),
    )
    .await;
    check().await;
    for hidden in [true, false] {
        owner(&desk, serde_json::json!({"HideAgent":{"session_id":other.thread.session_id,"agent_id":other.thread.agent_id,"hidden":hidden}})).await.unwrap();
        check().await;
    }
    assert_eq!(
        listed_default(&desk, 2).await.as_deref(),
        Some(other.assistant_id.as_str())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2392_first_created_assistant_never_becomes_default_by_itself() {
    let home = crate::test_support::TestWorktree::new("assistants_row2392_no_auto_default");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    // Creating the first assistant on a machine without make_default=true must not mark it default.
    let AssistantsResult::Created { assistant: first } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "name": "Helper 1", "provider": provider, "model": model, "make_default": false,
        }),
    )
    .await
    else {
        panic!("first assistant should create")
    };
    assert!(
        !first.is_default,
        "first created assistant must not become default by itself"
    );
    assert_eq!(first.default_since_ms, None);

    // Listing assistants must also keep it unmarked when no default has been set on this machine.
    let listed_after_first = listed(&router).await;
    assert_eq!(listed_after_first.len(), 1);
    assert!(!listed_after_first[0].is_default);
    assert_eq!(listed_after_first[0].default_since_ms, None);

    // Creating a second assistant with omitted make_default also leaves no default set.
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "name": "Helper 2", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("second assistant should create")
    };
    assert!(!second.is_default);
    assert_eq!(second.default_since_ms, None);
    assert!(
        listed(&router)
            .await
            .iter()
            .all(|item| !item.is_default && item.default_since_ms.is_none()),
        "no assistant on the machine becomes default until somebody sets one"
    );

    // Explicitly setting the default marks only the chosen assistant.
    let AssistantsResult::Updated { assistant: chosen } = assistants(
        &router,
        serde_json::json!({
            "action": "set_default", "assistant_id": second.assistant_id,
        }),
    )
    .await
    else {
        panic!("set_default should succeed")
    };
    assert!(chosen.is_default);
    assert!(chosen.default_since_ms.is_some());
    assert_eq!(
        listed_default(&router, 2).await.as_deref(),
        Some(second.assistant_id.as_str())
    );

    // Explicit make_default=true on create still moves the default as requested.
    let AssistantsResult::Created { assistant: third } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "name": "Helper 3", "provider": provider, "model": model, "make_default": true,
        }),
    )
    .await
    else {
        panic!("third assistant with make_default=true should create")
    };
    assert!(third.is_default);
    assert!(third.default_since_ms.is_some());
    assert_eq!(
        listed_default(&router, 3).await.as_deref(),
        Some(third.assistant_id.as_str())
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2392_press_to_talk_uses_first_visible_assistant_without_storing_default() {
    let home = crate::test_support::TestWorktree::new("assistants_row2392_press_to_talk");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    let AssistantsResult::Created { assistant: first } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "name": "Phone Helper", "provider": provider, "model": model, "make_default": false,
        }),
    )
    .await
    else {
        panic!("first assistant should create")
    };
    assert!(!first.is_default);
    assert_eq!(first.default_since_ms, None);

    let runtime_state = router.runtime_state();
    let owner_id = runtime_state.kernel_owner_user_id();

    // Double-press and Hey phone resolve the first visible assistant even when no default is stored.
    let agent = runtime_state.talk_agent(&owner_id).expect(
        "double-press must fall back to the first visible assistant when no default is stored",
    );
    assert_eq!(agent.session_id, first.thread.session_id);
    assert_eq!(agent.agent_id, first.thread.agent_id);
    assert_eq!(agent.name, first.name);

    // Falling back for talk_agent must NOT persist a default on this machine.
    let after = listed(&router).await;
    assert_eq!(after.len(), 1);
    assert!(
        !after[0].is_default,
        "talk_agent fallback must not store a default"
    );
    assert_eq!(after[0].default_since_ms, None);

    // Once an explicit default exists, talk_agent prefers it; hiding it falls back to first visible.
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "name": "Chosen Default", "provider": provider, "model": model, "make_default": true,
        }),
    )
    .await
    else {
        panic!("second assistant should create")
    };
    let explicit = runtime_state
        .talk_agent(&owner_id)
        .expect("talk_agent must pick the stored default when present");
    assert_eq!(explicit.session_id, second.thread.session_id);
    assert_eq!(explicit.agent_id, second.thread.agent_id);

    owner(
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
    let hidden_fallback = runtime_state
        .talk_agent(&owner_id)
        .expect("talk_agent must fall back to the first visible assistant when the stored default is hidden");
    assert_eq!(hidden_fallback.session_id, first.thread.session_id);
    assert_eq!(hidden_fallback.agent_id, first.thread.agent_id);
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2942_first_spoken_prompt_makes_one_default_for_power_and_hey_phone() {
    let home = crate::test_support::TestWorktree::new("first_spoken_prompt");
    let router = router_on(&home);
    let state = router.device_events_state();
    let owner = state.kernel_owner_user_id();
    assert!(state.talk_agent(&owner).is_none());
    assert!(
        listed(&router).await.is_empty(),
        "listening alone creates nothing"
    );
    let (power, wake) = tokio::join!(
        state.ensure_talk_agent(&owner),
        state.ensure_talk_agent(&owner)
    );
    let assistants = listed(&router).await;
    assert_eq!(assistants.len(), 1);
    let first = &assistants[0];
    assert!(first.is_default);
    for agent in [power.unwrap(), wake.unwrap()] {
        assert_eq!(agent.session_id, first.thread.session_id);
        assert_eq!(agent.agent_id, first.thread.agent_id);
        assert_eq!(agent.name, first.name);
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
async fn device_screen(
    router: &CommandRouter,
    value: serde_json::Value,
    same_computer: bool,
) -> Result<LocalDaemonResponse, DaemonError> {
    let request: LocalDaemonRequest = serde_json::from_value(value).unwrap();
    let mut command = KernelCommand::from_local_request(
        format!("assistants-screen-{}", rand::random::<u64>()),
        None,
        None,
        &request,
    );
    command.same_computer = same_computer;
    command.caller = router
        .local_terminal_caller(KernelCommandSource::LocalIpc, "assistants-screen")
        .await;
    router.dispatch(command, request).await
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2942_focused_assistant_survives_kernel_restart_for_double_press_and_talk() {
    let home = crate::test_support::TestWorktree::new("assistants_row2507_restart");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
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
        panic!("expected default assistant")
    };
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create", "name": "Work", "provider": provider, "model": model,
        }),
    )
    .await
    else {
        panic!("expected second assistant")
    };
    let AssistantsResult::Updated { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "rename", "assistant_id": second.assistant_id, "name": "Studio",
        }),
    )
    .await
    else {
        panic!("expected renamed second assistant")
    };
    assert_ne!(first.thread.session_id, second.thread.session_id);
    assert_eq!(second.name, "Studio");

    // Choose the second assistant on this device's unlocked screen.
    let LocalDaemonResponse::Device {
        result: crate::local::DeviceResult::Lock { lock },
    } = device_screen(
        &router,
        serde_json::json!({
            "Device": {
                "command": {
                    "op": "lock",
                    "action": "talk_to",
                    "agent": {
                        "session_id": second.thread.session_id,
                        "agent_id": second.thread.agent_id,
                    }
                }
            }
        }),
        true,
    )
    .await
    .expect("talk_to must succeed on unlocked device screen")
    else {
        panic!("expected DeviceResult::Lock")
    };
    assert_eq!(
        lock.talk_to,
        Some(crate::local::LockTalkAgent {
            follows_default: None,
            kernel_id: None,
            name: None,
            session_id: second.thread.session_id.clone(),
            agent_id: second.thread.agent_id.clone(),
        })
    );

    drop(router);
    drop(app);

    // Restart the kernel from the same durable state & config.
    let restarted_app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let restarted = CommandRouter::with_interactive_capacity(Arc::clone(&restarted_app), 4);
    let status_req = serde_json::json!({
        "Device": { "command": { "op": "lock", "action": "status" } }
    });
    // Unlocked device screen receives the persisted talk_to; remote clients do not.
    let LocalDaemonResponse::Device {
        result: crate::local::DeviceResult::Lock { lock: local_lock },
    } = device_screen(&restarted, status_req.clone(), true)
        .await
        .expect("local lock status")
    else {
        panic!("expected DeviceResult::Lock")
    };
    assert_eq!(
        local_lock.talk_to,
        Some(crate::local::LockTalkAgent {
            follows_default: None,
            kernel_id: None,
            name: None,
            session_id: second.thread.session_id.clone(),
            agent_id: second.thread.agent_id.clone(),
        }),
        "restarted kernel must return persisted talk_to to its own unlocked screen"
    );
    let LocalDaemonResponse::Device {
        result: crate::local::DeviceResult::Lock { lock: remote_lock },
    } = device_screen(&restarted, status_req.clone(), false)
        .await
        .expect("remote lock status")
    else {
        panic!("expected DeviceResult::Lock")
    };
    assert_eq!(
        remote_lock.talk_to, None,
        "remote screens must not receive the device's local talk_to"
    );

    // Double press (press_to_talk::talk_agent) must still route to Studio, not default Assistant.
    let owner_id = restarted.runtime_state.kernel_owner_user_id();
    assert_eq!(
        restarted
            .runtime_state
            .press_to_talk_target_for_test(&owner_id),
        Some((
            second.thread.session_id.clone(),
            second.thread.agent_id.clone(),
            "Studio".to_owned(),
        )),
        "after kernel restart, double press must still go to the chosen second assistant"
    );

    // While locked, LockState.talk_to is omitted from status, yet double press still goes to Studio.
    device_screen(
        &restarted,
        serde_json::json!({ "Device": { "command": { "op": "lock", "action": "lock" } } }),
        true,
    )
    .await
    .expect("lock device");
    let LocalDaemonResponse::Device {
        result: crate::local::DeviceResult::Lock { lock: locked_state },
    } = device_screen(&restarted, status_req, true)
        .await
        .expect("locked status")
    else {
        panic!("expected DeviceResult::Lock")
    };
    assert!(locked_state.locked);
    assert_eq!(
        locked_state.talk_to, None,
        "talk_to is omitted while locked"
    );
    assert_eq!(
        restarted
            .runtime_state
            .press_to_talk_target_for_test(&owner_id),
        Some((
            second.thread.session_id.clone(),
            second.thread.agent_id.clone(),
            "Studio".to_owned(),
        ))
    );

    // Starting live Talk on the chosen (and renamed) assistant must show its current assistant name ("Studio").
    let voice_name = restarted
        .runtime_state
        .voice_conversation_agent_name(
            &owner_id,
            &crate::local::VoiceConversationTarget {
                session_id: second.thread.session_id.clone(),
                agent_id: second.thread.agent_id.clone(),
            },
        )
        .expect("voice conversation target must resolve after restart");
    assert_eq!(
        voice_name, "Studio",
        "Talk must show the chosen assistant's current name, not a stale agent alias"
    );

    // Removing the chosen second assistant falls back cleanly to the default assistant.
    owner(
        &restarted,
        serde_json::json!({
            "Assistants": { "action": "delete", "assistant_id": second.assistant_id }
        }),
    )
    .await
    .expect("delete second assistant");
    assert_eq!(
        restarted
            .runtime_state
            .press_to_talk_target_for_test(&owner_id),
        Some((first.thread.session_id, first.thread.agent_id, first.name,)),
        "after deleting the chosen assistant, double press must fall back to the default assistant"
    );
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test]
async fn locked_press_finds_default_assistant_before_sign_in_has_been_checked() {
    crate::test_support::isolated_env_test!();
    use crate::account_profile::ProviderAccountAuthState;
    use crate::local::{DeviceCommand, LockCommand, LockTalkState};
    use std::os::unix::fs::PermissionsExt;
    let _env = crate::env_lock::lock();
    let home = crate::test_support::TestWorktree::new("locked-assistant-unknown");
    let linked = home.path().join("linked-codex");
    std::fs::create_dir(&linked).unwrap();
    std::fs::set_permissions(&linked, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("CHARIOX_HOME", home.path().join("state"));
    std::env::set_var("HOME", home.path().join("home"));
    let router = router_on(&home);
    let state = router.runtime_state();
    let owner = state.kernel_owner_user_id();
    let profile = router
        .provider_account_profiles
        .link_existing(&owner, "codex", "mobile", &linked)
        .unwrap();
    assert_eq!(profile.auth_state, ProviderAccountAuthState::Unknown);
    let AssistantsResult::Ensured { assistant, created: true } = assistants(
        &router,
        serde_json::json!({"action":"ensure_default", "provider":"codex", "account_profile":profile.profile_id}),
    ).await else { panic!("expected a new default assistant") };
    assert!(assistant.is_default);
    assert_eq!(
        assistant.account_profile.as_deref(),
        Some(profile.profile_id.as_str())
    );
    let device = state.device_services_arc();
    for command in [
        LockCommand::SetTalkWhileLocked { on: true },
        LockCommand::Lock,
    ] {
        device.handle(DeviceCommand::Lock(command)).await.unwrap();
    }
    assert!(device.is_locked());
    assert_eq!(
        state.press_to_talk_target_for_test(&owner),
        Some((
            assistant.thread.session_id,
            assistant.thread.agent_id,
            assistant.name.clone()
        ))
    );
    let run = state.clone();
    let task = tokio::spawn(async move { run.run_press_to_talk().await });
    device
        .handle(DeviceCommand::Lock(LockCommand::Talk { on: true }))
        .await
        .unwrap();
    let shown = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(talk) = device.talk() {
                break talk;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("locked press must show a result");
    assert_ne!(shown.state, LockTalkState::NoAgent);
    assert_eq!(shown.agent, assistant.name, "{shown:?}");
    task.abort();
    let _ = task.await;
    state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2611_ended_prewarm_launch_sync_does_not_revert_provider_or_lose_conversation_link() {
    let home = crate::test_support::TestWorktree::new("row_2611_ended_prewarm_launch_sync");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (provider, initial_model) = CHOICES;

    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": initial_model,
        }),
    )
    .await
    else {
        panic!("expected ensured default assistant")
    };

    // Wait for the real background prewarm run to reach Running, then capture its pre-termination
    // snapshot (the exact `run` value held inside `finish_provider_launch_success` between
    // `finish_current_launch` and `sync_agent_profile_from_launched_run_durably`).
    let mut running_prewarm = None;
    for _ in 0..200 {
        if let Some(run) = session_runs(&app, &assistant.thread.session_id)
            .await
            .into_iter()
            .find(|run| {
                run.agent_instance_id() == Some(assistant.thread.agent_id.as_str())
                    && run.state() == crate::provider::ProviderRunState::Running
            })
        {
            running_prewarm = Some(run);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let running_prewarm = running_prewarm.expect("assistant prewarm run should reach Running");
    assert!(!running_prewarm.settings_stale());

    offer_models(&app, "claude", &["opus", "sonnet"]).await;
    offer_models(&app, "codex", &["gpt-5.5"]).await;

    // Idle switch to Claude terminates the prewarm run (`Ended`, `settings_stale == false`) and
    // commits the Claude profile.
    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "claude",
                "model": "sonnet",
            }
        }),
    )
    .await
    .expect("switching assistant to claude should succeed");

    // Replaying the delayed `sync_agent_profile_from_launched_run_durably` with the pre-termination
    // `Running` snapshot must observe the live `Ended` state and leave Claude intact.
    {
        let guard = app.lock().await;
        let live_prewarm = guard.providers().get_run(running_prewarm.id()).unwrap();
        assert_eq!(
            live_prewarm.state(),
            crate::provider::ProviderRunState::Ended
        );
        assert!(!live_prewarm.settings_stale());
        let durable = guard.durable_state_store();
        guard
            .agents()
            .sync_agent_profile_from_launched_run_durably(
                &durable,
                Some(guard.providers()),
                &assistant.thread.agent_id,
                &running_prewarm,
            )
            .expect("ended launch sync should be a no-op");
        let after_sync = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap();
        assert_eq!(
            after_sync.provider(),
            "claude",
            "ended prewarm launch sync must not revert assistant provider back to dev-stub"
        );
        let claude_account = after_sync.provider_account_profile().to_string();
        guard
            .agents()
            .set_agent_provider_resume_state_durably(
                &durable,
                &assistant.thread.agent_id,
                crate::provider::ProviderResumeState::from_claude_session_id("claude-conv-2611"),
                "claude-run-2611",
                ("claude", claude_account.as_str()),
            )
            .unwrap();
    }

    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "codex",
                "model": "gpt-5.5",
            }
        }),
    )
    .await
    .expect("switching assistant to codex should succeed");
    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "claude",
                "model": "opus",
            }
        }),
    )
    .await
    .expect("switching assistant back to claude should succeed");

    let guard = app.lock().await;
    let agent = guard
        .agents()
        .get_agent(&assistant.thread.agent_id)
        .unwrap();
    assert_eq!(
        agent.provider_resume_state().claude_session_id(),
        Some("claude-conv-2611"),
        "switching back to claude must restore its conversation link after ended prewarm sync"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2611_empty_resume_launch_sync_preserves_active_conversation_link() {
    let home = crate::test_support::TestWorktree::new("row_2611_empty_resume_launch_sync");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (provider, initial_model) = CHOICES;

    let AssistantsResult::Ensured { assistant, .. } = assistants(
        &router,
        serde_json::json!({
            "action": "ensure_default", "provider": provider, "model": initial_model,
        }),
    )
    .await
    else {
        panic!("expected ensured default assistant")
    };

    offer_models(&app, "claude", &["opus", "sonnet"]).await;
    offer_models(&app, "codex", &["gpt-5.5"]).await;

    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "claude",
                "model": "sonnet",
            }
        }),
    )
    .await
    .expect("switching assistant to claude should succeed");
    let claude_account = {
        let guard = app.lock().await;
        let durable = guard.durable_state_store();
        let claude_account = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap()
            .provider_account_profile()
            .to_string();
        guard
            .agents()
            .set_agent_provider_resume_state_durably(
                &durable,
                &assistant.thread.agent_id,
                crate::provider::ProviderResumeState::from_claude_session_id("claude-conv-2611b"),
                "claude-run-2611b",
                ("claude", claude_account.as_str()),
            )
            .unwrap();
        claude_account
    };

    owner(
        &router,
        serde_json::json!({
            "UpdateAgentProfile": {
                "session_id": assistant.thread.session_id,
                "agent_id": assistant.thread.agent_id,
                "provider": "codex",
                "model": "gpt-5.5",
            }
        }),
    )
    .await
    .expect("switching assistant to codex should succeed");

    // Simulate a same-provider Codex run (such as a deferred-start prewarm) whose launch finishes
    // with an empty `resume_state` after the agent already recorded its active Codex thread link.
    {
        let guard = app.lock().await;
        let durable = guard.durable_state_store();
        let codex_account = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap()
            .provider_account_profile()
            .to_string();
        guard
            .agents()
            .set_agent_provider_resume_state_durably(
                &durable,
                &assistant.thread.agent_id,
                crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-2611b"),
                "codex-run-2611b",
                ("codex", codex_account.as_str()),
            )
            .unwrap();

        let empty_codex_request = crate::provider::LaunchProviderRequest::new(
            &assistant.thread.session_id,
            "codex",
            "codex",
            &codex_account,
            "gpt-5.5",
        )
        .with_assistant()
        .with_agent_id(assistant.thread.agent_id.clone());
        let empty_codex_run = crate::provider::RuntimeProviderRun::new(
            "codex-prewarm-run-2611b",
            &empty_codex_request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "codex-prewarm-run-2611b".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        assert!(empty_codex_run.resume_state().is_empty());

        guard
            .agents()
            .sync_agent_profile_from_launched_run_durably(
                &durable,
                None,
                &assistant.thread.agent_id,
                &empty_codex_run,
            )
            .expect("empty-resume launch sync should succeed");

        let after_sync = guard
            .agents()
            .get_agent(&assistant.thread.agent_id)
            .unwrap();
        assert_eq!(
            after_sync.provider_resume_state().codex_thread_id(),
            Some("codex-thread-2611b"),
            "an empty-resume launch sync must not wipe the agent's active codex conversation link"
        );
        assert_eq!(
            after_sync
                .provider_resume_state()
                .remembered_session_id("claude", &claude_account),
            Some("claude-conv-2611b"),
            "remembered claude conversation link must remain intact"
        );
    }
}

#[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_focus_never_becomes_a_matching_local_assistant_on_restart_power_or_hey_phone() {
    let home = crate::test_support::TestWorktree::new("remote_spoken");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
    let router = CommandRouter::with_interactive_capacity(app, 4);
    let (first, _) = ensured(&router).await;
    let focus = serde_json::json!({"kernel_id":"desk","session_id":first.thread.session_id,"agent_id":first.thread.agent_id,"name":"Studio"});
    let set =
        serde_json::json!({"Device":{"command":{"op":"lock","action":"talk_to","agent":focus}}});
    assert!(device_screen(&router, set.clone(), false).await.is_err());
    device_screen(&router, set, true).await.unwrap();
    drop(router);
    let app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let router = CommandRouter::with_interactive_capacity(app, 4);
    let state = router.device_events_state();
    let owner = state.kernel_owner_user_id();
    for locked in [true, false, true] {
        state.device_services().set_shell_lock_for_test(locked);
        assert!(state.talk_agent(&owner).is_none());
        assert_eq!(
            serde_json::to_value(state.remote_talk_target_for_test(&owner)).unwrap(),
            focus
        );
        if locked {
            assert!(device_screen(
                &router,
                serde_json::json!({"Device":{"command":{"op":"lock","action":"talk_to"}}}),
                true
            )
            .await
            .is_err());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2739_clear_default_removes_default_mark_without_promoting_another_assistant() {
    let home = crate::test_support::TestWorktree::new("assistants_clear_default");
    let router = router_on(&home);
    let (provider, model) = CHOICES;

    let AssistantsResult::Created { assistant: first } = assistants(
        &router,
        serde_json::json!({
            "action": "create",
            "name": "Orchestrator",
            "provider": provider,
            "model": model,
            "make_default": true,
        }),
    )
    .await
    else {
        panic!("expected created first assistant")
    };
    let AssistantsResult::Created { assistant: second } = assistants(
        &router,
        serde_json::json!({
            "action": "create",
            "name": "Helper",
            "provider": provider,
            "model": model,
            "make_default": false,
        }),
    )
    .await
    else {
        panic!("expected created second assistant")
    };
    assert!(first.is_default);
    assert!(!second.is_default);

    let AssistantsResult::DefaultCleared {
        assistant: Some(cleared),
        default_cleared_at_ms,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "clear_default",
            "assistant_id": first.assistant_id,
        }),
    )
    .await
    else {
        panic!("expected default_cleared after clear_default")
    };
    assert!(!cleared.is_default);
    assert_eq!(cleared.default_since_ms, None);
    assert!(default_cleared_at_ms > first.default_since_ms.unwrap_or(0));

    let after = listed(&router).await;
    assert_eq!(after.len(), 2);
    assert!(
        after
            .iter()
            .all(|item| !item.is_default && item.default_since_ms.is_none()),
        "clearing the default mark must leave no assistant marked default: {after:?}"
    );

    // Calling clear_default again on an already-cleared assistant is idempotent and monotonic.
    let AssistantsResult::DefaultCleared {
        assistant: Some(again),
        default_cleared_at_ms: again_cleared_at_ms,
    } = assistants(
        &router,
        serde_json::json!({
            "action": "clear_default",
            "assistant_id": first.assistant_id,
        }),
    )
    .await
    else {
        panic!("expected idempotent clear_default")
    };
    assert!(!again.is_default);
    assert_eq!(again.default_since_ms, None);
    assert!(again_cleared_at_ms > default_cleared_at_ms);

    // Creating a new Assistant after clearing does not give it the default mark by itself.
    let AssistantsResult::Created { assistant: third } = assistants(
        &router,
        serde_json::json!({
            "action": "create",
            "name": "Reviewer",
            "provider": provider,
            "model": model,
        }),
    )
    .await
    else {
        panic!("expected created third assistant")
    };
    assert!(!third.is_default);
    assert_eq!(third.default_since_ms, None);
    let final_list = listed(&router).await;
    assert_eq!(final_list.len(), 3);
    assert!(
        final_list
            .iter()
            .all(|item| !item.is_default && item.default_since_ms.is_none()),
        "creating a new assistant after clear must not mark any assistant default: {final_list:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2739_clear_default_persists_across_delete_restart_clock_skew_and_sync() {
    let home = crate::test_support::TestWorktree::new("assistants_clear_durable");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    let (provider, model) = CHOICES;
    let ahead_clock_ms = crate::session::unix_epoch_ms().saturating_add(600_000);
    let expected_clear_ms;

    {
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config.clone()).unwrap()));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
        let AssistantsResult::Created { assistant: juniper } = assistants(
            &router,
            serde_json::json!({
                "action": "create",
                "name": "Juniper",
                "provider": provider,
                "model": model,
                "make_default": true,
            }),
        )
        .await
        else {
            panic!("expected created Juniper")
        };

        // Gap #1 (different clocks): clearing with an ahead `after_ms` stores strictly past it.
        let AssistantsResult::DefaultCleared {
            assistant: Some(cleared),
            default_cleared_at_ms,
        } = assistants(
            &router,
            serde_json::json!({
                "action": "clear_default",
                "assistant_id": juniper.assistant_id,
                "after_ms": ahead_clock_ms,
            }),
        )
        .await
        else {
            panic!("expected default_cleared")
        };
        assert!(!cleared.is_default);
        assert!(
            default_cleared_at_ms > ahead_clock_ms,
            "clear must beat ahead clock {ahead_clock_ms}, got {default_cleared_at_ms}"
        );
        expected_clear_ms = default_cleared_at_ms;

        // Deleting the cleared assistant leaves 0 assistants on this machine, yet the clear decision stays.
        let AssistantsResult::Deleted { .. } = assistants(
            &router,
            serde_json::json!({
                "action": "delete",
                "assistant_id": juniper.assistant_id,
            }),
        )
        .await
        else {
            panic!("expected deleted Juniper")
        };

        let LocalDaemonResponse::RoomListSnapshot { snapshot } =
            owner(&router, serde_json::json!({ "GetRoomListSnapshot": null }))
                .await
                .unwrap()
        else {
            panic!("expected RoomListSnapshot")
        };
        assert!(snapshot.assistants.is_empty());
        assert_eq!(
            snapshot.assistant_default_cleared_at_ms,
            Some(expected_clear_ms)
        );
    }

    // Restart the kernel on the same SQLite store: clear decision still survives with 0 assistants.
    let restarted_app = Arc::new(Mutex::new(
        crate::test_support::bootstrap_after_test_owner_exit(config).await,
    ));
    let restarted = CommandRouter::with_interactive_capacity(Arc::clone(&restarted_app), 4);
    let AssistantsResult::Listed {
        assistants: after_restart,
        default_cleared_at_ms,
    } = assistants(&restarted, serde_json::json!({ "action": "list" })).await
    else {
        panic!("expected listed after restart")
    };
    assert!(after_restart.is_empty());
    assert_eq!(default_cleared_at_ms, Some(expected_clear_ms));

    // Setting a new default after a future-skewed clear still stamps strictly past `expected_clear_ms`.
    let AssistantsResult::Created { assistant: cedar } = assistants(
        &restarted,
        serde_json::json!({
            "action": "create",
            "name": "Cedar",
            "provider": provider,
            "model": model,
            "make_default": true,
        }),
    )
    .await
    else {
        panic!("expected created Cedar")
    };
    assert!(cedar.is_default);
    let cedar_since = cedar.default_since_ms.expect("Cedar must be stamped");
    assert!(
        cedar_since > expected_clear_ms,
        "set_default after skewed clear must beat {expected_clear_ms}, got {cedar_since}"
    );

    // Gap #2 (`sync_cleared_at_ms`): an older synced clear does NOT clear Cedar (> synced),
    // while a synced clear >= Cedar clears Cedar and stores the exact synced timestamp without advancing it.
    let AssistantsResult::DefaultCleared {
        assistant: None,
        default_cleared_at_ms: unchanged_clear,
    } = assistants(
        &restarted,
        serde_json::json!({
            "action": "clear_default",
            "sync_cleared_at_ms": expected_clear_ms,
        }),
    )
    .await
    else {
        panic!("expected synced default_cleared")
    };
    assert_eq!(unchanged_clear, expected_clear_ms);
    let still_default = listed(&restarted).await;
    assert_eq!(still_default[0].default_since_ms, Some(cedar_since));

    let synced_newer = cedar_since + 10;
    let AssistantsResult::DefaultCleared {
        assistant: None,
        default_cleared_at_ms: stored_synced,
    } = assistants(
        &restarted,
        serde_json::json!({
            "action": "clear_default",
            "sync_cleared_at_ms": synced_newer,
        }),
    )
    .await
    else {
        panic!("expected synced default_cleared for newer timestamp")
    };
    assert_eq!(stored_synced, synced_newer);
    let cleared_list = listed(&restarted).await;
    assert!(!cleared_list[0].is_default);
    assert_eq!(cleared_list[0].default_since_ms, None);

    // EnsureDefault with `after_ms` newer than an existing local visible default must bump
    // its `default_since_ms` strictly past `after_ms` instead of returning the stale timestamp.
    let AssistantsResult::Updated { assistant: bumped } = assistants(
        &restarted,
        serde_json::json!({
            "action": "set_default",
            "assistant_id": cedar.assistant_id,
        }),
    )
    .await
    else {
        panic!("expected updated Cedar")
    };
    let stale_since = bumped.default_since_ms.expect("Cedar default timestamp");
    let newer_remote_clear = stale_since + 50_000;
    let AssistantsResult::Ensured {
        assistant: ensured_after,
        created,
    } = assistants(
        &restarted,
        serde_json::json!({
            "action": "ensure_default",
            "provider": provider,
            "model": model,
            "after_ms": newer_remote_clear,
        }),
    )
    .await
    else {
        panic!("expected ensured Cedar")
    };
    assert!(!created);
    assert!(
        ensured_after.default_since_ms.unwrap_or_default() > newer_remote_clear,
        "ensure_default with after_ms={newer_remote_clear} must bump stale visible default {stale_since}, got {:?}",
        ensured_after.default_since_ms
    );

    // Out-of-range (> i64::MAX) timestamps must be refused instead of wrapping negative.
    let overflow = (i64::MAX as u64) + 1;
    for bad in [
        serde_json::json!({ "action": "clear_default", "sync_cleared_at_ms": overflow }),
        serde_json::json!({ "action": "clear_default", "after_ms": overflow }),
        serde_json::json!({ "action": "set_default", "assistant_id": cedar.assistant_id, "after_ms": overflow }),
    ] {
        let reply = owner(&restarted, serde_json::json!({ "Assistants": bad })).await;
        assert!(
            reply.is_err(),
            "out-of-range timestamp request must be refused: {bad}"
        );
    }
}
