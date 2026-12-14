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
