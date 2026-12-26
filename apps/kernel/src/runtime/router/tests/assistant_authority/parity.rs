// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tracker_388_assistant_can_use_the_persons_tools_but_a_room_agent_cannot() {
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
    for request in [
        rules("+12025550606"),
        json!({"Voice":{"command":{"op":"capabilities"}}}),
        json!({"Voice":{"command":{"op":"cancel_speak"}}}),
        json!({"VoiceConversation":{"command":{"op":"list"}}}),
        json!({"Dictation":{"command":{"op":"append_audio","upload_id":"parity","offset":0,"pcm_base64":"AAA="}}}),
        json!({"Notes":{"command":{"op":"report_selection","anchor":{
            "window":{"kind":"panel","window_id":"draft"},
            "quote":{"exact":"draft text","prefix":"","suffix":""}
        }}}}),
        json!({"Device":{"command":{"op":"location","action":"set_agents","allowed":false}}}),
    ] {
        let name = request.as_object().unwrap().keys().next().unwrap();
        assert!(
            kernel_request(&router, &sitter, request.clone())
                .await
                .is_err(),
            "{name}"
        );
        if let Err(error) = kernel_request(&router, &assistant, request.clone()).await {
            refused.push(format!("{name}: {error}"));
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
    assert!(kernel_request(&router, &assistant, rules("+19005551234"))
        .await
        .is_err());

    let switch = |value: &str| {
        json!({"SetAppAgentRule":{
            "installation_id":"chariox:texts","change":{"switch":{"group":"send","value":value}}
        }})
    };
    owner(&router, switch("off")).await.unwrap();
    let result = kernel_request(&router, &sitter, switch("ask"))
        .await
        .unwrap();
    assert!(result.get("AppRequestFailed").is_some(), "{result}");
    let result = kernel_request(&router, &assistant, switch("ask"))
        .await
        .unwrap();
    assert_eq!(
        result["AppAgentRules"]["groups"][0]["value"], "ask",
        "{result}"
    );

    let state = router.runtime_state();
    for request in [
        json!({"SetAppAgentPermission":{"installation_id":"app","agent_id":view.thread.agent_id,"decision":"deny"}}),
        json!({"SetProjectEnvironmentSecret":{"projectId":"project","name":"API_KEY","source":{"vaultEntry":"entry"}}}),
        rules("+12025550606"),
    ] {
        let request: LocalDaemonRequest = serde_json::from_value(request).unwrap();
        for (grant, assistant, allowed) in [
            ("reach:run", true, true),
            ("reach:run", false, false),
            ("outside", true, false),
            ("sudo:window", true, false),
        ] {
            let origin = crate::local::OnBehalfOf {
                origin_kernel: "home".into(),
                origin_name: None,
                grant_id: grant.into(),
                harness: "dev-stub".into(),
                assistant,
                person_asked: false,
            };
            assert_eq!(
                state
                    .authorize_on_behalf_of_request(&origin, &request)
                    .is_ok(),
                allowed,
                "{grant} {assistant}"
            );
        }
    }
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
        assert!(kernel_request(&router, &sitter, answer.clone())
            .await
            .is_err());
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
}
