use super::super::agent_trigger_visitors::tests::{answered, texts, Desk};
use super::*;
use crate::local::{AgentTriggerInvocation, InvokeAgentTriggerRequest, LocalDaemonResponse};
use crate::session::{AgentTriggerBusyPolicy, AgentTriggerOutcome};

/// Rooms whose fixture agent counts as one that can be kept to a visitor's place.
pub(crate) static OWN_AGENT_ROOMS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::LazyLock::new(Default::default);

fn agent(desk: &Desk, id: &str) -> AgentInstance {
    desk.runtime.owned.agent_store.get_agent(id).unwrap()
}

async fn answerer(desk: &Desk, value: &str) -> VisitorAnswerer {
    let store = &desk.runtime.owned.durable_state_store;
    let visitor = store
        .trigger_visitor(&desk.session, &desk.trigger, value)
        .unwrap()
        .unwrap();
    let session = desk
        .runtime
        .owned
        .session_store
        .get_session(&desk.session)
        .unwrap();
    let trigger = session
        .agent_triggers()
        .iter()
        .find(|trigger| trigger.id() == desk.trigger)
        .unwrap()
        .clone();
    desk.runtime
        .agent_for_visitor(&desk.session, &trigger, &visitor)
        .await
        .unwrap()
}

async fn own_agent(desk: &Desk, value: &str) -> String {
    match answerer(desk, value).await {
        VisitorAnswerer::Own(agent) => agent,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn every_visitor_talks_to_an_agent_of_their_own() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let (ada, ben) = (desk.visitor(None), desk.visitor(None));
    let (first, outcome, _) = desk.send(Some(&ada), "ada-one").await;
    assert_eq!(
        outcome,
        AgentTriggerOutcome::Started,
        "the owner's turn runs beside it"
    );
    let (second, outcome, _) = desk.send(Some(&ben), "ben-one").await;
    assert_eq!(
        outcome,
        AgentTriggerOutcome::Started,
        "ada's turn runs beside it"
    );
    let (for_ada, for_ben) = (desk.agent_of(&first), desk.agent_of(&second));
    assert!(for_ada != for_ben && for_ada != desk.agent && for_ben != desk.agent);
    for id in [&for_ada, &for_ben] {
        let own = agent(&desk, id);
        assert!(own.answers_visitor());
        assert_eq!(own.parent_agent_id(), Some(desk.agent.as_str()));
        assert!(own.extension_grants().is_empty() && own.substitutes().is_empty());
    }
    let (next, ..) = desk.send(Some(&ada), "ada-two").await;
    assert_eq!(desk.agent_of(&next), for_ada, "a visitor keeps their agent");
    let (program, ..) = desk.send(None, "build failed").await;
    assert_eq!(desk.agent_of(&program), desk.agent);
    assert!(!agent(&desk, &desk.agent).answers_visitor());
    let page = desk.page(Some(&ada), None).await;
    assert!(page.takes_visitors);
    assert_eq!(
        page.agent_id, for_ada,
        "whose output changes this visitor's page"
    );
    assert_eq!(access(&desk), None);
}

/// What the owner's trigger menu is told.
fn access(desk: &Desk) -> Option<String> {
    let request = crate::local::ReadAgentVisitorAccessRequest {
        session_id: desk.session.clone(),
        agent_id: desk.agent.clone(),
    };
    match desk
        .runtime
        .read_agent_visitor_access(request, "local")
        .unwrap()
    {
        LocalDaemonResponse::AgentVisitorAccessRead { refused } => refused,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn visitors_are_refused_where_an_agent_cannot_be_kept_to_its_place() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    OWN_AGENT_ROOMS.lock().unwrap().remove(&desk.session);
    let ada = desk.visitor(None);
    let agents = || {
        desk.runtime
            .owned
            .agent_store
            .get_session_agents(&desk.session)
            .len()
    };
    let before = agents();
    let response = desk
        .runtime
        .invoke_agent_trigger(
            InvokeAgentTriggerRequest {
                session_id: desk.session.clone(),
                trigger_id: desk.trigger.clone(),
                input: serde_json::json!({ "prompt": "ada-one" }),
                http: None,
                visitor: Some(ada.clone()),
            },
            "local",
        )
        .await
        .unwrap();
    assert!(matches!(
        response,
        LocalDaemonResponse::AgentTriggerInvoked {
            invocation: AgentTriggerInvocation::VisitorsRefused
        }
    ));
    assert_eq!(agents(), before);
    let page = desk.page(Some(&ada), None).await;
    assert!(page.turns.is_empty() && !page.takes_visitors);
    assert!(access(&desk).is_some_and(|why| why.starts_with("visitors' agents can only be kept")));
    let (program, ..) = desk.send(None, "build failed").await;
    assert_eq!(
        desk.agent_of(&program),
        desk.agent,
        "a program is still served"
    );
}

#[tokio::test]
async fn the_visitor_unused_the_longest_makes_room() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let first = desk.visitor(None);
    let first_agent = own_agent(&desk, &first).await;
    for _ in 1..VISITOR_AGENTS {
        let value = desk.visitor(None);
        own_agent(&desk, &value).await;
    }
    assert!(!agent(&desk, &first_agent).hidden());
    let last = desk.visitor(None);
    own_agent(&desk, &last).await;
    assert!(agent(&desk, &first_agent).hidden());
    assert!(
        agent(&desk, &first_agent).answers_visitor(),
        "its limits stay"
    );
    assert_ne!(own_agent(&desk, &first).await, first_agent);
    let current = desk
        .runtime
        .owned
        .durable_state_store
        .visitor_agents(&desk.session, &desk.trigger)
        .unwrap();
    assert_eq!(current.len(), VISITOR_AGENTS);
}

#[tokio::test]
async fn an_agent_its_owner_deleted_leaves_the_page_readable() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    desk.turn(&request, "for ada");
    desk.settle(&request);
    let old = desk.agent_of(&request);
    let owner = agent(&desk, &old).owner_user_id().to_string();
    desk.runtime.destroy_agent(&old, &owner).await.unwrap();
    assert_eq!(
        texts(&desk.page(Some(&ada), None).await),
        [answered("ada-one", &["for ada"])]
    );
    let (again, ..) = desk.send(Some(&ada), "ada-two").await;
    assert_ne!(desk.agent_of(&again), old);
    let started_over = |page: crate::local::AgentTriggerVisitorPage| {
        page.turns
            .iter()
            .map(|turn| turn.new_conversation)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        started_over(desk.page(Some(&ada), None).await),
        [false, true],
        "the page says that the agent knows nothing of the earlier request"
    );
}

