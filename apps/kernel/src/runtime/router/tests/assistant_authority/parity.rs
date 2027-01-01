// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracker_388_the_owners_agents_use_the_persons_tools_but_not_on_a_guests_words() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("assistant_parity");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (view, assistant, sitter) = ensure_assistant_and_sitter(&home, &app, &router).await;

    let rules = |peer: &str| {
        json!({"Messages":{"command":{"op":"set_rules","rules":{
            "contact_rules":[{"peer":peer,"mode":"auto_reply"}],
            "default_agent":{"session_id":view.thread.session_id,"agent_id":view.thread.agent_id}
        }}}})
    };
    let mut refused = Vec::new();
    let requests_for = |who: &str| {
        [
            rules("+12025550606"),
            json!({"Voice":{"command":{"op":"capabilities"}}}),
            json!({"Voice":{"command":{"op":"cancel_speak"}}}),
            json!({"VoiceConversation":{"command":{"op":"list"}}}),
            json!({"Dictation":{"command":{"op":"append_audio","upload_id":format!("parity-{who}"),"offset":0,"pcm_base64":"AAA="}}}),
            json!({"Notes":{"command":{"op":"report_selection","anchor":{
                "window":{"kind":"panel","window_id":"draft"},
                "quote":{"exact":"draft text","prefix":"","suffix":""}
            }}}}),
            json!({"Device":{"command":{"op":"location","action":"set_agents","allowed":false}}}),
        ]
    };
    // Any agent of the owner uses them as the Assistant does (row 2823).
    for (who, tag, agent) in [
        ("the Assistant", "assistant", &assistant),
        ("a Room agent", "sitter", &sitter),
    ] {
        for request in requests_for(tag) {
            if let Err(error) = kernel_request(&router, agent, request.clone()).await {
                refused.push(format!("{who}, {request}: {error}"));
            }
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
    for agent in [&assistant, &sitter] {
        assert!(kernel_request(&router, agent, rules("+19005551234"))
            .await
            .is_err());
    }

    let switch = |value: &str| {
        json!({"SetAppAgentRule":{
            "installation_id":"chariox:texts","change":{"switch":{"group":"send","value":value}}
        }})
    };
    // So is the switch for texts (row 2776).
    for agent in [&sitter, &assistant] {
        owner(&router, switch("off")).await.unwrap();
        let result = kernel_request(&router, agent, switch("ask")).await.unwrap();
        assert_eq!(
            result["AppAgentRules"]["groups"][0]["value"], "ask",
            "{result}"
        );
    }

    let state = router.runtime_state();
    for request in [
        json!({"SetAppAgentPermission":{"installation_id":"app","agent_id":view.thread.agent_id,"decision":"deny"}}),
        json!({"SetProjectEnvironmentSecret":{"projectId":"project","name":"API_KEY","source":{"vaultEntry":"entry"}}}),
        rules("+12025550606"),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
        for (grant, assistant, owners_consent, allowed) in [
            ("reach:run", true, Some(true), true),
            ("reach:run", true, Some(false), false),
            ("reach:run", true, None, false),
            ("reach:run", false, Some(true), true),
            ("reach:run", false, Some(false), false),
            ("reach:run", false, None, false),
            ("outside", true, None, false),
            ("sudo:window", true, None, false),
            ("sudo:window", false, Some(true), false),
        ] {
            let origin = crate::local::OnBehalfOf {
                origin_kernel: "home".into(),
                origin_name: None,
                grant_id: grant.into(),
                harness: "dev-stub".into(),
                assistant,
                person_asked: false,
                owners_consent,
                agent_id: None,
            };
            assert_eq!(
                state
                    .authorize_on_behalf_of_request(&origin, &request)
                    .is_ok(),
                allowed,
                "{grant} {assistant} {owners_consent:?}"
            );
        }
    }

    // Owner's own agents read contacts, Messages status, and App agent rules on owner turns.
    owner(
        &router,
        json!({"PersonContacts": {"command": {
            "action": "create",
            "contact": {"name": "Example Contact", "phones": [{"number": "+1-555-0192"}]}
        }}}),
    )
    .await
    .unwrap();
    owner(&router, switch("allow")).await.unwrap();
    let list_rules = json!({"ListAppAgentRules": {"installation_id": "chariox:texts"}});
    let contacts_list = json!({"PersonContacts": {"command": {"action": "list"}}});
    let contacts_by_num =
        json!({"PersonContacts": {"command": {"action": "by_number", "number": "+1-555-0192"}}});
    let messages_status = json!({"Messages": {"command": {"op": "status"}}});
    for agent in [&assistant, &sitter] {
        let found = kernel_request(&router, agent, contacts_list.clone())
            .await
            .unwrap();
        assert!(found.to_string().contains("+1-555-0192"), "{found}");
        let by_num = kernel_request(&router, agent, contacts_by_num.clone())
            .await
            .unwrap();
        assert!(by_num.to_string().contains("Example Contact"), "{by_num}");
        kernel_request(&router, agent, messages_status.clone())
            .await
            .unwrap();
        let listed = kernel_request(&router, agent, list_rules.clone())
            .await
            .unwrap();
        assert_eq!(
            listed["AppAgentRules"]["groups"][0]["value"], "allow",
            "{listed}"
        );
    }

    // On a guest-written turn, both a Room agent and the Assistant are refused on contacts,
    // Messages status, App agent rules (including tightening), and owner tools.
    a_guest_writes_to(&app, &router, &sitter).await;
    a_guest_writes_to(&app, &router, &assistant).await;
    for (who, agent) in [("sitter", &sitter), ("assistant", &assistant)] {
        for request in requests_for("guest") {
            assert!(
                kernel_request(&router, agent, request.clone())
                    .await
                    .is_err(),
                "{who} on a guest's words: {request}"
            );
        }
        for request in [
            &contacts_list,
            &contacts_by_num,
            &messages_status,
            &list_rules,
        ] {
            let err = kernel_request(&router, agent, request.clone())
                .await
                .expect_err(&format!("{who} on a guest's words: {request}"));
            assert!(
                err.contains("A guest asked for this."),
                "{who} expected shared guest refusal on {request}, got: {err}"
            );
        }
        let rule_change = kernel_request(&router, agent, switch("off"))
            .await
            .expect("SetAppAgentRule returns structured AppRequestFailed on guest turn");
        assert_eq!(
            rule_change["AppRequestFailed"]["code"], "person_only",
            "{who} on a guest's words must refuse SetAppAgentRule with person_only: {rule_change}"
        );
    }
    // Handler-level turn-origin checks also refuse direct dispatch on guest-turn commands.
    let state = router.runtime_state();
    let owner_user = router.local_popup_owner_user_id();
    let assistant_run_id = app
        .lock()
        .await
        .providers()
        .list_runs()
        .into_iter()
        .find(|r| r.runtime_mcp_auth_token() == Some(assistant.as_str()))
        .unwrap()
        .id()
        .to_string();
    let assistant_reach = state.reach_caller_for_run(&assistant_run_id).unwrap();
    let status_req: LocalDaemonRequest = serde_json::from_value(messages_status.clone()).unwrap();
    let mut guest_cmd =
        KernelCommand::from_local_request("direct-check-1", None, None, &status_req);
    state.act_as_owner_agent(&assistant_reach, &mut guest_cmd, &status_req);
    assert!(
        !state.is_owner_assistant(&guest_cmd),
        "is_owner_assistant must return false on a guest turn"
    );
    assert!(
        state.assistant_caller(&guest_cmd).is_none(),
        "assistant_caller must return None on a guest turn"
    );
    assert!(
        state
            .messages_for_caller(&guest_cmd, crate::local::MessagesCommand::Status)
            .await
            .is_err(),
        "messages handler must refuse guest-turn caller directly"
    );
    let list_rules_req: LocalDaemonRequest = serde_json::from_value(list_rules.clone()).unwrap();
    assert_eq!(
        state
            .app_agent_rule_request(
                owner_user,
                "chariox:texts".into(),
                crate::runtime::state::app_agent_rules_runtime::RuleSetter::Guest,
                list_rules_req,
            )
            .await
            .unwrap_err(),
        crate::local::AppRequestErrorCode::PersonOnly,
    );
    let after = serde_json::to_value(owner(&router, list_rules).await.unwrap()).unwrap();
    assert_eq!(
        after["AppAgentRules"]["groups"][0]["value"], "allow",
        "owner's chariox:texts rule must remain unchanged: {after}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracker_388_assistant_can_answer_another_agents_file_edit() {
    use crate::session::{
        NativeInteractionOrigin, RuntimeInteraction, RuntimeInteractionChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel,
    };
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("assistant_edits");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (view, assistant, sitter) = ensure_assistant_and_sitter(&home, &app, &router).await;
    let (room, agent, run) = {
        let app = app.lock().await;
        let room = app
            .sessions()
            .list_sessions()
            .into_iter()
            .find(|session| session.assistant().is_none())
            .unwrap()
            .id()
            .to_string();
        let agent = app
            .agents()
            .get_session_agents(&room)
            .into_iter()
            .next()
            .unwrap()
            .id()
            .to_string();
        let run = app
            .providers()
            .get_run_for_agent(&room, &agent)
            .unwrap()
            .id()
            .to_string();
        (room, agent, run)
    };
    let assistant_run = app
        .lock()
        .await
        .providers()
        .get_run_for_agent(&view.thread.session_id, &view.thread.agent_id)
        .unwrap()
        .id()
        .to_string();
    for (id, room, agent, run, allowed) in [
        (
            "codex-file-change-approval-draft",
            &room,
            &agent,
            &run,
            true,
        ),
        ("opencode-permission-draft", &room, &agent, &run, true),
        ("unrelated-critical", &room, &agent, &run, false),
        (
            "opencode-permission-self",
            &view.thread.session_id,
            &view.thread.agent_id,
            &assistant_run,
            false,
        ),
    ] {
        let card = RuntimeInteraction::new(
            id,
            agent.as_str(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Critical,
            Some("Allow edit?".into()),
            "Edit the draft?",
            vec![
                RuntimeInteractionChoice::new("allow", "Allow once", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            None,
            None,
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run.clone(),
        }));
        let mut reply = router
            .runtime_state()
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                room,
                card,
            )
            .await
            .unwrap();
        let answer = json!({"RespondToInteraction":{
            "session_id":room,"interaction_id":id,"choice_id":"allow"
        }});
        // Its own card; the Assistant's is another agent's (row 2823, tested below).
        if agent != &view.thread.agent_id {
            assert!(kernel_request(&router, &sitter, answer.clone())
                .await
                .is_err());
        }
        let cards = kernel_request(&router, &assistant, json!({"ListOwnerInteractions":{}}))
            .await
            .unwrap();
        let card = cards["OwnerInteractionsListed"]["interactions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|card| card["interaction_id"] == id)
            .expect("live permission");
        assert_eq!(
            card["person_only"].is_null(),
            allowed,
            "{id}: {}",
            card["person_only"]
        );
        if !allowed {
            assert!(kernel_request(&router, &assistant, answer.clone())
                .await
                .is_err());
            let mut decline = answer;
            decline["RespondToInteraction"]["choice_id"] = json!("deny");
            owner(&router, decline).await.unwrap();
            assert_eq!(reply.try_recv().unwrap().choice_id.as_deref(), Some("deny"));
            continue;
        }
        kernel_request(&router, &assistant, answer).await.unwrap();
        assert_eq!(
            reply.try_recv().unwrap().choice_id.as_deref(),
            Some("allow")
        );
    }

    // Row 2823: acquiring a machine costs money. The person alone answers its card, also when the
    // Assistant is the one who would.
    let id = "machine-acquisition-assistant";
    let state = router.runtime_state();
    let person = app
        .lock()
        .await
        .sessions()
        .get_session(&room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let mut reply = state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("machine_acquisition"),
            &room,
            &person,
            RuntimeInteraction::for_kernel_operation(
                id,
                id,
                "Acquire a machine",
                "Acquire a build machine?",
                vec![
                    RuntimeInteractionChoice::new("approve", "Acquire", "approve", None),
                    RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
                ],
            )
            .with_related_agent_id(agent.clone()),
        )
        .await
        .unwrap();
    let cards = kernel_request(&router, &assistant, json!({"ListOwnerInteractions":{}}))
        .await
        .unwrap();
    let card = cards["OwnerInteractionsListed"]["interactions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["interaction_id"] == id)
        .expect("the acquisition is listed");
    assert_eq!(card["person_only"], "it approves a payment");
    for choice in ["approve", "deny"] {
        let answer = json!({"RespondToInteraction":{
            "session_id":room,"interaction_id":id,"choice_id":choice
        }});
        for token in [&assistant, &sitter] {
            assert!(kernel_request(&router, token, answer.clone())
                .await
                .is_err());
        }
        assert!(state
            .answer_owner_room_card(&view.thread.agent_id, &room, id, choice)
            .is_err());
    }
    assert!(reply.try_recv().is_err(), "the card waits for the person");
    owner(
        &router,
        json!({"RespondToInteraction":{
            "session_id":room,"interaction_id":id,"choice_id":"approve"
        }}),
    )
    .await
    .unwrap();
    assert_eq!(
        reply.try_recv().unwrap().choice_id.as_deref(),
        Some("approve")
    );
}

async fn agent_of(app: &Arc<Mutex<DaemonApp>>, token: &str) -> String {
    let app = app.lock().await;
    let run = app
        .providers()
        .list_runs()
        .into_iter()
        .find(|run| run.runtime_mcp_auth_token() == Some(token))
        .expect("the agent's run");
    run.agent_instance_id().expect("the run's agent").to_owned()
}

/// Row 2823: the Assistant too acts as the person beyond its Room only while no guest wrote in its
/// turn, and what a guest's words started for it never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2823_the_assistant_stays_in_its_room_on_a_guests_words() {
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("assistant_on_a_guests_words");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (view, assistant, sitter) = ensure_assistant_and_sitter(&home, &app, &router).await;
    let sitter = agent_of(&app, &sitter).await;
    let (room, run) = {
        let app = app.lock().await;
        let room = app.agents().get_agent(&sitter).unwrap();
        let run = app
            .providers()
            .get_run_for_agent(&view.thread.session_id, &view.thread.agent_id)
            .unwrap();
        (room.session_id().to_owned(), run.id().to_owned())
    };
    let requests = [
        json!({"FocusAgent": {"session_id": room, "agent_id": sitter}}),
        json!({"HideAgent": {"session_id": room, "agent_id": sitter, "hidden": false}}),
        json!({"CreateWorkflow": {"session_id": room}}),
    ];
    for request in &requests {
        kernel_request(&router, &assistant, request.clone())
            .await
            .unwrap_or_else(|error| panic!("{request}: {error}"));
    }
    let state = router.runtime_state();
    let reach = state.reach_caller_for_run(&run).unwrap();
    // A batch of agents would start as the person's own, in any Room.
    let batch = json!({"SpawnAgents": {
        "session_id": room, "agents": [{"provider": "dev-stub"}]
    }});
    let voice = json!({"Voice": {"command": {"op": "capabilities"}}});
    let sent = |request: &serde_json::Value, work: Option<&str>| {
        let request: LocalDaemonRequest = serde_json::from_value(request.clone()).unwrap();
        let mut command = KernelCommand::from_local_request("work", None, None, &request);
        command.caller.background_work = work.map(str::to_owned);
        state.act_as_owner_agent(&reach, &mut command, &request);
        command
    };
    let itself = Some(view.thread.agent_id.as_str());
    let a_job = Some("a-job-nobody-knows");
    for request in requests.iter().chain([&batch]) {
        let caller = sent(request, None).caller;
        assert_eq!(caller.metaagent_id, None, "as the person: {request}");
        let caller = sent(request, a_job).caller;
        assert_eq!(caller.metaagent_id.as_deref(), itself, "a job: {request}");
    }
    assert!(state.is_owner_assistant(&sent(&voice, None)));
    assert!(!state.is_owner_assistant(&sent(&voice, a_job)));

    a_guest_writes_to(&app, &router, &assistant).await;
    for request in requests.iter().chain([&batch]) {
        let caller = sent(request, None).caller;
        assert_eq!(caller.metaagent_id.as_deref(), itself, "a guest: {request}");
    }
    assert!(!state.is_owner_assistant(&sent(&voice, None)));
    for request in &requests {
        kernel_request(&router, &assistant, request.clone())
            .await
            .expect_err("on a guest's words the Room is its limit");
    }
}

/// Row 2823: every agent of the owner decides another agent's provider permission, within its own
/// authority, and never its own, that of an agent above it, or on a guest's words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_2823_an_agent_answers_another_agents_permission_within_its_own_authority() {
    use crate::provider::AgentPermissionLevel::{Required, Yolo};
    use crate::session::{
        NativeInteractionOrigin, RuntimeInteraction, RuntimeInteractionChoice,
        RuntimeInteractionKind, RuntimeInteractionLevel,
    };
    crate::test_support::isolated_env_test!();
    let home = crate::test_support::TestWorktree::new("agents_decide_permissions");
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let (_, _, asking) = ensure_assistant_and_sitter(&home, &app, &router).await;
    let (room, agent, run, lead, restricted, child) = {
        let mut app = app.lock().await;
        let run = app
            .providers()
            .list_runs()
            .into_iter()
            .find(|run| run.runtime_mcp_auth_token() == Some(asking.as_str()))
            .unwrap();
        let (room, agent) = (
            run.session_id().to_owned(),
            run.agent_instance_id().unwrap().to_owned(),
        );
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(&room, "dev-stub")
                    .with_parent_agent_id(&agent),
            )
            .unwrap();
        let mut others = vec![(room.clone(), child.id().to_owned(), Yolo)];
        for (name, level) in [("lead", Yolo), ("restricted", Required)] {
            let folder = home.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let folder = folder.to_string_lossy().into_owned();
            let (room, agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(folder.clone(), folder))
                .unwrap();
            others.push((room.id().to_owned(), agent.id().to_owned(), level));
        }
        let mut tokens = Vec::new();
        for (room, agent, level) in &others {
            app.agents()
                .update_agent_config(agent, None, Some(Some(*level)), None, None)
                .unwrap();
            let run = launch_test_provider(&mut app, room, agent, "dev-stub", "dev-stub", "model");
            tokens.push(run.runtime_mcp_auth_token().unwrap().to_string());
        }
        let restricted = tokens.pop().unwrap();
        let lead = tokens.pop().unwrap();
        let child = tokens.pop().unwrap();
        (room, agent, run.id().to_owned(), lead, restricted, child)
    };
    let state = router.runtime_state();
    let raise = |id: &str| {
        let card = RuntimeInteraction::new(
            id,
            agent.as_str(),
            RuntimeInteractionKind::Permission,
            RuntimeInteractionLevel::Critical,
            Some("Allow edit?".into()),
            "Edit the draft?",
            vec![
                RuntimeInteractionChoice::new("allow", "Allow once", "allow", None),
                RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
            ],
            None,
            None,
            None,
        )
        .with_native_origin(Some(NativeInteractionOrigin::ProviderStartup {
            provider_run_id: run.clone(),
        }));
        state.create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &room,
            card,
        )
    };
    let allow = |id: &str| {
        json!({"RespondToInteraction":{
            "session_id":room,"interaction_id":id,"choice_id":"allow"
        }})
    };
    let (first, second) = ("opencode-permission-one", "opencode-permission-two");
    let mut reply = raise(first).await.unwrap();
    for (who, token) in [
        ("the agent that asks", &asking),
        ("an agent below it", &child),
        ("an agent with less authority", &restricted),
    ] {
        let refused = kernel_request(&router, token, allow(first))
            .await
            .expect_err(who);
        assert!(
            refused.contains("The person keeps this card"),
            "{who}: {refused}"
        );
    }
    // Another machine that runs an agent of this kernel can send a run that is not known here, or a
    // job. Nobody can say then that it is not the agent that asks.
    let binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel".into(),
        worker_machine_id: "worker-machine".into(),
        execution_lease_id: "lease-1".into(),
        leased_agent_id: "leased-agent-1".into(),
        active_worker_provider_run_id: Some("run-now".into()),
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    };
    let there = agent_of(&app, &restricted).await;
    app.lock()
        .await
        .agents()
        .bind_remote_execution(&there, binding)
        .unwrap();
    let answer: LocalDaemonRequest = serde_json::from_value(allow(first)).unwrap();
    for (kernel, grant, owners_consent, may) in [
        ("worker-kernel", "reach:run-now", true, false),
        ("worker-kernel", "reach:run-next", true, false),
        ("worker-kernel", "reach:job:a-job", true, false),
        ("laptop", "reach:run", true, true),
        ("laptop", "reach:job:a-job", true, true),
        ("laptop", "reach:run", false, false),
    ] {
        let sender = crate::local::OnBehalfOf {
            origin_kernel: kernel.into(),
            origin_name: None,
            grant_id: grant.into(),
            harness: "dev-stub".into(),
            assistant: false,
            person_asked: false,
            owners_consent: Some(owners_consent),
            agent_id: None,
        };
        assert_eq!(
            router
                .runtime_state()
                .authorize_on_behalf_of_request(&sender, &answer)
                .is_ok(),
            may,
            "{kernel} {grant}, no guest wrote: {owners_consent}"
        );
    }
    kernel_request(&router, &lead, allow(first)).await.unwrap();
    assert_eq!(
        reply.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );

    let mut reply = raise(second).await.unwrap();
    // Work that a guest's words started, or that nobody knows, answers no card, whatever its agent
    // works on now: refused at once, and at the card too.
    let state = router.runtime_state();
    let request: LocalDaemonRequest = serde_json::from_value(allow(second)).unwrap();
    let lead_run = {
        let app = app.lock().await;
        let runs = app.providers().list_runs();
        let run = runs
            .iter()
            .find(|run| run.runtime_mcp_auth_token() == Some(lead.as_str()));
        run.unwrap().id().to_owned()
    };
    let reach = state.reach_caller_for_run(&lead_run).unwrap();
    let mut command = KernelCommand::from_local_request("from-a-job", None, None, &request);
    command.caller.background_work = Some("a-job-nobody-knows".into());
    assert!(state
        .refuse_owners_rights_to_guests_work(&command.caller, &request)
        .is_err());
    state.act_as_owner_agent(&reach, &mut command, &request);
    assert!(router.dispatch(command, request).await.is_err());
    assert!(reply.try_recv().is_err(), "the card still waits");
    a_guest_writes_to(&app, &router, &lead).await;
    kernel_request(&router, &lead, allow(second))
        .await
        .expect_err("a guest's words decide nothing");
    assert!(reply.try_recv().is_err(), "the card still waits");

    // Nor any other card: a plain question of an agent in another Room.
    let asks = agent_of(&app, &child).await;
    let question = RuntimeInteraction::new(
        "plain-question",
        asks.as_str(),
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Which draft?".into()),
        "Keep this draft?",
        vec![
            RuntimeInteractionChoice::new("allow", "Keep", "keep", None),
            RuntimeInteractionChoice::new("deny", "Drop", "drop", None),
        ],
        None,
        None,
        None,
    )
    .with_question_reply(crate::session::RuntimeInteractionCustomChoice::new(
        "reply", "Reply", None, None, None,
    ));
    let state = router.runtime_state();
    let mut reply = state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("Question"),
            &room,
            question,
        )
        .await
        .unwrap();
    let refused = kernel_request(&router, &lead, allow("plain-question"))
        .await
        .expect_err("a guest's words answer nothing");
    assert!(refused.contains("The person keeps this card"), "{refused}");
    let lead_agent = agent_of(&app, &lead).await;
    let refused = state
        .answer_owner_room_card(&lead_agent, &room, "plain-question", "allow")
        .expect_err("nor with `agent answer --room`")
        .to_string();
    assert!(refused.contains("guest"), "{refused}");
    assert!(reply.try_recv().is_err(), "the question still waits");
}