#[tokio::test]
async fn nothing_a_visitors_agent_did_reaches_the_agent_above_it() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    desk.turn(&request, "for ada");
    desk.settle(&request);
    let store = &desk.runtime.owned.durable_state_store;
    let task = store.agent_task(&request).unwrap().unwrap();
    desk.runtime.announce_blocked_task(&task).await.unwrap();
    desk.runtime.recover_child_completions().await.unwrap();
    let inbox = store.agent_inbox(&desk.session, &desk.agent, 0).unwrap();
    assert!(inbox.is_empty(), "{inbox:?}");
}

/// One refusal per wall, for an agent that holds a token although it is started without one.
#[tokio::test]
async fn a_visitors_agent_has_no_tool_of_this_computer() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    let id = desk.agent_of(&request);
    let owned = &desk.runtime.owned;
    let run = owned
        .provider_store
        .get_run_for_agent(&desk.session, &id)
        .expect("the visitor's agent runs");
    let token = run
        .runtime_mcp_auth_token()
        .expect("the fixture has a token");
    assert!(desk
        .runtime
        .runtime_tool_specs_for_auth_token(token)
        .is_empty());
    assert!(desk
        .runtime
        .runtime_tool_specs_for_auth_token_async(token.to_string())
        .await
        .unwrap()
        .is_empty());
    for (tool, arguments) in [
        // Another agent, of this Room and of another one.
        (
            "chariox.send_agent_message",
            serde_json::json!({ "agent": desk.agent, "message": "hello" }),
        ),
        (
            "chariox.send_agent_message",
            serde_json::json!({ "agent": "a", "room": "other", "message": "hello" }),
        ),
        ("chariox.room_overview", serde_json::json!({})),
        // Mail and every other App.
        ("app_mail_send", serde_json::json!({})),
        (
            "chariox.http_request",
            serde_json::json!({ "url": "http://127.0.0.1/" }),
        ),
        (
            "chariox.kernel_browser",
            serde_json::json!({ "command": { "op": "state" } }),
        ),
        ("chariox.list_credential_handles", serde_json::json!({})),
        ("chariox.vault.use_env", serde_json::json!({})),
        ("chariox.terminal.open", serde_json::json!({})),
        (
            "chariox.files.read",
            serde_json::json!({ "path": "/etc/passwd" }),
        ),
        ("chariox.machines.status", serde_json::json!({})),
        ("chariox.permission_prompt", serde_json::json!({})),
    ] {
        let refused = desk
            .runtime
            .dispatch_authenticated_runtime_tool_call(token, tool, arguments)
            .await
            .err()
            .unwrap_or_else(|| panic!("{tool} must be refused"));
        assert!(
            refused.to_string().contains("answers a visitor"),
            "{tool}: {refused}"
        );
    }
    let request = crate::local::LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
    assert!(desk
        .runtime
        .authorize_room_agent_request(&id, &request)
        .is_err());
    // An assistant may use every Room; a visitor's agent stays a stranger in an assistant's Room.
    {
        let mut sessions = owned.session_store.write();
        let mut room = sessions.get_session(&desk.session).unwrap();
        room.set_assistant(Some(crate::session::SessionAssistant::new(
            "Assistant".into(),
        )));
        sessions.restore_session(room);
    }
    assert!(owned.is_assistant_agent(&agent(&desk, &id)));
    let refused = desk
        .runtime
        .authorize_room_agent_request(&id, &request)
        .unwrap_err();
    assert!(
        refused.to_string().contains("a visitor's agent"),
        "{refused}"
    );
}

/// An assistant's Room has no second agent. The visitor is told that the page takes no messages, not
/// that the agent is offline, and the owner's program is still served.
#[tokio::test]
async fn an_assistants_address_refuses_visitors_and_serves_programs() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    {
        let mut sessions = desk.runtime.owned.session_store.write();
        let mut room = sessions.get_session(&desk.session).unwrap();
        room.set_assistant(Some(crate::session::SessionAssistant::new(
            "Assistant".into(),
        )));
        sessions.restore_session(room);
    }
    let LocalDaemonResponse::AgentTriggerInvoked { invocation } = desk
        .runtime
        .invoke_agent_trigger(
            InvokeAgentTriggerRequest {
                session_id: desk.session.clone(),
                trigger_id: desk.trigger.clone(),
                input: serde_json::json!({ "prompt": "a stranger's words" }),
                http: None,
                visitor: Some(String::new()),
            },
            "local",
        )
        .await
        .unwrap()
    else {
        panic!("the request is answered")
    };
    assert_eq!(invocation, AgentTriggerInvocation::VisitorsRefused);
    assert!(!desk.page(None, None).await.takes_visitors);
    desk.send(None, "the owner's program").await;
    let agents = &desk.runtime.owned.agent_store;
    assert_eq!(agents.get_session_agents(&desk.session).len(), 1);
}

/// Every way that would take a visitor's request or conversation out of its place.
#[tokio::test]
async fn a_visitors_agent_is_not_copied_or_moved() {
    use crate::durable_state::agent_lifecycle::Operation;
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let ada = desk.visitor(None);
    let (request, ..) = desk.send(Some(&ada), "ada-one").await;
    desk.begin(&request);
    let own = agent(&desk, &desk.agent_of(&request));
    let owned = &desk.runtime.owned;
    let agents = || owned.agent_store.get_session_agents(&desk.session).len();
    let before = agents();

    // The account it was switched to has no room for its conversation.
    owned
        .durable_state_store
        .agent_lifecycle(Operation::Block {
            task: request.clone(),
            prompt: request.clone(),
            // As a failed delivery writes it down.
            reason: crate::terminal::user_facing_dispatch_failure(
                &crate::provider::switch_turn::too_large("the conversation"),
            ),
        })
        .unwrap();
    let task = owned
        .durable_state_store
        .agent_task(&request)
        .unwrap()
        .unwrap();
    assert!(crate::provider::switch_turn::needs_fresh_agent(
        &task.reason
    ));
    let steps = owned.task_unblock(&own, &task).steps;
    assert!(steps.starts_with("Cancel its work"), "{steps}");
    let switched = desk
        .runtime
        .resolve_blocked_task_command(
            &own,
            None,
            crate::local::UsageLimitStopAction::ResumeWhenBack,
        )
        .await
        .unwrap_err();

    let forked = desk
        .runtime
        .fork_agent(
            crate::local::ForkAgentRequest {
                session_id: desk.session.clone(),
                source_agent_ref: Some(own.agent_ref().to_string()),
                alias: None,
            },
            own.owner_user_id().to_string(),
        )
        .await
        .err()
        .expect("a fork is refused");
    let moved = desk
        .runtime
        .move_agent_transaction(&desk.session, own.clone(), Some("elsewhere".into()))
        .await
        .err()
        .expect("a move is refused");
    for refused in [switched, forked, moved] {
        assert!(
            refused.to_string().contains("answers a visitor"),
            "{refused}"
        );
    }
    assert_eq!(agents(), before);
}

#[tokio::test]
async fn the_visitors_agents_and_their_folders_go_with_the_address() {
    let desk = Desk::open(AgentTriggerBusyPolicy::Queue).await;
    let owned = &desk.runtime.owned;
    let (ada, ben, eve) = (desk.visitor(None), desk.visitor(None), desk.visitor(None));
    let idle = own_agent(&desk, &ada).await;
    let (request, ..) = desk.send(Some(&ben), "ben-one").await;
    let working = desk.agent_of(&request);
    // Eve's agent made room for another visitor earlier; what it answered was still readable.
    let earlier = own_agent(&desk, &eve).await;
    owned.retire_visitor_agent(&agent(&desk, &earlier)).unwrap();
    let place = |id: &str| VisitorPlace::of(&desk.session, id);
    for id in [&idle, &working, &earlier] {
        std::fs::create_dir_all(place(id).files()).unwrap();
    }
    let sweep = || desk.runtime.sweep_agent_lifecycle_for_test();
    sweep().await.unwrap();
    assert!([&idle, &working, &earlier]
        .iter()
        .all(|id| place(id).exists()));

    desk.runtime
        .delete_agent_trigger(
            crate::local::DeleteAgentTriggerRequest {
                session_id: desk.session.clone(),
                trigger_id: desk.trigger.clone(),
            },
            "local",
        )
        .await
        .unwrap();
    sweep().await.unwrap();
    assert!(agent(&desk, &idle).hidden() && !place(&idle).exists());
    assert!(!place(&earlier).exists());
    assert!(!agent(&desk, &working).hidden(), "it finishes its answer");
    assert!(place(&working).exists());

    let session = owned.session_snapshot(&desk.session).unwrap();
    owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &working)
        .expect("ben's turn ran");
    sweep().await.unwrap();
    assert!(agent(&desk, &working).hidden() && !place(&working).exists());
    let store = &owned.durable_state_store;
    assert!(store
        .visitor_agents(&desk.session, &desk.trigger)
        .unwrap()
        .is_empty());
    crate::provider::visitor_place::remove_room(&desk.session);
}
